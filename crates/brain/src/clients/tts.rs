use crate::services::{Pcm, ServiceConfig, Speech, Tts};
use anyhow::{Result, ensure};
use serde_json::json;
pub struct QwenTts {
    cfg: ServiceConfig,
    client: reqwest::Client,
}
pub fn decode_wav(bytes: &[u8]) -> Result<Pcm> {
    ensure!(bytes.len() <= 16 * 1024 * 1024, "WAV exceeds limit");
    let mut wav = hound::WavReader::new(std::io::Cursor::new(bytes))?;
    let spec = wav.spec();
    ensure!(
        (1..=2).contains(&spec.channels) && (8000..=96000).contains(&spec.sample_rate),
        "unsupported WAV format"
    );
    let interleaved: Vec<i16> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => wav
            .samples::<i16>()
            .collect::<std::result::Result<_, _>>()?,
        (hound::SampleFormat::Float, 32) => wav
            .samples::<f32>()
            .map(|s| s.map(|v| (v.clamp(-1., 1.) * 32767.) as i16))
            .collect::<std::result::Result<_, _>>()?,
        _ => anyhow::bail!("expected PCM16 or float32 WAV"),
    };
    ensure!(
        interleaved.len().is_multiple_of(spec.channels as usize),
        "truncated WAV samples"
    );
    let samples = interleaved
        .chunks_exact(spec.channels as usize)
        .map(|s| (s.iter().map(|v| i32::from(*v)).sum::<i32>() / spec.channels as i32) as i16)
        .collect();
    Ok(Pcm {
        samples,
        sample_rate: spec.sample_rate,
    })
}
impl QwenTts {
    pub fn new(cfg: ServiceConfig) -> Result<Self> {
        cfg.validate()?;
        let client = reqwest::Client::builder().timeout(cfg.timeout()).build()?;
        Ok(Self { cfg, client })
    }
}
#[async_trait::async_trait]
impl Tts for QwenTts {
    async fn stream(&mut self, text: &str) -> Result<Speech> {
        ensure!(self.cfg.enabled, "TTS disabled");
        ensure!(
            !text.trim().is_empty() && text.len() <= 8192,
            "invalid utterance"
        );
        let start = std::time::Instant::now();
        let url = format!("{}/stream", self.cfg.endpoint.trim_end_matches('/'));
        let mut response = self
            .client
            .post(url)
            .json(&json!({"text":text}))
            .send()
            .await?;
        let (tx, pieces) = tokio::sync::mpsc::unbounded_channel();
        let speech = Speech {
            text: text.into(),
            pieces,
        };
        // Services that only make whole recordings still work.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let _ = tx.send(self.synthesize(text).await?);
            return Ok(speech);
        }
        response = response.error_for_status()?;
        let sample_rate = response
            .headers()
            .get("x-sample-rate")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .unwrap_or(24_000);
        tokio::spawn(async move {
            let (mut bytes, mut total) = (Vec::new(), 0);
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
                    Ok(None) => break,
                    Err(e) => {
                        eprintln!("speech ended early: {e}");
                        break;
                    }
                }
                let whole = bytes.len() / 2 * 2;
                if total == 0 && whole > 0 {
                    eprintln!("stage=tts first_sound_ms={}", start.elapsed().as_millis());
                }
                total += whole;
                let samples = bytes
                    .drain(..whole)
                    .collect::<Vec<u8>>()
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect();
                let piece = Pcm {
                    samples,
                    sample_rate,
                };
                if total > 16 * 1024 * 1024 || tx.send(piece).is_err() {
                    break;
                }
            }
        });
        Ok(speech)
    }
    async fn synthesize(&mut self, text: &str) -> Result<Pcm> {
        ensure!(self.cfg.enabled, "TTS disabled");
        ensure!(
            !text.trim().is_empty() && text.len() <= 8192,
            "invalid utterance"
        );
        let start = std::time::Instant::now();
        let response = self
            .client
            .post(format!(
                "{}/synthesize",
                self.cfg.endpoint.trim_end_matches('/')
            ))
            .json(&json!({"text":text}))
            .send()
            .await?
            .error_for_status()?;
        ensure!(
            response
                .content_length()
                .is_none_or(|n| n <= 16 * 1024 * 1024),
            "WAV exceeds limit"
        );
        let pcm = decode_wav(&response.bytes().await?)?;
        eprintln!("stage=tts latency_ms={}", start.elapsed().as_millis());
        Ok(pcm)
    }
}
