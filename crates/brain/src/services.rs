//! Session-local model service contracts. No service is enabled implicitly.
use anyhow::Result;
use async_trait::async_trait;
use protocol::Frame;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServiceConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub timeout_ms: u64,
}
impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: String::new(),
            timeout_ms: 10000,
        }
    }
}
impl ServiceConfig {
    pub fn at(endpoint: &str) -> Self {
        Self {
            endpoint: endpoint.into(),
            ..Default::default()
        }
    }
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms)
    }
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(self.timeout_ms > 0, "service timeout must be positive");
        if self.enabled {
            anyhow::ensure!(
                !self.endpoint.is_empty(),
                "enabled service requires endpoint"
            );
        }
        Ok(())
    }
}
pub struct Speech {
    pub text: String,
    pub pieces: tokio::sync::mpsc::UnboundedReceiver<Pcm>,
}
#[derive(Clone, Debug, Default)]
pub struct Pcm {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
}
#[derive(Clone, Debug, Default)]
pub struct Understanding {
    pub scene: String,
    pub intent: String,
    pub speech: Option<Pcm>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Transcript {
    pub text: String,
    #[serde(rename = "final")]
    pub is_final: bool,
    pub utterance_id: String,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
#[async_trait]
pub trait Perception: Send {
    async fn observe(&mut self, frame: &Frame, pcm: &[i16]) -> Result<Understanding>;
    /// Session-lifetime stream, independent of planner calls. Implementations may
    /// consume inputs while a decode is in flight.
    async fn stream(
        &mut self,
        mut input: tokio::sync::watch::Receiver<Option<std::sync::Arc<PerceptionInput>>>,
        output: tokio::sync::mpsc::Sender<Observation>,
    ) -> Result<()> {
        while input.changed().await.is_ok() {
            let Some(chunk) = input.borrow_and_update().clone() else {
                continue;
            };
            let understanding = self.observe(&chunk.frame, &chunk.pcm).await?;
            output
                .send(Observation {
                    frame_timestamp: chunk.frame.timestamp,
                    received: std::time::Instant::now(),
                    understanding,
                })
                .await
                .map_err(|_| anyhow::anyhow!("perception output closed"))?;
        }
        Ok(())
    }
}
/// Follows the live video for the whole session, independent of requests.
#[async_trait]
pub trait Watcher: Send {
    async fn watch(
        &mut self,
        frames: tokio::sync::watch::Receiver<Option<std::sync::Arc<Frame>>>,
    ) -> Result<()>;
}
#[async_trait]
pub trait Stt: Send {
    async fn push(&mut self, pcm: &[i16], flush: bool) -> Result<Vec<Transcript>>;
    /// Names the user is likely to say, such as open programs.
    fn expect(&mut self, _names: Vec<String>) {}
}
#[async_trait]
pub trait Tts: Send {
    async fn synthesize(&mut self, text: &str) -> Result<Pcm>;
    /// Speech in pieces, the first as soon as it exists.
    async fn stream(&mut self, text: &str) -> Result<Speech> {
        let (tx, pieces) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(self.synthesize(text).await?);
        Ok(Speech {
            text: text.into(),
            pieces,
        })
    }
}
#[async_trait]
pub trait Grounder: Send {
    async fn ground(&mut self, target: &str, frame: &Frame) -> Result<Point>;
    /// `near` is the planner's own estimate in frame pixels.
    async fn ground_near(&mut self, target: &str, _near: Point, frame: &Frame) -> Result<Point> {
        self.ground(target, frame).await
    }
}
/// Makes pictures. Shapes arrive in painting order while the picture is written.
#[async_trait]
pub trait Drawer: Send {
    async fn draw(
        &mut self,
        subject: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<crate::picture::Shape>>>;
}
macro_rules! mock {
    ($name:ident,$output:ty,$trait:ident,$method:ident,($($arg:ident:$ty:ty),*)) => {
        #[derive(Default)] pub struct $name {pub replies:VecDeque<$output>}
        #[async_trait] impl $trait for $name {
            async fn $method(&mut self,$($arg:$ty),*)->Result<$output>{$(let _=$arg;)*self.replies.pop_front().ok_or_else(||anyhow::anyhow!("mock service unavailable"))}
        }
    };
}
mock!(MockPerception,Understanding,Perception,observe,(frame:&Frame,pcm:&[i16]));
mock!(MockStt,Vec<Transcript>,Stt,push,(pcm:&[i16],flush:bool));
mock!(MockTts,Pcm,Tts,synthesize,(text:&str));
mock!(MockGrounder,Point,Grounder,ground,(target:&str,frame:&Frame));
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn missing_gate_requires_confirmation() {
        use crate::gate::{Gate, MockGate, Verdict};
        let frame = Frame {
            rgb: vec![0; 12],
            width: 2,
            height: 2,
            timestamp: 1,
        };
        assert_eq!(
            MockGate::default().review(&frame, &[]).await.verdict,
            Verdict::Confirm
        );
    }
    #[tokio::test]
    async fn unavailable_mocks_never_invent_output() {
        let frame = Frame {
            rgb: vec![0; 12],
            width: 2,
            height: 2,
            timestamp: 1,
        };
        assert!(
            MockGrounder::default()
                .ground("Send", &frame)
                .await
                .is_err()
        );
        assert!(MockStt::default().push(&[0; 320], false).await.is_err());
        assert!(MockTts::default().synthesize("hello").await.is_err());
        assert!(
            MockPerception::default()
                .observe(&frame, &[])
                .await
                .is_err()
        );
    }
}

pub struct PerceptionInput {
    pub frame: std::sync::Arc<Frame>,
    pub pcm: Vec<i16>,
}

#[derive(Clone)]
pub struct Observation {
    pub frame_timestamp: u64,
    pub received: std::time::Instant,
    pub understanding: Understanding,
}
pub type SharedUnderstanding = std::sync::Arc<std::sync::Mutex<Option<Observation>>>;
pub type PerceptionStream = (Box<dyn Perception>, SharedUnderstanding);
#[derive(Default)]
pub struct SessionServices {
    pub stt: Option<Box<dyn Stt>>,
    pub perception: Option<Box<dyn Perception>>,
    pub watcher: Option<Box<dyn Watcher>>,
    pub grounder: Option<Box<dyn Grounder>>,
    pub tts: Option<Box<dyn Tts>>,
    pub drawer: Option<Box<dyn Drawer>>,
    pub understanding: SharedUnderstanding,
}
