//! Explicitly opt-in, one session per service. Never controls a desktop.
use anyhow::{Context, Result, ensure};
use brain::{
    clients::{
        asr::StreamingStt,
        decision::DecisionGate,
        dexter::Dexter,
        omni::{Omni, OmniConfig},
        tts::QwenTts,
    },
    gate::Gate,
    planner::PlannedAction,
    services::{Grounder, Perception, ServiceConfig, Stt, Tts},
};
fn config(endpoint: &str) -> ServiceConfig {
    ServiceConfig {
        enabled: true,
        endpoint: endpoint.into(),
        timeout_ms: 120000,
    }
}
#[tokio::test]
#[ignore = "requires OPEN_SPACEWALK_LIVE=1, running model services, and shared MiniCPM media"]
async fn tunnel_services_report_per_stage_latency() -> Result<()> {
    ensure!(
        std::env::var("OPEN_SPACEWALK_LIVE").as_deref() == Ok("1"),
        "explicit live opt-in required"
    );
    // Validate media transport before making any live call; a TCP tunnel does not share files.
    let local = std::env::var("OPEN_SPACEWALK_OMNI_LOCAL_MEDIA")
        .context("set the genuinely shared local media directory")?;
    let remote = std::env::var("OPEN_SPACEWALK_OMNI_REMOTE_MEDIA")
        .context("set its container path")?;
    let mut omni = Omni::new(
        OmniConfig {
            service: config("http://127.0.0.1:18034"),
            local_media_dir: Some(local.into()),
            remote_media_dir: Some(remote),
            ..Default::default()
        },
        None,
    )?;
    let frame = protocol::Frame {
        rgb: vec![180; 1920 * 1080 * 3],
        width: 1920,
        height: 1080,
        timestamp: 1,
    };
    decision_probe(&frame).await?;
    let start = std::time::Instant::now();
    let point = Dexter::new(config("ws://127.0.0.1:18032/ws"))?
        .ground("Move to the center of the test canvas", &frame)
        .await?;
    eprintln!(
        "LIVE stage=grounder latency_ms={} point={point:?}",
        start.elapsed().as_millis()
    );
    let start = std::time::Instant::now();
    let pcm = QwenTts::new(config("http://127.0.0.1:18033"))?
        .synthesize("Open the folder.")
        .await?;
    ensure!(!pcm.samples.is_empty(), "empty TTS audio");
    eprintln!(
        "LIVE stage=tts latency_ms={} samples={}",
        start.elapsed().as_millis(),
        pcm.samples.len()
    );
    let samples: Vec<i16> = (0..pcm.samples.len() * 16000 / pcm.sample_rate as usize)
        .map(|i| pcm.samples[i * pcm.sample_rate as usize / 16000])
        .collect();
    let start = std::time::Instant::now();
    let mut stt = StreamingStt::new(config("ws://127.0.0.1:18035/ws"))?;
    let mut events = stt.push(&samples, false).await?;
    events.extend(stt.push(&[], true).await?);
    ensure!(
        events.iter().any(|t| t.is_final && !t.text.is_empty()),
        "missing final STT transcript"
    );
    eprintln!("LIVE stage=stt latency_ms={}", start.elapsed().as_millis());
    let start = std::time::Instant::now();
    let summary = omni.observe(&frame, &samples).await?;
    eprintln!(
        "LIVE stage=perception latency_ms={} text_bytes={} speech_samples={}",
        start.elapsed().as_millis(),
        summary.scene.len(),
        summary.speech.as_ref().map_or(0, |p| p.samples.len())
    );
    // HTTP budgets: Decision 1, TTS 1, Omni 3 (init/prefill/decode).
    // Dexter is one grounding session with warmup + one observation; ASR one chunk + flush.
    Ok(())
}

async fn decision_probe(frame: &protocol::Frame) -> Result<()> {
    ensure!(
        std::env::var("OPEN_SPACEWALK_LIVE").as_deref() == Ok("1"),
        "explicit live opt-in required"
    );
    let start = std::time::Instant::now();
    let mut gate = DecisionGate::new(config("http://127.0.0.1:18031"))?;
    gate.model =
        std::env::var("OPEN_SPACEWALK_DECISION_MODEL").unwrap_or_else(|_| "/models".into());
    gate.set_scene("A blank test canvas; no real desktop");
    let review = gate
        .review(
            frame,
            &[PlannedAction::Move {
                x: 20.,
                y: 20.,
                target_text: None,
                intent: Some("move on test canvas".into()),
            }],
        )
        .await;
    ensure!(
        !review.reason.starts_with("Decision unavailable"),
        "{}",
        review.reason
    );
    eprintln!(
        "LIVE stage=decision latency_ms={} verdict={:?}",
        start.elapsed().as_millis(),
        review.verdict
    );
    Ok(())
}
#[tokio::test]
#[ignore = "requires OPEN_SPACEWALK_LIVE=1 and the Decision tunnel on 18031"]
async fn decision_tunnel_reports_latency() -> Result<()> {
    let frame = protocol::Frame {
        rgb: vec![180; 1920 * 1080 * 3],
        width: 1920,
        height: 1080,
        timestamp: 1,
    };
    decision_probe(&frame).await
}
