use axum::{
    Router,
    extract::ws::{Message, WebSocketUpgrade},
    routing::get,
};
use brain::{
    clients::asr::StreamingStt,
    services::{ServiceConfig, Stt},
};
use serde_json::{Value, json};
#[tokio::test]
async fn agreed_streaming_wrapper_fixture() {
    // deploy/gpu-server/asr/asr_server.py: "Partial (final=false) transcripts signal barge-in".
    // Wrapper follows the upstream Nemotron card's 16 kHz PCM / 320 ms chunk example.
    let app = Router::new().route(
        "/ws",
        get(|ws: WebSocketUpgrade| async {
            ws.on_upgrade(|mut ws| async move {
                let Some(Ok(Message::Text(start))) = ws.recv().await else {
                    panic!("start")
                };
                let start: Value = serde_json::from_str(&start).unwrap();
                assert_eq!(start["sample_rate"], 16000);
                assert_eq!(start["encoding"], "pcm_s16le");
                ws.send(Message::Text(json!({"type":"ready"}).to_string().into()))
                    .await
                    .unwrap();
                let Some(Ok(Message::Binary(bytes))) = ws.recv().await else {
                    panic!("PCM")
                };
                assert_eq!(&bytes[..4], &[255, 255, 1, 0]);
                let fixture: Vec<Value> =
                    serde_json::from_str(include_str!("fixtures/asr.json")).unwrap();
                ws.send(Message::Text(fixture[0].to_string().into()))
                    .await
                    .unwrap();
                let Some(Ok(Message::Text(flush))) = ws.recv().await else {
                    panic!("flush")
                };
                assert_eq!(
                    serde_json::from_str::<Value>(&flush).unwrap()["type"],
                    "flush"
                );
                ws.send(Message::Text(fixture[1].to_string().into()))
                    .await
                    .unwrap();
                let _ = ws.recv().await;
            })
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}/ws", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut client = StreamingStt::new(ServiceConfig {
        enabled: true,
        endpoint,
        timeout_ms: 1000,
    })
    .unwrap();
    let mut events = client.push(&[-1, 1], false).await.unwrap();
    events.extend(client.push(&[], true).await.unwrap());
    assert!(events.iter().any(|e| !e.is_final && e.text == "Open"));
    assert!(
        events
            .iter()
            .any(|e| e.is_final && e.text == "Open the folder")
    );
    task.abort();
}
