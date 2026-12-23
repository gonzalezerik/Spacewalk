use crate::media::{self, Media};
use anyhow::Result;
use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind};
use std::sync::Arc;
use tokio::sync::watch;
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCIceGatheringState, Registry, SettingEngine, register_default_interceptors,
};
pub struct Events {
    pub gathered: watch::Sender<bool>,
    pub media: Media,
}
#[async_trait::async_trait]
impl PeerConnectionEventHandler for Events {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.send_replace(true);
        }
    }
    async fn on_track(&self, track: Arc<dyn webrtc::media_stream::track_remote::TrackRemote>) {
        let m = self.media.clone();
        tokio::spawn(async move {
            if let Err(e) = media::receive(track, m).await {
                eprintln!("media receive: {e:#}");
            }
        });
    }
}
pub async fn build(media: Media) -> Result<(Arc<dyn PeerConnection>, watch::Receiver<bool>)> {
    let mut engine = MediaEngine::default();
    for (kind, pt, mime, clock, channels, fmtp) in [
        (
            RtpCodecKind::Audio,
            111,
            "audio/opus",
            48000,
            2,
            "minptime=10;useinbandfec=1",
        ),
        (
            RtpCodecKind::Video,
            102,
            "video/H264",
            90000,
            0,
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
        ),
    ] {
        engine.register_codec(
            RTCRtpCodecParameters {
                rtp_codec: RTCRtpCodec {
                    mime_type: mime.into(),
                    clock_rate: clock,
                    channels,
                    sdp_fmtp_line: fmtp.into(),
                    rtcp_feedback: vec![],
                },
                payload_type: pt,
            },
            kind,
        )?;
    }
    let registry = register_default_interceptors(Registry::new(), &mut engine)?;
    let (tx, rx) = watch::channel(false);
    let pc = PeerConnectionBuilder::new()
        .with_media_engine(engine)
        .with_interceptor_registry(registry)
        .with_setting_engine(SettingEngine::default())
        .with_handler(Arc::new(Events {
            gathered: tx,
            media,
        }))
        .with_udp_addrs(vec!["0.0.0.0:0".to_owned(), "[::]:0".to_owned()])
        .build()
        .await?;
    Ok((Arc::new(pc), rx))
}
