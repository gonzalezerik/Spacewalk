use anyhow::{Result, ensure};
use openh264::formats::YUVSource;
use protocol::Frame;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::watch;

#[derive(Clone)]
pub struct Media {
    pub(crate) audio_events: tokio::sync::broadcast::Sender<Vec<i16>>,
    pub(crate) outgoing: Arc<tokio::sync::OnceCell<Arc<crate::audio::Outgoing>>>,
    pub frames: watch::Sender<Option<Arc<Frame>>>,
    pub audio: Arc<Mutex<VecDeque<i16>>>,
    pub decode_us: Arc<Mutex<Vec<u64>>>,
}
impl Default for Media {
    fn default() -> Self {
        Self {
            audio_events: tokio::sync::broadcast::channel(256).0,
            outgoing: Default::default(),
            frames: watch::channel(None).0,
            audio: Default::default(),
            decode_us: Default::default(),
        }
    }
}
impl Media {
    pub fn push_pcm(&self, pcm: &[i16]) {
        let _ = self.audio_events.send(pcm.to_vec());
        let mut ring = self.audio.lock().unwrap();
        ring.extend(pcm);
        while ring.len() > 16000 * 30 {
            ring.pop_front();
        }
    }
}
/// Reassembles single NAL, STAP-A and FU-A packets. A sequence gap drops the access unit.
#[derive(Default)]
pub struct H264 {
    data: Vec<u8>,
    sequence: Option<u16>,
    timestamp: Option<u32>,
    damaged: bool,
    fragment: bool,
}
impl H264 {
    pub fn push(
        &mut self,
        seq: u16,
        timestamp: u32,
        marker: bool,
        payload: &[u8],
    ) -> Result<Option<Vec<u8>>> {
        if self.sequence.is_some_and(|last| {
            let delta = seq.wrapping_sub(last);
            delta == 0 || delta >= 1 << 15
        }) {
            return Ok(None);
        }
        if self.timestamp != Some(timestamp) {
            self.data.clear();
            self.damaged = false;
            self.fragment = false;
            self.timestamp = Some(timestamp);
        }
        if self
            .sequence
            .is_some_and(|last| last.wrapping_add(1) != seq)
        {
            self.damaged = true;
        }
        self.sequence = Some(seq);
        ensure!(!payload.is_empty(), "empty H264 payload");
        match payload[0] & 31 {
            1..=23 => {
                self.data.extend_from_slice(&[0, 0, 0, 1]);
                self.data.extend_from_slice(payload);
            }
            24 => {
                let mut p = &payload[1..];
                while !p.is_empty() {
                    ensure!(p.len() >= 2, "truncated STAP length");
                    let n = u16::from_be_bytes([p[0], p[1]]) as usize;
                    p = &p[2..];
                    ensure!(n > 0 && p.len() >= n, "truncated STAP NAL");
                    self.data.extend_from_slice(&[0, 0, 0, 1]);
                    self.data.extend_from_slice(&p[..n]);
                    p = &p[n..];
                }
            }
            28 => {
                ensure!(payload.len() >= 3, "truncated FU-A");
                let header = payload[1];
                if header & 128 != 0 {
                    self.fragment = true;
                    self.data
                        .extend_from_slice(&[0, 0, 0, 1, (payload[0] & 224) | (header & 31)]);
                } else if !self.fragment {
                    self.damaged = true;
                }
                self.data.extend_from_slice(&payload[2..]);
                if header & 64 != 0 {
                    self.fragment = false;
                }
            }
            _ => anyhow::bail!("unsupported H264 packetization"),
        }
        if self.data.len() > 16 * 1024 * 1024 {
            self.data.clear();
            self.damaged = true;
        }
        if marker {
            let data = std::mem::take(&mut self.data);
            if !self.damaged && !self.fragment {
                return Ok(Some(data));
            }
        }
        Ok(None)
    }
}
/// Extends the sender's wrapping 90 kHz RTP clock and rejects late frames.
#[derive(Default)]
struct CaptureClock {
    last: Option<u32>,
    ticks: u64,
}
impl CaptureClock {
    fn timestamp(&mut self, rtp: u32) -> Option<u64> {
        if let Some(last) = self.last {
            let delta = rtp.wrapping_sub(last);
            if delta >= 1 << 31 {
                return None;
            }
            self.ticks += u64::from(delta);
        }
        self.last = Some(rtp);
        Some(self.ticks * 1_000_000 / 90_000)
    }
}
pub async fn receive(
    track: Arc<dyn webrtc::media_stream::track_remote::TrackRemote>,
    media: Media,
) -> Result<()> {
    use webrtc::media_stream::track_remote::TrackRemoteEvent;
    let mut h264 = H264::default();
    let mut video = openh264::decoder::Decoder::new()?;
    let mut audio = opus::Decoder::new(16000, opus::Channels::Mono)?;
    let mut pcm = [0i16; 1920];
    let origin = Instant::now();
    let mut clock = CaptureClock::default();
    while let Some(event) = track.poll().await {
        let packet = match event {
            TrackRemoteEvent::OnRtpPacket(p) => p,
            TrackRemoteEvent::OnEnded => break,
            _ => continue,
        };
        if packet.header.payload_type == 111 {
            let n = audio.decode(&packet.payload, &mut pcm, false)?;
            media.push_pcm(&pcm[..n]);
        } else {
            let Some(timestamp) = clock.timestamp(packet.header.timestamp) else {
                continue;
            };
            if let Some(nal) = h264.push(
                packet.header.sequence_number,
                packet.header.timestamp,
                packet.header.marker,
                &packet.payload,
            )? {
                let start = Instant::now();
                if let Some(yuv) = video.decode(&nal)? {
                    let (w, h) = yuv.dimensions();
                    let mut rgb = vec![0; w * h * 3];
                    yuv.write_rgb8(&mut rgb);
                    media.frames.send_replace(Some(Arc::new(Frame {
                        rgb,
                        width: w as u32,
                        height: h as u32,
                        timestamp,
                    })));
                    let us = start.elapsed().as_micros() as u64;
                    let mut timings = media.decode_us.lock().unwrap();
                    if timings.len() == 4096 {
                        timings.remove(0);
                    }
                    timings.push(us);
                    let report = timings.len() == 1 || timings.len().is_multiple_of(50);
                    drop(timings);
                    if report {
                        eprintln!(
                            "frame_decode_us={us} receive_elapsed_us={}",
                            origin.elapsed().as_micros()
                        );
                    }
                }
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_clock_wraps_and_rejects_late_frames() {
        let mut clock = CaptureClock::default();
        assert_eq!(clock.timestamp(u32::MAX - 899), Some(0));
        assert_eq!(clock.timestamp(0), Some(10000));
        assert_eq!(clock.timestamp(u32::MAX), None);
        assert_eq!(clock.timestamp(900), Some(20000));
    }
    #[test]
    fn fragmented_nal_and_loss() {
        let mut h = H264::default();
        assert!(h.push(1, 0, false, &[0x7c, 0x85, 1]).unwrap().is_none());
        assert_eq!(
            h.push(2, 0, true, &[0x7c, 0x45, 2]).unwrap(),
            Some(vec![0, 0, 0, 1, 0x65, 1, 2])
        );
        assert!(h.push(4, 1, true, &[0x65, 1]).unwrap().is_none());
    }
    #[test]
    fn stap_and_invalid_packets() {
        let mut h = H264::default();
        assert_eq!(
            h.push(1, 0, true, &[24, 0, 2, 0x67, 1]).unwrap(),
            Some(vec![0, 0, 0, 1, 0x67, 1])
        );
        assert!(h.push(2, 1, true, &[24, 0, 5, 1]).is_err());
    }
    #[test]
    fn pcm_is_bounded() {
        let m = Media::default();
        m.push_pcm(&vec![1; 500000]);
        assert_eq!(m.audio.lock().unwrap().len(), 480000);
    }
}
