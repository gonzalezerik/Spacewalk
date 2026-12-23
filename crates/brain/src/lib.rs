//! Brain contract implemented by planners and called by the service.
//!
//! `ScriptedBrain` (below) is the deterministic credential-free brain for
//! service integration tests. `ModelBrain` plans from live scene text.

pub mod brain;
pub mod clients;
pub mod easel;
pub mod gate;
pub mod picture;
pub mod planner;
pub mod script;
pub mod services;

pub use brain::{ModelBrain, ModelBrainConfig};
pub use gate::{DeterministicGate, Gate, GateReason};
pub use planner::{HttpPlanner, Planner, PlannerConfig};

use anyhow::Result;
use async_trait::async_trait;
use protocol::{Command, CommandId, CommandResult, Frame, ServerEvent, SessionInfo, UserInput};
use std::sync::Arc;

#[async_trait]
pub trait Brain: Send {
    fn cancel(&mut self) {}
    fn take_stt(&mut self) -> Option<Box<dyn services::Stt>> {
        None
    }
    fn take_perception(&mut self) -> Option<services::PerceptionStream> {
        None
    }
    fn take_watcher(&mut self) -> Option<Box<dyn services::Watcher>> {
        None
    }
    async fn start(&mut self, session: &SessionInfo) -> Result<()>;
    async fn on_input(&mut self, input: UserInput, io: &mut dyn BrainIo) -> Result<()>;
    async fn on_results(&mut self, results: &[CommandResult], io: &mut dyn BrainIo) -> Result<()>;
}

#[async_trait]
pub trait BrainIo: Send {
    async fn play_audio(&mut self, _pcm: services::Pcm) -> Result<()> {
        anyhow::bail!("audio output unavailable")
    }
    async fn play_speech(&mut self, mut speech: services::Speech) -> Result<()> {
        while let Some(pcm) = speech.pieces.recv().await {
            self.play_audio(pcm).await?;
        }
        Ok(())
    }
    fn latest_frame(&self) -> Option<Arc<Frame>>;
    async fn next_frame(&mut self, after: Option<u64>) -> Result<Arc<Frame>>;
    async fn send_commands(&mut self, cmds: Vec<Command>) -> Result<Vec<CommandId>>;
    /// Wait for this batch's execution results before planning another batch.
    async fn wait_results(&mut self, _ids: &[CommandId]) -> Result<Vec<CommandResult>> {
        Ok(Vec::new())
    }
    /// The client's window list, when it reports one.
    fn windows(&self) -> Option<Vec<protocol::DesktopWindow>> {
        None
    }
    /// Titles of windows focused before the current one, newest first.
    fn earlier_windows(&self) -> Vec<String> {
        Vec::new()
    }
    async fn confirm(&mut self, prompt: &str) -> Result<bool>;
    /// Asks on the screen and out loud at the same time.
    async fn confirm_aloud(&mut self, prompt: &str, _speech: services::Speech) -> Result<bool> {
        self.confirm(prompt).await
    }
    async fn send_event(&mut self, ev: ServerEvent) -> Result<()>;
}

/// Deterministic brain for credential-free service integration tests.
#[derive(Default)]
pub struct ScriptedBrain {
    pub results: Vec<CommandResult>,
}
#[async_trait]
impl Brain for ScriptedBrain {
    async fn start(&mut self, _: &SessionInfo) -> Result<()> {
        Ok(())
    }
    async fn on_input(&mut self, input: UserInput, io: &mut dyn BrainIo) -> Result<()> {
        io.send_commands(vec![
            Command::Ink {
                tool: "text1".into(),
                points: vec!["32,32".into()],
                color: Some("blue".into()),
                size: 32,
                text: Some(input.text),
            },
            Command::Move {
                x: 64.into(),
                y: 64.into(),
            },
            Command::Click {
                fields: serde_json::json!({"x": 64, "y": 64, "button": "left"})
                    .as_object()
                    .expect("click fields object")
                    .clone(),
            },
        ])
        .await?;
        Ok(())
    }
    async fn on_results(&mut self, results: &[CommandResult], _: &mut dyn BrainIo) -> Result<()> {
        self.results.extend_from_slice(results);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Io {
        commands: Vec<Command>,
    }
    #[async_trait]
    impl BrainIo for Io {
        fn latest_frame(&self) -> Option<Arc<Frame>> {
            None
        }
        async fn next_frame(&mut self, _: Option<u64>) -> Result<Arc<Frame>> {
            anyhow::bail!("no frame")
        }
        async fn send_commands(&mut self, c: Vec<Command>) -> Result<Vec<CommandId>> {
            self.commands.extend(c);
            Ok(vec!["a".into(), "b".into()])
        }
        async fn confirm(&mut self, _: &str) -> Result<bool> {
            Ok(false)
        }
        async fn send_event(&mut self, _: ServerEvent) -> Result<()> {
            Ok(())
        }
    }
    #[tokio::test]
    async fn scripted_reply_draws_moves_and_clicks() {
        let mut b = ScriptedBrain::default();
        let mut io = Io::default();
        b.on_input(
            UserInput {
                text: "hello".into(),
                source: "typed".into(),
                submission_id: "s".into(),
            },
            &mut io,
        )
        .await
        .unwrap();
        assert!(matches!(&io.commands[0],Command::Ink{text:Some(t),..} if t=="hello"));
        assert!(matches!(io.commands[1], Command::Move { .. }));
        match &io.commands[2] {
            Command::Click { fields } => {
                assert_eq!(fields["x"], serde_json::json!(64));
                assert_eq!(fields["y"], serde_json::json!(64));
                assert_eq!(fields["button"], serde_json::json!("left"));
            }
            other => panic!("expected click, got {other:?}"),
        }
        assert_eq!(io.commands.len(), 3);
    }
}
