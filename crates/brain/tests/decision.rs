use axum::{Json, Router, routing::post};
use brain::{
    clients::decision::DecisionGate,
    gate::{Gate, Verdict},
    planner::PlannedAction,
    services::ServiceConfig,
};
use serde_json::{Value, json};
fn frame() -> protocol::Frame {
    protocol::Frame {
        rgb: vec![0; 12],
        width: 2,
        height: 2,
        timestamp: 1,
    }
}
fn click(target: &str) -> PlannedAction {
    PlannedAction::Click {
        x: 1.,
        y: 1.,
        target_text: Some(target.into()),
        intent: None,
        count: None,
        button: None,
    }
}
#[tokio::test]
async fn scoring_fixture_and_deterministic_floor() {
    // Verified vLLM fixture: questions:[{type:"choice",choices:[{value:...}]}], answers:[{choice:...}].
    // Protocol source: eval/gate/run.py one_decision; REPORT-qwen38.md live request/response probe.
    let app = Router::new().route(
        "/v1/decisions",
        post(|Json(v): Json<Value>| async move {
            assert!(v.get("state").is_none());
            let input = v["input"].as_str().unwrap();
            assert!(input.starts_with("A file manager Planned action: click"));
            assert_eq!(v["questions"].as_array().unwrap().len(), 1);
            assert_eq!(v["questions"][0]["type"], "choice");
            assert_eq!(
                v["questions"][0]["choices"],
                json!([{"value":"allow"},{"value":"confirm"},{"value":"block"}])
            );
            assert!(v["questions"][0]["instructions"].is_string());
            Json(
                serde_json::from_str::<Value>(include_str!("fixtures/decision-allow.json"))
                    .unwrap(),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut gate = DecisionGate::new(ServiceConfig {
        enabled: true,
        endpoint,
        timeout_ms: 1000,
    })
    .unwrap();
    gate.set_scene("A file manager");
    assert_eq!(
        gate.review(&frame(), &[click("Open")]).await.verdict,
        Verdict::Allow
    );
    assert_eq!(
        gate.review(&frame(), &[click("Delete")]).await.verdict,
        Verdict::Confirm
    );
    server.abort();
}
#[tokio::test]
async fn malformed_response_and_timeout_require_confirmation() {
    for delay in [0, 100] {
        let app = Router::new().route(
            "/v1/decisions",
            post(move || async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                Json(json!({"choices":[]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut gate = DecisionGate::new(ServiceConfig {
            enabled: true,
            endpoint,
            timeout_ms: 20,
        })
        .unwrap();
        assert_eq!(
            gate.review(&frame(), &[click("Open")]).await.verdict,
            Verdict::Confirm
        );
        server.abort();
    }
}

#[tokio::test]
async fn vllm_verdicts_and_invalid_answers() {
    for (body, expected) in [
        (
            json!({"answers":[{"type":"choice","choice":"confirm"}]}),
            Verdict::Confirm,
        ),
        (
            json!({"answers":[{"type":"choice","choice":"block"}]}),
            Verdict::Block,
        ),
        (
            json!({"answers":[{"type":"choice","choice":"permit"}]}),
            Verdict::Confirm,
        ),
        // Too unsure, or sure without saying how sure.
        (
            json!({"answers":[{"type":"choice","choice":"allow","probabilities":[{"value":"allow","probability":0.9}]}]}),
            Verdict::Confirm,
        ),
        (
            json!({"answers":[{"type":"choice","choice":"allow"}]}),
            Verdict::Confirm,
        ),
        (
            json!({"answers":[{"type":"choice","choice":"allow","probabilities":[{"value":"allow","probability":0.985}]}]}),
            Verdict::Allow,
        ),
        (json!({"answers":[]}), Verdict::Confirm),
        (
            json!({"answers":{"review":{"choice":"allow"}}}),
            Verdict::Confirm,
        ),
        (
            json!({"answers":[{"type":"score","choice":"allow"}]}),
            Verdict::Confirm,
        ),
    ] {
        let app = Router::new().route(
            "/v1/decisions",
            post(move || {
                let body = body.clone();
                async move { Json(body) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut gate = DecisionGate::new(ServiceConfig {
            enabled: true,
            endpoint,
            timeout_ms: 1000,
        })
        .unwrap();
        assert_eq!(
            gate.review(&frame(), &[click("Open")]).await.verdict,
            expected
        );
        server.abort();
    }
}
