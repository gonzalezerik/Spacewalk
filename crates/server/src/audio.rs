use anyhow::{Context, Result, ensure};
use brain::services::{Pcm, Speech};
use rtc::{
    media::Sample,
    media_stream::MediaStreamTrack,
    rtp_transceiver::{
        RTCRtpTransceiverDirection, RTCRtpTransceiverInit,
        rtp_sender::{RTCRtpCodec, RTCRtpCodingParameters, RTCRtpEncodingParameters, RtpCodecKind},
    },
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use webrtc::{
    media_stream::track_local::{TrackLocal, static_sample::TrackLocalStaticSample},
    peer_connection::PeerConnection,
    rtp_transceiver::RtpSender,
};
pub struct Outgoing {
    track: Arc<TrackLocalStaticSample>,
    sender: Arc<dyn RtpSender>,
    ssrc: u32,
    serial: tokio::sync::Mutex<()>,
    generation: std::sync::atomic::AtomicU64,
    /// The current or last speech, and when it ended.
    saying: std::sync::Mutex<Option<(String, Option<Instant>)>>,
}
impl Outgoing {
    pub async fn add(pc: &Arc<dyn PeerConnection>) -> Result<Arc<Self>> {
        let ssrc = rand::random();
        let codec = RTCRtpCodec {
            mime_type: "audio/opus".into(),
            clock_rate: 48000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
            rtcp_feedback: vec![],
        };
        let track = Arc::new(TrackLocalStaticSample::new(
            Instant::now(),
            MediaStreamTrack::new(
                "skydive".into(),
                "speech".into(),
                "speech".into(),
                RtpCodecKind::Audio,
                vec![RTCRtpEncodingParameters {
                    rtp_coding_parameters: RTCRtpCodingParameters {
                        ssrc: Some(ssrc),
                        ..Default::default()
                    },
                    codec,
                    ..Default::default()
                }],
            ),
        )?);
        let transceiver = pc
            .add_transceiver_from_track(
                track.clone() as Arc<dyn TrackLocal>,
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Sendrecv,
                    streams: vec![],
                    send_encodings: vec![],
                }),
            )
            .await?;
        let sender = transceiver
            .sender()
            .await?
            .context("missing audio sender")?;
        Ok(Arc::new(Self {
            track,
            sender,
            ssrc,
            serial: tokio::sync::Mutex::new(()),
            generation: Default::default(),
            saying: Default::default(),
        }))
    }
    pub fn epoch(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn interrupt(&self) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    /// True when `heard` is this speech coming back through the microphone.
    pub fn said(&self, heard: &str) -> bool {
        let saying = self.saying.lock().unwrap();
        let Some((spoken, ended)) = saying.as_ref() else {
            return false;
        };
        ended.is_none_or(|at| at.elapsed() < ECHO_TAIL) && repeats(heard, spoken)
    }
    pub async fn play(&self, pcm: Pcm) -> Result<()> {
        let (tx, pieces) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(pcm);
        drop(tx);
        self.play_speech(Speech {
            text: String::new(),
            pieces,
        })
        .await
    }
    pub async fn play_speech(&self, mut speech: Speech) -> Result<()> {
        let generation = self.epoch();
        let _guard = self.serial.lock().await;
        *self.saying.lock().unwrap() = Some((std::mem::take(&mut speech.text), None));
        let result = self.send(speech, generation).await;
        if let Some((_, ended)) = self.saying.lock().unwrap().as_mut() {
            *ended = Some(Instant::now());
        }
        result
    }
    async fn send(&self, mut speech: Speech, generation: u64) -> Result<()> {
        let mut encoder = opus::Encoder::new(48000, opus::Channels::Mono, opus::Application::Voip)?;
        let pt = self
            .sender
            .get_parameters()
            .await?
            .rtp_parameters
            .codecs
            .first()
            .context("no negotiated audio codec")?
            .payload_type;
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        // After a pause in the speech, go on at normal speed instead of catching up.
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut packet = [0u8; 4000];
        let mut resampler = Resampler::default();
        let mut waiting: Vec<i16> = Vec::new();
        let mut total = 0;
        let mut more = true;
        loop {
            while more && waiting.len() < 960 {
                match speech.pieces.recv().await {
                    Some(pcm) => {
                        ensure!(
                            (8000..=96000).contains(&pcm.sample_rate),
                            "invalid speech PCM"
                        );
                        resampler.push(&pcm, &mut waiting);
                    }
                    None => more = false,
                }
            }
            if waiting.is_empty() {
                return Ok(());
            }
            total += 960;
            ensure!(total <= 48000 * 120, "speech is too long");
            let mut frame = [0i16; 960];
            let count = waiting.len().min(960);
            frame[..count].copy_from_slice(&waiting[..count]);
            waiting.drain(..count);
            tick.tick().await;
            ensure!(generation == self.epoch(), "speech interrupted");
            let n = encoder.encode(&frame, &mut packet)?;
            let sample = Sample {
                data: bytes::Bytes::copy_from_slice(&packet[..n]),
                duration: Duration::from_millis(20),
                ..Sample::new(Instant::now())
            };
            self.track.write_sample(self.ssrc, pt, &sample, &[]).await?;
        }
    }
}
/// How long a microphone may still pick up speech after it ended.
const ECHO_TAIL: Duration = Duration::from_millis(1500);

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}
fn repeats(heard: &str, spoken: &str) -> bool {
    let (heard, spoken) = (words(heard), words(spoken));
    let same = heard.iter().filter(|w| spoken.contains(w)).count();
    !heard.is_empty() && same * 10 >= heard.len() * 7
}

/// Brings speech to 48 kHz without a seam between its pieces.
#[derive(Default)]
struct Resampler {
    last: Option<i16>,
    position: f64,
}
impl Resampler {
    fn push(&mut self, pcm: &Pcm, out: &mut Vec<i16>) {
        let step = f64::from(pcm.sample_rate) / 48000.;
        let samples: Vec<i16> = self
            .last
            .into_iter()
            .chain(pcm.samples.iter().copied())
            .collect();
        let Some(&last) = samples.last() else {
            return;
        };
        let end = (samples.len() - 1) as f64;
        while self.position < end {
            let a = self.position as usize;
            let f = self.position - a as f64;
            out.push((f64::from(samples[a]) * (1. - f) + f64::from(samples[a + 1]) * f) as i16);
            self.position += step;
        }
        self.position -= end;
        self.last = Some(last);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_join_without_a_seam() {
        let ramp: Vec<i16> = (0..4800).map(|i| (i * 5) as i16).collect();
        let pcm = |samples: &[i16]| Pcm {
            samples: samples.to_vec(),
            sample_rate: 24000,
        };
        let (mut whole, mut joined) = (Vec::new(), Vec::new());
        Resampler::default().push(&pcm(&ramp), &mut whole);
        let mut pieces = Resampler::default();
        for piece in ramp.chunks(777) {
            pieces.push(&pcm(piece), &mut joined);
        }
        assert_eq!(whole, joined);
        assert_eq!(whole.len(), 9598);
        assert!(whole.windows(2).all(|w| w[1] - w[0] <= 3));
    }

    #[test]
    fn its_own_words_are_not_a_request() {
        let spoken = "Should I click \"Send\"?";
        assert!(repeats("should I click send", spoken));
        assert!(repeats("Should I", spoken));
        assert!(!repeats("yes", spoken));
        assert!(!repeats("stop", spoken));
        assert!(!repeats("no don't send it", spoken));
        assert!(!repeats("", spoken));
    }
}
