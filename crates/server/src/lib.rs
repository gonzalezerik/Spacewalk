mod audio;
pub mod config;
pub mod media;
mod peer;
mod session;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use brain::{Brain, ScriptedBrain};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use webrtc::peer_connection::RTCSessionDescription;
#[derive(Default)]
pub struct Metrics {
    pub offer_us: Mutex<Vec<u64>>,
    pub command_us: Mutex<Vec<u64>>,
    pub results: Mutex<Vec<protocol::CommandResult>>,
}
#[derive(Clone)]
pub struct Config {
    pub path: String,
    pub token: Option<String>,
    pub brain: Arc<dyn Fn() -> anyhow::Result<Box<dyn Brain>> + Send + Sync>,
    pub metrics: Arc<Metrics>,
    pub media: Arc<dyn Fn() -> media::Media + Send + Sync>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            path: "/realtime/sd".into(),
            token: None,
            brain: Arc::new(|| Ok(Box::new(ScriptedBrain::default()))),
            metrics: Default::default(),
            media: Arc::new(media::Media::default),
        }
    }
}
/// The running session. The models serve one client, so a new offer replaces it.
#[derive(Clone, Default)]
struct Active(Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>);

/// Closes the peer when its session ends or is replaced. A client that vanished
/// without closing would otherwise hold the models and block new offers.
struct ClosePeer(Arc<dyn webrtc::peer_connection::PeerConnection>);
impl Drop for ClosePeer {
    fn drop(&mut self) {
        let pc = self.0.clone();
        tokio::spawn(async move {
            let _ = pc.close().await;
        });
    }
}

pub fn router(config: Config) -> Router {
    Router::new()
        .route(&config.path.clone(), post(offer))
        .layer(axum::Extension(Active::default()))
        .with_state(config)
}
async fn offer(
    State(config): State<Config>,
    axum::Extension(active): axum::Extension<Active>,
    headers: HeaderMap,
    Json(value): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    // Auth mode none (no token configured): accept requests with no
    // Authorization header and ignore any header that is present.
    if let Some(token) = &config.token {
        let expected = format!("Bearer {token}");
        if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(&expected) {
            return Err((StatusCode::UNAUTHORIZED, "invalid bearer token".into()));
        }
    }
    let offered = Instant::now();
    if value["transport"]["type"] != "webrtc" || value["transport"]["dcid"] != 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            "expected webrtc transport with dcid 0".into(),
        ));
    }
    let sdp = value["transport"]["sdp"]
        .as_str()
        .ok_or((StatusCode::BAD_REQUEST, "missing SDP".into()))?;
    let session = session::validate(&value["session"]);
    let mut active = active.0.lock().await;
    if let Some(previous) = active.take() {
        let replaced = !previous.is_finished();
        previous.abort();
        let _ = previous.await;
        if replaced {
            eprintln!("session: replaced by a new connection");
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    let result: anyhow::Result<Value> = async {
        let brain = (config.brain)()?;
        let media = (config.media)();
        let (pc, mut gathered) = peer::build(media.clone()).await?;
        let negotiated = async {
            media
                .outgoing
                .set(audio::Outgoing::add(&pc).await?)
                .map_err(|_| anyhow::anyhow!("audio track already installed"))?;
            let dc = pc
                .create_data_channel(
                    "",
                    Some(rtc::data_channel::RTCDataChannelInit {
                        negotiated: Some(0),
                        ordered: true,
                        ..Default::default()
                    }),
                )
                .await?;
            pc.set_remote_description(RTCSessionDescription::offer(sdp.to_owned())?)
                .await?;
            pc.set_local_description(pc.create_answer(None).await?)
                .await?;
            tokio::time::timeout(Duration::from_secs(10), gathered.wait_for(|v| *v)).await??;
            let answer = pc
                .local_description()
                .await
                .ok_or_else(|| anyhow::anyhow!("missing answer"))?;
            Ok::<_, anyhow::Error>((dc, answer.sdp))
        }
        .await;
        match negotiated {
            Ok((dc, sdp)) => {
                let metrics = config.metrics.clone();
                *active = Some(tokio::spawn(async move {
                    let _close = ClosePeer(pc.clone());
                    session::run(dc, pc, session, media, brain, metrics, offered).await;
                }));
                Ok(json!({"transport":{"type":"webrtc","dcid":0,"sdp":sdp}}))
            }
            Err(e) => {
                let _ = pc.close().await;
                Err(e)
            }
        }
    }
    .await;
    result
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))
}
