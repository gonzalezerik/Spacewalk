use crate::services::{ServiceConfig, Stt, Transcript};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};
pub struct StreamingStt {
    cfg: ServiceConfig,
    ws: Option<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    names: Vec<String>,
    /// Whether this connection knows the current names.
    told: bool,
}
impl StreamingStt {
    pub fn new(cfg: ServiceConfig) -> Result<Self> {
        cfg.validate()?;
        Ok(Self {
            cfg,
            ws: None,
            names: Vec::new(),
            told: false,
        })
    }
    async fn message(ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) -> Result<Value> {
        loop {
            match ws.next().await.context("ASR disconnected")?? {
                Message::Text(text) => return Ok(serde_json::from_str(&text)?),
                Message::Ping(_) | Message::Pong(_) => {}
                _ => anyhow::bail!("ASR expected JSON message"),
            }
        }
    }
    async fn request(&mut self, pcm: &[i16], flush: bool) -> Result<Vec<Transcript>> {
        ensure!(self.cfg.enabled, "STT disabled");
        ensure!(pcm.len() <= 16000 * 30, "ASR chunk too large");
        if self.ws.is_none() {
            let (mut ws, _) = tokio_tungstenite::connect_async(&self.cfg.endpoint).await?;
            ws.send(Message::Text(
                json!({"type":"start","sample_rate":16000,"channels":1,"encoding":"pcm_s16le"})
                    .to_string()
                    .into(),
            ))
            .await?;
            ensure!(
                Self::message(&mut ws).await?["type"] == "ready",
                "ASR did not acknowledge start"
            );
            self.ws = Some(ws);
            self.told = false;
        }
        let ws = self.ws.as_mut().unwrap();
        if !self.told && !self.names.is_empty() {
            let names = json!({"type":"names","names":self.names});
            ws.send(Message::Text(names.to_string().into())).await?;
        }
        self.told = true;
        if !pcm.is_empty() {
            let bytes: Vec<u8> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
            ws.send(Message::Binary(bytes.into())).await?;
        }
        if flush {
            ws.send(Message::Text(json!({"type":"flush"}).to_string().into()))
                .await?;
        }
        let mut transcripts = vec![];
        loop {
            let value = if flush {
                Self::message(ws).await?
            } else {
                match tokio::time::timeout(std::time::Duration::from_millis(1), Self::message(ws))
                    .await
                {
                    Ok(value) => value?,
                    Err(_) => break,
                }
            };
            ensure!(value["type"] != "error", "ASR error: {}", value["message"]);
            ensure!(value["type"] == "transcript", "unexpected ASR message");
            let transcript: Transcript = serde_json::from_value(value)?;
            let done = transcript.is_final;
            transcripts.push(transcript);
            if flush && done {
                break;
            }
            ensure!(transcripts.len() < 128, "too many ASR messages");
        }
        Ok(transcripts)
    }
}
#[async_trait::async_trait]
impl Stt for StreamingStt {
    fn expect(&mut self, names: Vec<String>) {
        self.told &= names == self.names;
        self.names = names;
    }
    async fn push(&mut self, pcm: &[i16], flush: bool) -> Result<Vec<Transcript>> {
        let started = std::time::Instant::now();
        let timeout = self.cfg.timeout();
        let result = tokio::time::timeout(timeout, self.request(pcm, flush))
            .await
            .context("ASR timeout")
            .and_then(|r| r);
        if result.is_err() {
            self.ws = None;
        }
        if flush {
            eprintln!("stage=stt latency_ms={}", started.elapsed().as_millis());
        }
        result
    }
}
