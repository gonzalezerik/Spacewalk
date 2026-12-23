//! Wire types shared by the desktop service and its brains.
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub type CommandId = String;
#[derive(Clone, Debug)]
pub struct Frame {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub timestamp: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub session: SessionInfo,
    pub transport: Transport,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub transport: Transport,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transport {
    #[serde(rename = "type")]
    pub kind: String,
    pub dcid: u16,
    pub sdp: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionInfo {
    #[serde(rename = "type")]
    pub kind: String,
    pub computer: Computer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Computer {
    pub platform: String,
    #[serde(default)]
    pub command_extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawing: Option<Drawing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Timing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_profile: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drawing {
    pub supported: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub sleep_mode: String,
    pub client_monotonic: bool,
    pub client_action_freshness: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResult {
    pub command_id: CommandId,
    pub status: String,
    pub timestamp: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserInput {
    pub text: String,
    pub source: String,
    pub submission_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Command {
    #[serde(rename = "computer.move")]
    Move { x: Value, y: Value },
    #[serde(rename = "computer.drag")]
    Drag {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    /// One line with the button held down, through absolute positions.
    #[serde(rename = "computer.stroke")]
    Stroke { points: Vec<String>, button: String },
    #[serde(rename = "computer.hold")]
    Hold {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    #[serde(rename = "computer.press")]
    Press {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    /// A chord (`keys`, modifiers first) or a named system shortcut (`name`).
    #[serde(rename = "computer.hotkey")]
    Hotkey {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    #[serde(rename = "computer.text")]
    Text { text: String },
    #[serde(rename = "computer.release")]
    Release {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    #[serde(rename = "computer.scroll")]
    Scroll {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    #[serde(rename = "computer.click")]
    Click {
        #[serde(flatten)]
        fields: serde_json::Map<String, Value>,
    },
    #[serde(rename = "computer.ink")]
    Ink {
        tool: String,
        points: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        size: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    #[serde(rename = "annotations.clear")]
    Clear,
    #[serde(rename = "computer.confirm")]
    Confirm { prompt: String },
    #[serde(rename = "computer.confirm.cancel")]
    ConfirmCancel,
    #[serde(rename = "computer.safety.started")]
    SafetyStarted,
    #[serde(rename = "computer.safety.finished")]
    SafetyFinished,
    #[serde(rename = "computer.label.updated")]
    LabelUpdated { label: String },
    #[serde(rename = "computer.hangup")]
    Hangup,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateOp {
    Begin,
    Delta,
    Ready,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandUpdate {
    pub op: UpdateOp,
    pub command_id: CommandId,
    pub command: Command,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServerEvent {
    #[serde(rename = "computer.ink")]
    Ink {
        event_id: String,
        tool: String,
        points: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        size: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    #[serde(rename = "annotations.clear")]
    AnnotationsClear { event_id: String },
    #[serde(rename = "computer.confirm")]
    Confirm {
        event_id: String,
        command_id: String,
        prompt: String,
    },
    #[serde(rename = "computer.confirm.cancel")]
    ConfirmCancel {
        event_id: String,
        command_id: String,
    },
    #[serde(rename = "computer.safety.started")]
    SafetyStarted { event_id: String },
    #[serde(rename = "computer.safety.finished")]
    SafetyFinished { event_id: String },
    #[serde(rename = "computer.label.updated")]
    LabelUpdated { event_id: String, label: String },
    #[serde(rename = "computer.hangup")]
    Hangup {
        event_id: String,
        command_id: String,
    },
    #[serde(rename = "session.created")]
    SessionCreated {
        event_id: String,
        session: SessionInfo,
    },
    #[serde(rename = "input.accepted")]
    InputAccepted {
        event_id: String,
        client_event_id: String,
    },
    #[serde(rename = "computer.commands")]
    Commands {
        event_id: String,
        batch_seq: u64,
        updates: Vec<CommandUpdate>,
    },
    #[serde(rename = "error")]
    Error {
        event_id: String,
        code: String,
        message: String,
        param: String,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientEvent {
    #[serde(rename = "input.text.append")]
    Input {
        event_id: String,
        #[serde(flatten)]
        input: UserInput,
    },
    #[serde(rename = "computer.command.results")]
    Results {
        event_id: String,
        results: Vec<CommandResult>,
        held_modifiers: Vec<String>,
    },
    /// Optional: the window manager's current window list.
    #[serde(rename = "desktop.windows")]
    Windows {
        event_id: String,
        windows: Vec<DesktopWindow>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWindow {
    pub app_id: String,
    pub title: String,
    pub focused: bool,
}
impl ServerEvent {
    pub fn set_event_id(&mut self, id: String) {
        let (Self::Ink { event_id, .. }
        | Self::AnnotationsClear { event_id, .. }
        | Self::Confirm { event_id, .. }
        | Self::ConfirmCancel { event_id, .. }
        | Self::SafetyStarted { event_id, .. }
        | Self::SafetyFinished { event_id, .. }
        | Self::LabelUpdated { event_id, .. }
        | Self::Hangup { event_id, .. }
        | Self::SessionCreated { event_id, .. }
        | Self::InputAccepted { event_id, .. }
        | Self::Commands { event_id, .. }
        | Self::Error { event_id, .. }) = self;
        *event_id = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn roundtrip<T: serde::de::DeserializeOwned + Serialize>(s: &str) {
        let value: Value = serde_json::from_str(s).unwrap();
        let typed: T = serde_json::from_str(s).unwrap();
        assert_eq!(value, serde_json::to_value(typed).unwrap());
    }
    #[test]
    fn exact_documented_examples() {
        roundtrip::<Offer>(include_str!("../tests/offer.json"));
        let ink: Vec<Value> = serde_json::from_str(include_str!("../tests/ink.json")).unwrap();
        for value in ink {
            let cmd: Command = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(value, serde_json::to_value(cmd).unwrap());
        }
        roundtrip::<ClientEvent>(include_str!("../tests/results.json"));
    }
    #[test]
    fn rejects_extra_result_fields() {
        let mut value: Value = serde_json::from_str(include_str!("../tests/results.json")).unwrap();
        value["results"][0]["detail"] = Value::from("unsupported");
        assert!(serde_json::from_value::<ClientEvent>(value).is_err());
    }
    #[test]
    fn rejects_unknown_session_fields() {
        let mut v: Value = serde_json::from_str(include_str!("../tests/offer.json")).unwrap();
        v["session"]["computer"]["speed"] = Value::from("fast");
        assert!(serde_json::from_value::<Offer>(v).is_err());
    }
}
