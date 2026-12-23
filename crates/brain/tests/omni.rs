use axum::{Json, Router, extract::State, routing::post};
use brain::{
    clients::omni::{Omni, OmniConfig},
    services::{Perception, PerceptionInput, ServiceConfig},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[derive(Clone, Default)]
struct Fixture {
    inits: Arc<AtomicUsize>,
    chunks: Arc<AtomicUsize>,
    decoding: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}
#[tokio::test]
async fn non_duplex_describe_skips_busy_frames_and_returns_plain_scene_without_audio() {
    let state = Fixture::default();
    let app=Router::new()
        .route("/v1/stream/omni_init",post(|State(s):State<Fixture>,Json(v):Json<Value>|async move {
            s.inits.fetch_add(1,Ordering::SeqCst);
            assert_eq!(v["duplex_mode"],false); assert_eq!(v["use_tts"],false);
            assert!(v["assistant_prompt"].as_str().unwrap().ends_with("user\n"));
            Json(json!({"success":true}))
        }))
        .route("/v1/stream/prefill",post(|State(s):State<Fixture>,Json(v):Json<Value>|async move {
            assert_eq!(v["audio_path_prefix"],"");
            if v["cnt"]!=0 {
                let count=s.chunks.fetch_add(1,Ordering::SeqCst)+1;
                assert_eq!(v["cnt"],count);
                let text=v["text"].as_str().unwrap();
                for word in ["plain-text","visible text","left/center/right","top/middle/bottom"] { assert!(text.contains(word)); }
                let image=png::Decoder::new(std::io::BufReader::new(std::fs::File::open(v["img_path_prefix"].as_str().unwrap()).unwrap()));
                assert_eq!(image.read_info().unwrap().info().width,960);
            }
            Json(json!({"success":true}))
        }))
        .route("/v1/stream/decode",post(|State(s):State<Fixture>|async move {
            s.decoding.notify_one();
            if s.chunks.load(Ordering::SeqCst)==1 { s.release.notified().await; }
            ([("content-type","text/event-stream")],"data: {\"content\":\"Test window center; OK button left middle; Delete account right middle; Waiting label top center.\"}\n\ndata: [DONE]\n\n")
        })).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let root = std::env::temp_dir().join(format!("omni-describe-{}", std::process::id()));
    let permit = Arc::new(tokio::sync::Semaphore::new(1));
    let mut client = Omni::new(
        OmniConfig {
            service: ServiceConfig {
                enabled: true,
                endpoint,
                timeout_ms: 3000,
            },
            local_media_dir: Some(root.clone()),
            remote_media_dir: Some(root.to_str().unwrap().into()),
            ..Default::default()
        },
        Some(permit.clone()),
    )
    .unwrap();
    let (input, receiver) = tokio::sync::watch::channel(None);
    let (output, mut observations) = tokio::sync::mpsc::channel(2);
    let stream = tokio::spawn(async move { client.stream(receiver, output).await });
    let chunk = |timestamp| {
        Some(Arc::new(PerceptionInput {
            frame: Arc::new(protocol::Frame {
                rgb: vec![0; 1024 * 8 * 3],
                width: 1024,
                height: 8,
                timestamp,
            }),
            pcm: vec![123; 16000],
        }))
    };
    input.send_replace(chunk(1));
    tokio::time::timeout(std::time::Duration::from_secs(2), state.decoding.notified())
        .await
        .unwrap();
    for timestamp in 2..=100 {
        input.send_replace(chunk(timestamp));
    }
    assert_eq!(
        state.chunks.load(Ordering::SeqCst),
        1,
        "describe calls overlap"
    );
    assert!(!stream.is_finished());
    state.release.notify_one();
    for timestamp in [1, 100] {
        let scene = tokio::time::timeout(std::time::Duration::from_secs(3), observations.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scene.frame_timestamp, timestamp);
        assert!(scene.understanding.scene.contains("OK button left middle"));
        assert!(scene.understanding.speech.is_none());
        assert!(scene.understanding.intent.is_empty());
        assert!(scene.received.elapsed() < std::time::Duration::from_secs(1));
    }
    assert_eq!(state.inits.load(Ordering::SeqCst), 1);
    assert_eq!(state.chunks.load(Ordering::SeqCst), 2);
    stream.abort();
    let _ = stream.await;
    assert_eq!(permit.available_permits(), 1);
    server.abort();
    let _ = server.await;
    std::fs::remove_dir_all(root).unwrap();
}
