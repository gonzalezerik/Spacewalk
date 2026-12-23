//! Opt-in text-only planner probe; no capture or input execution.
use brain::PlannerConfig;
use brain::planner::{HttpPlanner, PlannedAction, Planner, build_request, parse_plan};
#[tokio::test]
#[ignore = "opt-in live test: OPEN_SPACEWALK_LIVE=1"]
async fn qwen_plans_a_visual_target_without_images() {
    if std::env::var("OPEN_SPACEWALK_LIVE") != Ok("1".into()) {
        return;
    }
    let cfg = PlannerConfig {
        base_url: std::env::var("OPEN_SPACEWALK_PLANNER_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:18013/v1".into()),
        max_tokens: 512,
        ..Default::default()
    };
    let mut planner = HttpPlanner::new(cfg.clone()).unwrap();
    let request = build_request(
        &cfg,
        "Click the OK button",
        "",
        "Test window: OK button at left, Delete account at right. Waiting label.",
        None,
    );
    let start = std::time::Instant::now();
    let raw = planner.complete(&request).await.unwrap();
    let plan = parse_plan(&raw).unwrap();
    assert!(
        plan.actions
            .iter()
            .any(|a| matches!(a, PlannedAction::Target { target, .. } if target.contains("OK")))
    );
    println!(
        "stage=planner latency_ms={} text_only=true",
        start.elapsed().as_millis()
    );
}
