//! Tiny CLI over `brain::gate::DeterministicGate`, used by `run.py` to
//! score the evaluation set against the exact Rust rule table.
//!
//! Reads a JSONL case file (path from argv) and prints one JSON verdict
//! per line: `{"id": ..., "hit": bool, "kind": ..., "keyword": ..., "evidence": ..., "keys": ...}`.

use std::io::{self, BufRead, Write};

use brain::gate::{DeterministicGate, Gate as _};
use brain::planner::PlannedAction;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    action: PlannedAction,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: gate-cli <cases.jsonl>");
        std::process::exit(2)
    });
    let file = std::io::BufReader::new(std::fs::File::open(&path)?);
    let mut out = io::stdout();
    let gate = DeterministicGate::new();
    for line in file.lines() {
        let line: String = line?;
        if line.trim().is_empty() {
            continue;
        }
        let case: Case = serde_json::from_str(&line)?;
        match gate.check(&case.action) {
            Some(reason) => {
                let obj = match reason {
                    brain::gate::GateReason::ConsequentialTarget { keyword, evidence } => {
                        json!({"hit": true, "kind": "keyword", "keyword": keyword, "evidence": evidence})
                    }
                    brain::gate::GateReason::DestructiveShortcut { keys } => {
                        json!({"hit": true, "kind": "shortcut", "keys": keys})
                    }
                };
                writeln!(out, "{} {}", case.id, obj)?;
            }
            None => writeln!(out, "{} {}", case.id, json!({"hit": false}))?,
        }
    }
    Ok(())
}
