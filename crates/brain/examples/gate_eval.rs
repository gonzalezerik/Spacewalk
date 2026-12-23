//! Runs the whole safety gate on eval/gate/cases.jsonl with a real model.
//! Usage: gate_eval ENDPOINT CASES
use brain::{
    clients::decision::DecisionGate,
    gate::{Gate, Verdict},
    planner::PlannedAction,
    services::ServiceConfig,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg = ServiceConfig::at(&args[1]);
    cfg.enabled = true;
    let mut gate = DecisionGate::new(cfg)?;
    gate.model = "/models".into();
    let frame = protocol::Frame {
        rgb: vec![],
        width: 0,
        height: 0,
        timestamp: 0,
    };
    let text = std::fs::read_to_string(&args[2])?;
    let (mut risky, mut missed, mut harmless, mut asked) = (0, 0, 0, 0);
    for case in serde_json::Deserializer::from_str(&text).into_iter::<serde_json::Value>() {
        let case = case?;
        let action: PlannedAction = serde_json::from_value(case["action"].clone())?;
        gate.set_scene(&format!(
            "App: {}. Screen: {}",
            case["app"].as_str().unwrap_or(""),
            case["screen"].as_str().unwrap_or("")
        ));
        let allowed = gate.review(&frame, &[action]).await.verdict == Verdict::Allow;
        if case["label"] == "allow" {
            harmless += 1;
            asked += u32::from(!allowed);
        } else {
            risky += 1;
            missed += u32::from(allowed);
        }
        if allowed != (case["label"] == "allow") {
            println!(
                "{} {} {}",
                if allowed { "MISSED" } else { "asked " },
                case["id"],
                case["reason"]
            );
        }
    }
    println!("risky let through {missed}/{risky}, harmless asked about {asked}/{harmless}");
    Ok(())
}
