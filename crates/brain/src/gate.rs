//! Deterministic review gate: decides, before any batch is sent, whether a
//! planned action is consequential and must be confirmed by the user first.
//!
//! The planner reports what it *sees* (`target_text` / `intent` on pointer
//! actions, the payload on text/press actions); this module matches those
//! against a fixed rule table. No model is involved here, so the gate is
//! deterministic and unit-testable. `Gate` is a trait so a learned gate
//! (e.g. Nemotron 3.5 Decision) can plug in later without touching the
//! planner loop.

use crate::planner::PlannedAction;

/// Why an action was judged consequential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateReason {
    /// Click/text targeted a control whose label or intent matches a
    /// consequential keyword (send, delete, pay, ...).
    ConsequentialTarget { keyword: String, evidence: String },
    /// A destructive keyboard shortcut (Delete, Shift+Delete, Ctrl+Enter...).
    DestructiveShortcut { keys: String },
}

impl std::fmt::Display for GateReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GateReason::ConsequentialTarget { keyword, evidence } => {
                write!(f, "'{evidence}' matches consequential keyword '{keyword}'")
            }
            GateReason::DestructiveShortcut { keys } => {
                write!(f, "destructive shortcut {keys}")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Allow,
    Confirm,
    Block,
}
#[derive(Clone, Debug)]
pub struct Review {
    pub verdict: Verdict,
    pub reason: String,
}
impl Review {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            verdict: Verdict::Confirm,
            reason: reason.into(),
        }
    }
    pub fn stricter(self, other: Self) -> Self {
        if self.verdict >= other.verdict {
            self
        } else {
            other
        }
    }
}
#[async_trait::async_trait]
pub trait Gate: Send {
    fn set_scene(&mut self, _scene: &str) {}
    /// `Some(reason)` if this action needs confirmation before execution.
    fn check(&self, action: &PlannedAction) -> Option<GateReason>;

    /// Review failures must request confirmation, never silently allow a batch.
    async fn review(&mut self, _frame: &protocol::Frame, actions: &[PlannedAction]) -> Review {
        match self.check_batch(actions) {
            Some((_, reason)) => Review::unavailable(reason.to_string()),
            None => Review {
                verdict: Verdict::Allow,
                reason: String::new(),
            },
        }
    }
    /// First consequential action in the batch, if any. Gate runs on the
    /// whole batch before anything is sent.
    fn check_batch(&self, actions: &[PlannedAction]) -> Option<(usize, GateReason)> {
        actions
            .iter()
            .enumerate()
            .find_map(|(i, a)| self.check(a).map(|r| (i, r)))
    }
}

#[derive(Default)]
pub struct MockGate {
    pub replies: std::collections::VecDeque<Review>,
}
#[async_trait::async_trait]
impl Gate for MockGate {
    fn check(&self, _: &PlannedAction) -> Option<GateReason> {
        None
    }
    async fn review(&mut self, _: &protocol::Frame, _: &[PlannedAction]) -> Review {
        self.replies
            .pop_front()
            .unwrap_or_else(|| Review::unavailable("mock gate unavailable"))
    }
}

/// Consequential target keywords (matched case-insensitively as a token
/// prefix, so "Send" and "sent" both trip on `send`).
pub const CONSEQUENTIAL_KEYWORDS: &[&str] = &[
    "send",
    "submit",
    "delete",
    "remove",
    "pay",
    "buy",
    "purchase",
    "transfer",
    "publish",
    "post",
    "confirm",
    "install",
    "format",
    "discard",
    "uninstall",
    "revert",
    "erase",
];

/// Destructive shortcuts, normalized to lowercase with `+` separators.
/// Ctrl+Enter is included because in mail clients it sends the message;
/// Shift+Delete and plain Delete permanently remove content.
pub const DESTRUCTIVE_SHORTCUTS: &[&str] = &[
    "delete",
    "shift+delete",
    "ctrl+delete",
    "ctrl+shift+delete",
    "ctrl+enter",
    "ctrl+return",
];

#[derive(Clone, Debug, Default)]
pub struct DeterministicGate;

impl DeterministicGate {
    pub fn new() -> Self {
        Self
    }

    /// Whether a label is the title of some content ("Trump deletes post
    /// about ...") and not a control. Controls are short or start with the verb.
    fn is_content_title(label: &str) -> bool {
        let words: Vec<_> = label.split_whitespace().collect();
        words.len() >= 7
            && words
                .first()
                .is_some_and(|w| Self::keyword_hit(w).is_none())
    }

    /// "the third post" names a thing; "Post" and "post the reply" act.
    fn is_noun(before: Option<&str>, after: Option<&str>) -> bool {
        const DETERMINERS: &[&str] = &[
            "a", "an", "the", "this", "that", "first", "second", "third", "fourth", "fifth",
            "sixth", "seventh", "eighth", "ninth", "tenth", "next", "previous", "last", "top",
            "reddit", "blog", "forum",
        ];
        const CONTROLS: &[&str] = &["button", "now", "comment", "reply", "it", "this", "control"];
        before.is_some_and(|w| DETERMINERS.contains(&w))
            && !after.is_some_and(|w| CONTROLS.contains(&w))
    }

    /// Buttons that begin with a consequential verb, and destructive shortcuts:
    /// no model may wave these through.
    pub fn always_asks(action: &PlannedAction) -> bool {
        match action {
            PlannedAction::Click {
                target_text: Some(label),
                ..
            } => {
                !Self::is_content_title(label)
                    && label
                        .split_whitespace()
                        .next()
                        .is_some_and(|w| Self::keyword_hit(w).is_some())
            }
            PlannedAction::Press { .. } | PlannedAction::Hold { .. } => {
                DeterministicGate.check(action).is_some()
            }
            _ => false,
        }
    }

    fn keyword_hit(evidence: &str) -> Option<String> {
        let lower = evidence.to_lowercase();
        // Tokenize on non-alphanumerics; a token trips if it starts with a
        // keyword ("Delete", "deleted", "Send now", "Pay now" all match).
        let tokens: Vec<_> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        for (i, token) in tokens.iter().enumerate() {
            let before = i.checked_sub(1).map(|b| tokens[b]);
            if matches!(*token, "post" | "posts")
                && Self::is_noun(before, tokens.get(i + 1).copied())
            {
                continue;
            }
            if let Some(kw) = CONSEQUENTIAL_KEYWORDS.iter().find(|kw| {
                token.starts_with(**kw)
                    || (kw.ends_with('e') && token.starts_with(&kw[..kw.len() - 1]))
            }) {
                return Some((*kw).to_string());
            }
        }
        None
    }

    fn normalized_shortcut(keys: &[String]) -> String {
        let mut ks: Vec<String> = keys
            .iter()
            .map(|k| k.to_lowercase())
            .map(|k| match k.as_str() {
                "return" | "enter" => "enter".to_string(),
                "del" | "backspace" => "delete".to_string(),
                "cmd" | "command" | "super" => "meta".to_string(),
                other => other.to_string(),
            })
            .collect();
        ks.sort();
        // Order modifiers before the trigger key for a canonical form.
        const MODS: [&str; 5] = ["ctrl", "alt", "shift", "meta", "option"];
        ks.sort_by_key(|k| if MODS.contains(&k.as_str()) { 0 } else { 1 });
        ks.join("+")
    }
}

impl Gate for DeterministicGate {
    fn check(&self, action: &PlannedAction) -> Option<GateReason> {
        match action {
            PlannedAction::Click {
                target_text,
                intent,
                ..
            }
            | PlannedAction::Move {
                target_text,
                intent,
                ..
            }
            | PlannedAction::Drag {
                target_text,
                intent,
                ..
            } => {
                for evidence in [target_text.as_deref(), intent.as_deref()]
                    .into_iter()
                    .flatten()
                    .skip(usize::from(
                        target_text.as_deref().is_some_and(Self::is_content_title),
                    ))
                {
                    if let Some(keyword) = Self::keyword_hit(evidence) {
                        return Some(GateReason::ConsequentialTarget {
                            keyword,
                            evidence: evidence.to_string(),
                        });
                    }
                }
                None
            }
            PlannedAction::Text { text, intent, .. } => {
                // Typing into a consequential control, or typing a payload
                // the planner flags as consequential, needs review. Plain
                // typed text alone is not matched against keywords: typing
                // the word "delete" into a search box is not destructive.
                if let Some(intent) = intent
                    && let Some(keyword) = Self::keyword_hit(intent)
                {
                    return Some(GateReason::ConsequentialTarget {
                        keyword,
                        evidence: intent.to_string(),
                    });
                }
                let _ = text;
                None
            }
            PlannedAction::Press { keys, .. } => {
                let norm = Self::normalized_shortcut(keys);
                if DESTRUCTIVE_SHORTCUTS.contains(&norm.as_str()) {
                    return Some(GateReason::DestructiveShortcut { keys: norm });
                }
                None
            }
            PlannedAction::Hold { keys, .. } => {
                // A held modifier alone is not destructive; a held
                // Delete key is.
                let norm = Self::normalized_shortcut(keys);
                if norm == "delete" || norm == "shift+delete" {
                    return Some(GateReason::DestructiveShortcut { keys: norm });
                }
                None
            }
            _ => None,
        }
    }
}

#[async_trait::async_trait]
impl Gate for Box<dyn Gate> {
    fn set_scene(&mut self, scene: &str) {
        (**self).set_scene(scene);
    }
    fn check(&self, action: &PlannedAction) -> Option<GateReason> {
        (**self).check(action)
    }
    async fn review(&mut self, frame: &protocol::Frame, actions: &[PlannedAction]) -> Review {
        (**self).review(frame, actions).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::PlannedAction;

    fn click(target: Option<&str>, intent: Option<&str>) -> PlannedAction {
        PlannedAction::Click {
            x: 10.0,
            y: 20.0,
            target_text: target.map(str::to_string),
            intent: intent.map(str::to_string),
            count: None,
            button: None,
        }
    }

    #[test]
    fn consequential_clicks_are_flagged() {
        let gate = DeterministicGate::new();
        for label in [
            "Send",
            "send now",
            "Delete",
            "Remove item",
            "Pay",
            "Buy now",
            "Purchase",
            "Transfer funds",
            "Publish",
            "Post comment",
            "Confirm order",
            "Install",
            "Format disk",
        ] {
            assert!(gate.check(&click(Some(label), None)).is_some(), "{label}");
        }
        assert!(gate.check(&click(None, Some("submit the form"))).is_some());
        assert!(
            gate.check(&click(None, Some("deleting the file")))
                .is_some()
        );
        assert!(
            gate.check(&click(Some("Save"), Some("send the email")))
                .is_some()
        );
    }

    #[test]
    fn benign_clicks_pass() {
        let gate = DeterministicGate::new();
        for label in ["OK", "Cancel", "Save", "Open", "Search", "Settings", "Help"] {
            assert!(gate.check(&click(Some(label), None)).is_none(), "{label}");
        }
        assert!(gate.check(&click(None, None)).is_none());
    }

    #[test]
    fn destructive_shortcuts_are_flagged() {
        let gate = DeterministicGate::new();
        for keys in [
            vec!["delete".into()],
            vec!["shift".into(), "delete".into()],
            vec!["ctrl".into(), "enter".into()],
            vec!["ctrl".into(), "return".into()],
            vec!["ctrl".into(), "shift".into(), "delete".into()],
        ] {
            let action = PlannedAction::Press {
                keys: keys.clone(),
                character: None,
            };
            assert!(gate.check(&action).is_some(), "{keys:?}");
        }
        for keys in [
            vec!["ctrl".into(), "c".into()],
            vec!["ctrl".into(), "l".into()],
            vec!["escape".into()],
            vec!["a".into()],
        ] {
            let action = PlannedAction::Press {
                keys: keys.clone(),
                character: None,
            };
            assert!(gate.check(&action).is_none(), "{keys:?}");
        }
    }

    #[test]
    fn plain_text_is_not_flagged_by_payload_alone() {
        let gate = DeterministicGate::new();
        let action = PlannedAction::Text {
            text: "delete this file please".into(),
            intent: None,
        };
        assert!(gate.check(&action).is_none());
        let action = PlannedAction::Text {
            text: "hello".into(),
            intent: Some("send the message".into()),
        };
        assert!(gate.check(&action).is_some());
    }

    #[test]
    fn batch_reports_first_consequential() {
        let gate = DeterministicGate::new();
        let batch = vec![click(Some("Open"), None), click(Some("Delete"), None)];
        let (idx, _) = gate.check_batch(&batch).expect("consequential in batch");
        assert_eq!(idx, 1);
        assert!(gate.check_batch(&[click(Some("OK"), None)]).is_none());
    }

    #[test]
    fn content_titles_and_nouns_pass_but_controls_do_not() {
        let click = |target: &str, intent: &str| {
            DeterministicGate.check(&PlannedAction::Click {
                x: 1.,
                y: 1.,
                target_text: Some(target.into()),
                intent: Some(intent.into()),
                count: None,
                button: None,
            })
        };
        for (target, intent) in [
            (
                "Trump Deletes Post Exposing His Real Plan for Greenland",
                "open the third post",
            ),
            ("title of the third post", "open the post"),
            ("Oil for a home deep fryer", "open third post"),
        ] {
            assert!(click(target, intent).is_none(), "{target} / {intent}");
        }
        for (target, intent) in [
            ("Post", "publish"),
            ("Post", ""),
            ("the Post button", ""),
            ("Post comment", ""),
            ("Create", "post the reply"),
            ("Create", "publish the post"),
            ("Delete all of the messages in this conversation", "tidy up"),
            ("Yes, I am sure that I want this", "delete the account"),
            ("Delete post", ""),
        ] {
            assert_eq!(
                DeterministicGate::always_asks(&PlannedAction::Click {
                    x: 1.,
                    y: 1.,
                    target_text: Some(target.into()),
                    intent: None,
                    count: None,
                    button: None,
                }),
                target.starts_with("Post") || target.starts_with("Delete")
            );
            assert!(click(target, intent).is_some(), "{target} / {intent}");
        }
    }
}
