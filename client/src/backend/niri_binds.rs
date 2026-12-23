//! Shortcuts from the user's niri config.
//!
//! niri does not match shortcuts against virtual-keyboard input, so a bound
//! chord is run through `niri msg action` instead of being typed.
use std::path::PathBuf;

/// Ending or freezing the session would also end the operator's control.
const REFUSED: &[&str] = &[
    "quit",
    "suspend",
    "power-off-monitors",
    "toggle-keyboard-shortcuts-inhibit",
];
const CONTEXT_LIMIT: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bind {
    /// Lowercase, modifiers sorted, key last; niri's `Mod` is `super`.
    chord: Vec<String>,
    /// Action name followed by its arguments.
    action: Vec<String>,
}

impl Bind {
    pub(crate) fn refused(&self) -> bool {
        REFUSED.contains(&self.action[0].as_str())
    }

    pub(crate) fn closes_window(&self) -> bool {
        self.action[0] == "close-window"
    }

    pub(crate) fn args(&self) -> Vec<&str> {
        let mut args = vec!["msg", "action", self.action[0].as_str()];
        if self.action.len() > 1 {
            args.push("--");
            args.extend(self.action[1..].iter().map(String::as_str));
        }
        args
    }
}

pub(crate) const BAR: &str = "freefall-bar";

/// When the control bar has the keyboard, the window the user last worked in on
/// the same workspace: `Some(None)` if there is none, `None` if the bar has no focus.
pub(crate) fn behind_bar(windows: &[serde_json::Value]) -> Option<Option<u64>> {
    let bar = windows
        .iter()
        .find(|w| w["app_id"] == BAR && w["is_focused"] == true)?;
    let last = windows
        .iter()
        .filter(|w| w["app_id"] != BAR && w["workspace_id"] == bar["workspace_id"])
        .max_by_key(|w| {
            let at = &w["focus_timestamp"];
            (at["secs"].as_u64(), at["nanos"].as_u64())
        });
    Some(last.and_then(|w| w["id"].as_u64()))
}

fn config_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("NIRI_CONFIG").filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("niri/config.kdl"))
}

/// Read on every use so edits apply without a restart.
pub(crate) fn load() -> Vec<Bind> {
    config_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

pub(crate) fn find<'a>(binds: &'a [Bind], key: &str, mods: &[String]) -> Option<&'a Bind> {
    let chord = normalize(mods.iter().map(String::as_str).chain([key]));
    binds.iter().find(|bind| bind.chord == chord)
}

fn normalize<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut chord: Vec<String> = parts
        .map(|part| {
            let part = part.trim().to_ascii_lowercase();
            match part.as_str() {
                "mod" | "cmd" | "command" | "meta" | "logo" | "win" | "windows" => "super".into(),
                "control" => "ctrl".into(),
                "option" => "alt".into(),
                "enter" => "return".into(),
                "esc" => "escape".into(),
                _ => part,
            }
        })
        .collect();
    if let Some((_, mods)) = chord.split_last_mut() {
        mods.sort();
    }
    chord
}

/// Parses single-line binds: `Mod+D prop=value { action "arg"; }`.
fn parse(text: &str) -> Vec<Bind> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Bind> {
    let line = line.trim();
    if line.starts_with("//") || line.starts_with("/-") {
        return None;
    }
    let (chord, _) = line.split_once(char::is_whitespace)?;
    if !chord.contains('+') {
        return None;
    }
    let mut quoted = false;
    let open = line.char_indices().find_map(|(at, ch)| {
        quoted ^= ch == '"';
        (ch == '{' && !quoted).then_some(at)
    })?;
    let body = line[open + 1..].trim();
    let mut action = words(body)?;
    // Properties have no portable `niri msg action` spelling, except this
    // one, whose action is refused anyway.
    action.retain(|word| word != "skip-confirmation=true");
    if action.is_empty() {
        return None;
    }
    Some(Bind {
        chord: normalize(chord.split('+')),
        action,
    })
}

/// Splits an action up to its `;` or `}`. Bare properties reject the bind.
fn words(body: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut chars = body.chars().peekable();
    loop {
        match chars.peek()? {
            ';' | '}' => return Some(words),
            '"' => {
                chars.next();
                let mut word = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            ch @ ('"' | '\\' | '/') => word.push(ch),
                            _ => return None,
                        },
                        ch => word.push(ch),
                    }
                }
                words.push(word);
            }
            ch if ch.is_whitespace() => {
                chars.next();
            }
            _ => {
                let mut word = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_whitespace() || matches!(ch, ';' | '}') {
                        break;
                    }
                    word.push(ch);
                    chars.next();
                }
                if word.contains('=') && word != "skip-confirmation=true" {
                    return None;
                }
                words.push(word);
            }
        }
    }
}

/// Session-context text listing the shortcuts the operator may use.
pub(crate) fn describe(binds: &[Bind]) -> String {
    let list: Vec<String> = binds
        .iter()
        .filter(|bind| !bind.refused())
        .take(CONTEXT_LIMIT)
        .map(|bind| format!("{} = {}", bind.chord.join("+"), bind.action.join(" ")))
        .collect();
    if list.is_empty() {
        return String::new();
    }
    format!(
        " Window manager shortcuts available through hotkey: {}.",
        list.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
binds {
    // Mod+X { close-window; }
    Mod+d { spawn "noctalia" "msg" "panel-toggle" "launcher"; }
    Mod+Shift+q { close-window; }
    Mod+p hotkey-overlay-title="Picture {in} picture" allow-inhibiting=false { spawn "pip"; }
    Mod+e { set-column-width "50%"; }
    Mod+2 { focus-workspace 2; }
    Mod+Shift+e { quit skip-confirmation=true; }
    Mod+s { screenshot show-pointer=false; }
}
"#;

    fn args(key: &str, mods: &[&str]) -> Option<Vec<String>> {
        let binds = parse(CONFIG);
        let mods: Vec<String> = mods.iter().map(|m| m.to_string()).collect();
        find(&binds, key, &mods).map(|b| b.args().iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn bound_chords_become_niri_actions() {
        assert_eq!(
            args("D", &["cmd"]).unwrap(),
            [
                "msg",
                "action",
                "spawn",
                "--",
                "noctalia",
                "msg",
                "panel-toggle",
                "launcher"
            ]
        );
        assert_eq!(
            args("q", &["shift", "super"]).unwrap(),
            ["msg", "action", "close-window"]
        );
        assert_eq!(
            args("2", &["super"]).unwrap(),
            ["msg", "action", "focus-workspace", "--", "2"]
        );
        assert_eq!(
            args("e", &["super"]).unwrap(),
            ["msg", "action", "set-column-width", "--", "50%"]
        );
    }

    #[test]
    fn unbound_commented_and_unsupported_chords_are_not_matched() {
        assert!(args("x", &["super"]).is_none());
        assert!(args("c", &["ctrl"]).is_none());
        assert!(args("s", &["super"]).is_none());
    }

    #[test]
    fn braces_in_a_title_do_not_become_an_action() {
        assert_eq!(
            args("p", &["super"]).unwrap(),
            ["msg", "action", "spawn", "--", "pip"]
        );
    }

    #[test]
    fn keys_go_to_the_window_behind_the_bar() {
        let window = |id: u64, app: &str, focused: bool, workspace: u64, secs: u64| {
            serde_json::json!({"id":id,"app_id":app,"is_focused":focused,
                "workspace_id":workspace,"focus_timestamp":{"secs":secs,"nanos":0}})
        };
        let old = window(1, "foot", false, 1, 10);
        let browser = window(2, "helium", false, 1, 20);
        let elsewhere = window(3, "krita", false, 2, 30);
        let bar = window(4, BAR, true, 1, 40);
        assert_eq!(
            behind_bar(&[old.clone(), browser, elsewhere.clone(), bar.clone()]),
            Some(Some(2))
        );
        assert_eq!(behind_bar(&[elsewhere, bar]), Some(None));
        assert_eq!(behind_bar(&[old, window(4, BAR, false, 1, 5)]), None);
    }

    #[test]
    fn quitting_is_refused_and_hidden() {
        let binds = parse(CONFIG);
        assert!(
            find(&binds, "e", &["super".into(), "shift".into()])
                .unwrap()
                .refused()
        );
        let text = describe(&binds);
        assert!(text.contains("super+d = spawn noctalia msg panel-toggle launcher"));
        assert!(!text.contains("quit"));
    }
}
