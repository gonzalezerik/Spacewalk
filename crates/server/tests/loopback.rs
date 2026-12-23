//! The native worker is a media/data transport; this fixture acts as its offline parent.
//! It acknowledges two deterministic commands without touching desktop input or a display.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use spacewalk_server::{Config, router};
use std::{
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

struct Worker {
    child: Child,
    input: Arc<Mutex<ChildStdin>>,
    lines: Lines<BufReader<ChildStdout>>,
    frames: Option<tokio::task::JoinHandle<()>>,
    _temp: tempfile::TempDir,
}
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(t) = self.frames.take() {
            t.abort();
        }
        let _ = self.child.start_kill();
    }
}
async fn packet(input: &Arc<Mutex<ChildStdin>>, bytes: &[u8]) -> Result<()> {
    let mut w = input.lock().await;
    w.write_u32(bytes.len() as u32).await?;
    w.write_all(bytes).await?;
    w.flush().await?;
    Ok(())
}
impl Worker {
    async fn close(&mut self) -> Result<()> {
        if let Some(frames) = self.frames.take() {
            frames.abort();
        }
        self.input.lock().await.shutdown().await?;
        let status = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await??;
        ensure!(status.success(), "worker exit: {status}");
        Ok(())
    }
    async fn new() -> Result<Self> {
        Self::with_voice(None).await
    }
    async fn with_voice(speech: Option<&str>) -> Result<Self> {
        let path = std::env::var("FREEFALL_RTC")
            .context("run scripts/dev.sh test to build the native worker fixture")?;
        let temp = tempfile::tempdir()?;
        let wav = temp.path().join("silence.wav");
        let mut audio = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        for _ in 0..48000 {
            audio.write_sample(0i16)?;
        }
        audio.finalize()?;
        if let Some(text) = speech {
            let generated = temp.path().join("spoken.wav");
            ensure!(
                std::process::Command::new("espeak-ng")
                    .args(["-w", generated.to_str().unwrap(), text])
                    .status()?
                    .success(),
                "offline speech synthesis failed"
            );
            let mut reader = hound::WavReader::open(generated)?;
            let source_rate = reader.spec().sample_rate;
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: 48000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let samples: Vec<i16> = reader.samples().collect::<std::result::Result<_, _>>()?;
            let mut writer = hound::WavWriter::create(&wav, spec)?;
            for _ in 0..spec.sample_rate / 2 {
                writer.write_sample(0i16)?;
            }
            for i in 0..samples.len() * 48000 / source_rate as usize {
                let pos = i as f64 * source_rate as f64 / 48000.;
                let a = pos as usize;
                let b = (a + 1).min(samples.len() - 1);
                let fraction = pos - a as f64;
                writer.write_sample(
                    (samples[a] as f64 * (1. - fraction) + samples[b] as f64 * fraction) as i16,
                )?;
            }
            for _ in 0..spec.sample_rate {
                writer.write_sample(0i16)?;
            }
            writer.finalize()?;
        }
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let input = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        packet(
            &input,
            &serde_json::to_vec(
                &json!({"input":wav,"output":temp.path().join("received.wav"),"mic":false,"play":false,"system_audio":false}),
            )?,
        )
        .await?;
        Ok(Self {
            child,
            input,
            lines,
            frames: None,
            _temp: temp,
        })
    }
    async fn line(&mut self) -> Result<Value> {
        let l = tokio::time::timeout(Duration::from_secs(20), self.lines.next_line())
            .await??
            .context("worker exited")?;
        let v: Value = serde_json::from_str(&l)?;
        ensure!(v["kind"] != "fatal", "worker fatal: {v}");
        Ok(v)
    }
    async fn kind(&mut self, kind: &str) -> Result<Value> {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let v = self.line().await?;
                if v["kind"] == kind {
                    return Ok(v);
                }
            }
        })
        .await?
    }
    async fn event(&mut self) -> Result<Value> {
        let v = self.kind("dc_recv").await?;
        Ok(serde_json::from_str(
            v["raw"].as_str().context("raw event")?,
        )?)
    }
    async fn send(&self, event: Value) -> Result<()> {
        packet(
            &self.input,
            &serde_json::to_vec(&json!({"kind":"dc_send","event":event}))?,
        )
        .await
    }
    async fn answer(&mut self, sdp: Value) -> Result<()> {
        packet(&self.input, &serde_json::to_vec(&json!({"sdp":sdp}))?).await?;
        let mut jpeg = Vec::new();
        let rgb: Vec<u8> = (0..320 * 240)
            .flat_map(|p| [(p % 256) as u8, 80, 160])
            .collect();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(
            &rgb,
            320,
            240,
            image::ExtendedColorType::Rgb8,
        )?;
        let input = self.input.clone();
        self.frames = Some(tokio::spawn(async move {
            loop {
                if packet(&input, &jpeg).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(65)).await;
            }
        }));
        Ok(())
    }
}
async fn serve(config: Config) -> Result<(String, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        axum::serve(listener, router(config)).await.unwrap();
    });
    Ok((format!("http://{addr}"), task))
}
async fn connect(worker: &mut Worker, url: &str, mut offer: Value) -> Result<Instant> {
    let native = worker.kind("offer").await?;
    offer["transport"]["sdp"] = native["sdp"].clone();
    let start = Instant::now();
    let answer: Value = reqwest::Client::new()
        .post(format!("{url}/realtime/sd"))
        .bearer_auth("none")
        .json(&offer)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let sdp = answer["transport"]["sdp"].as_str().context("answer SDP")?;
    ensure!(sdp.contains("typ host"), "missing host candidates");
    worker.answer(json!(sdp)).await?;
    Ok(start)
}
fn offer() -> Value {
    serde_json::from_str(include_str!("../../protocol/tests/offer.json")).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_worker_full_loopback() -> Result<()> {
    let mut config = Config::default();
    let metrics = config.metrics.clone();
    let media = spacewalk_server::media::Media::default();
    let observed = media.clone();
    config.media = Arc::new(move || observed.clone());
    config.brain = Arc::new(|| Ok(Box::new(ClosingBrain::default())));
    let (url, server) = serve(config).await?;
    let mut worker = Worker::new().await?;
    let start = connect(&mut worker, &url, offer()).await?;
    let created = worker.event().await?;
    ensure!(
        created["type"] == "session.created",
        "first message: {created}"
    );
    ensure!(
        created["session"]["computer"]["reasoning_effort"] == "low",
        "missing echo"
    );
    let offer_us = start.elapsed().as_micros();
    worker.send(json!({"event_id":"typed_1","type":"input.text.append","text":"loopback reply","source":"typed","submission_id":"submission_1"})).await?;
    let accepted = worker.event().await?;
    ensure!(
        accepted["type"] == "input.accepted" && accepted["client_event_id"] == "typed_1",
        "bad ack: {accepted}"
    );
    let begin = worker.event().await?;
    ensure!(begin["updates"][0]["op"] == "begin", "missing begin");
    let ready = worker.event().await?;
    ensure!(
        ready["batch_seq"].as_u64() > begin["batch_seq"].as_u64(),
        "sequence did not increase"
    );
    let updates = ready["updates"].as_array().context("updates")?;
    ensure!(updates.len() == 3, "expected three commands");
    ensure!(
        updates[0]["command"]["type"] == "computer.ink"
            && updates[0]["command"]["tool"] == "text1"
            && updates[0]["command"]["text"] == "loopback reply",
        "bad ink"
    );
    ensure!(updates[1]["command"]["type"] == "computer.move", "bad move");
    ensure!(
        updates[2]["command"]["type"] == "computer.click"
            && updates[2]["command"]["x"] == json!(64)
            && updates[2]["command"]["y"] == json!(64)
            && updates[2]["command"]["button"] == "left",
        "bad click"
    );
    let sent = Instant::now();
    let results:Vec<Value>=updates.iter().enumerate().map(|(i,u)|{assert_eq!(u["op"],"ready");assert_eq!(u["command_id"],begin["updates"][i]["command_id"]);json!({"command_id":u["command_id"],"status":"succeeded","timestamp":start.elapsed().as_micros() as u64})}).collect();
    worker.send(json!({"event_id":"results_1","type":"computer.command.results","results":results,"held_modifiers":[]})).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if metrics.results.lock().unwrap().len() == 3
                && media.frames.borrow().is_some()
                && !media.audio.lock().unwrap().is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    ensure!(
        metrics
            .results
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.status == "succeeded"),
        "failed result"
    );
    let frame = media.frames.borrow().clone().unwrap();
    ensure!(
        frame.width == 320 && frame.height == 240 && frame.rgb.len() == 320 * 240 * 3,
        "decoded dimensions"
    );
    eprintln!(
        "LOOPBACK offer_to_session_created_us={offer_us} results_and_media_ready_us={} server_command_roundtrip_us={:?} frame_decode_us={:?} audio_samples={}",
        sent.elapsed().as_micros(),
        metrics.command_us.lock().unwrap(),
        media.decode_us.lock().unwrap(),
        media.audio.lock().unwrap().len()
    );
    let first_timestamp = frame.timestamp;
    let mut frames = media.frames.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            frames.changed().await.unwrap();
            if frames.borrow().as_ref().unwrap().timestamp > first_timestamp {
                break;
            }
        }
    })
    .await?;
    let hangup_begin = worker.event().await?;
    ensure!(hangup_begin["updates"][0]["op"] == "begin", "hangup begin");
    let hangup = worker.event().await?;
    ensure!(
        hangup["updates"][0]["command"]["type"] == "computer.hangup",
        "hangup command"
    );
    worker.send(json!({"event_id":"hangup_ack","type":"computer.command.results","results":[{"command_id":hangup["updates"][0]["command_id"],"status":"succeeded","timestamp":999999}],"held_modifiers":[]})).await?;
    worker.kind("dc_closed").await?;
    worker.close().await?;
    server.abort();
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_session_is_reported_after_handshake() -> Result<()> {
    let (url, server) = serve(Config::default()).await?;
    let mut worker = Worker::new().await?;
    let mut v = offer();
    v["session"]["computer"]["speed"] = json!("fast");
    connect(&mut worker, &url, v).await?;
    let error = worker.event().await?;
    ensure!(
        error["type"] == "error"
            && error["code"] == "invalid_session"
            && error["param"] == "session.computer.speed",
        "wrong validation: {error}"
    );
    drop(worker);
    server.abort();
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_client_replaces_one_that_never_disconnected() -> Result<()> {
    let (url, server) = serve(Config::default()).await?;
    let mut first = Worker::new().await?;
    connect(&mut first, &url, offer()).await?;
    ensure!(first.event().await?["type"] == "session.created");
    let mut second = Worker::new().await?;
    connect(&mut second, &url, offer()).await?;
    ensure!(second.event().await?["type"] == "session.created");
    drop(first);
    drop(second);
    server.abort();
    Ok(())
}
#[tokio::test]
async fn configurable_route_and_static_auth() -> Result<()> {
    let config = Config {
        path: "/custom".into(),
        token: Some("secret".into()),
        ..Default::default()
    };
    let (url, server) = serve(config).await?;
    let client = reqwest::Client::new();
    assert_eq!(
        client
            .post(format!("{url}/realtime/sd"))
            .json(&offer())
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(
        client
            .post(format!("{url}/custom"))
            .bearer_auth("none")
            .json(&offer())
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        client
            .post(format!("{url}/custom"))
            .bearer_auth("secret")
            .json(&offer())
            .send()
            .await?
            .status(),
        400
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn auth_none_accepts_missing_and_arbitrary_authorization_header() -> Result<()> {
    // Default config: token None is auth mode none.
    let (url, server) = serve(Config::default()).await?;
    let client = reqwest::Client::new();
    // No Authorization header: passes auth (400 from transport validation,
    // not 401).
    assert_eq!(
        client
            .post(format!("{url}/realtime/sd"))
            .json(&offer())
            .send()
            .await?
            .status(),
        400
    );
    // Arbitrary Authorization header is ignored in auth mode none.
    assert_eq!(
        client
            .post(format!("{url}/realtime/sd"))
            .header("Authorization", "Bearer not-a-real-token")
            .json(&offer())
            .send()
            .await?
            .status(),
        400
    );
    assert_eq!(
        client
            .post(format!("{url}/realtime/sd"))
            .header("Authorization", "Basic dXNlcjpwYXNz")
            .json(&offer())
            .send()
            .await?
            .status(),
        400
    );
    server.abort();
    Ok(())
}

#[derive(Default)]
struct ClosingBrain {
    script: brain::ScriptedBrain,
    hung_up: bool,
}
#[async_trait::async_trait]
impl brain::Brain for ClosingBrain {
    async fn start(&mut self, s: &protocol::SessionInfo) -> Result<()> {
        self.script.start(s).await
    }
    async fn on_input(
        &mut self,
        input: protocol::UserInput,
        io: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        self.script.on_input(input, io).await
    }
    async fn on_results(
        &mut self,
        r: &[protocol::CommandResult],
        io: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        self.script.on_results(r, io).await?;
        if self.script.results.len() >= 3 && !self.hung_up {
            self.hung_up = true;
            io.send_commands(vec![protocol::Command::Hangup]).await?;
        }
        Ok(())
    }
}
struct ConfirmBrain;
#[async_trait::async_trait]
impl brain::Brain for ConfirmBrain {
    async fn start(&mut self, _: &protocol::SessionInfo) -> Result<()> {
        Ok(())
    }
    async fn on_input(
        &mut self,
        _: protocol::UserInput,
        io: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        let first = io.next_frame(None).await?;
        let fresh = io.next_frame(Some(first.timestamp)).await?;
        ensure!(
            fresh.timestamp > first.timestamp,
            "next_frame returned stale data"
        );
        let approved = io.confirm("Continue?").await?;
        io.send_commands(vec![protocol::Command::Text {
            text: format!("approved={approved}"),
        }])
        .await?;
        Ok(())
    }
    async fn on_results(
        &mut self,
        _: &[protocol::CommandResult],
        _: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        Ok(())
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn confirmation_result_reaches_waiting_brain() -> Result<()> {
    let config = Config {
        brain: Arc::new(|| Ok(Box::new(ConfirmBrain))),
        ..Default::default()
    };
    let (url, server) = serve(config).await?;
    let mut worker = Worker::new().await?;
    connect(&mut worker, &url, offer()).await?;
    ensure!(
        worker.event().await?["type"] == "session.created",
        "created"
    );
    worker.send(json!({"event_id":"ask","type":"input.text.append","text":"ask","source":"typed","submission_id":"ask"})).await?;
    ensure!(worker.event().await?["type"] == "input.accepted", "ack");
    let begin = worker.event().await?;
    ensure!(begin["updates"][0]["op"] == "begin", "confirm begin");
    let confirm = worker.event().await?;
    ensure!(
        confirm["updates"][0]["command"]["type"] == "computer.confirm",
        "confirm command"
    );
    worker.send(json!({"event_id":"deny","type":"computer.command.results","results":[{"command_id":confirm["updates"][0]["command_id"],"status":"failed","code":"execution_failed","timestamp":1}],"held_modifiers":[]})).await?;
    worker.event().await?;
    let reply = worker.event().await?;
    ensure!(
        reply["updates"][0]["command"]["text"] == "approved=false",
        "denial not received: {reply}"
    );
    worker.close().await?;
    server.abort();
    Ok(())
}

#[derive(Clone)]
struct PlannerFixture {
    replies: Arc<Mutex<std::collections::VecDeque<Value>>>,
    requests: Arc<Mutex<Vec<Value>>>,
}
async fn planner_fixture(
    replies: &[&str],
) -> Result<(String, PlannerFixture, tokio::task::JoinHandle<()>)> {
    use axum::{
        Json, Router,
        extract::{State, ws::WebSocketUpgrade},
        routing::{get, post},
    };
    async fn ground(upgrade: WebSocketUpgrade) -> impl axum::response::IntoResponse {
        upgrade.on_upgrade(|ws| ground_socket(ws, None))
    }
    async fn complete(
        State(state): State<PlannerFixture>,
        Json(request): Json<Value>,
    ) -> Json<Value> {
        state.requests.lock().await.push(request);
        let reply = state
            .replies
            .lock()
            .await
            .pop_front()
            .unwrap_or_else(|| json!({"actions":[{"op":"finish"}]}));
        Json(json!({"choices":[{"message":{"role":"assistant","content":reply.to_string()}}]}))
    }
    let fixture = PlannerFixture {
        replies: Arc::new(Mutex::new(
            replies
                .iter()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect(),
        )),
        requests: Default::default(),
    };
    let app = Router::new()
        .route("/v1/chat/completions", post(complete))
        .route("/ground", get(ground))
        .with_state(fixture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Ok((url, fixture, task))
}
async fn ready(worker: &mut Worker) -> Result<Value> {
    loop {
        let event = worker.event().await?;
        ensure!(
            event["type"] == "computer.commands",
            "expected command batch: {event}"
        );
        ensure!(event["event_id"].is_string(), "missing event id");
        let updates = event["updates"].as_array().context("updates")?;
        if updates.iter().any(|u| u["op"] == "ready") {
            return Ok(event);
        }
    }
}
async fn ack(worker: &Worker, batch: &Value, denied: bool) -> Result<()> {
    let results:Vec<Value>=batch["updates"].as_array().context("updates")?.iter().filter(|u|u["op"]=="ready").map(|u|{
        if denied {json!({"command_id":u["command_id"],"status":"failed","code":"execution_failed","timestamp":1})}
        else {json!({"command_id":u["command_id"],"status":"succeeded","timestamp":1})}
    }).collect();
    worker.send(json!({"event_id":format!("result_{}",batch["batch_seq"]),"type":"computer.command.results","results":results,"held_modifiers":[]})).await
}
async fn typed(worker: &mut Worker, text: &str) -> Result<()> {
    ensure!(
        worker.event().await?["type"] == "session.created",
        "session.created"
    );
    worker.send(json!({"event_id":"model_input","type":"input.text.append","text":text,"source":"typed","submission_id":"model_input"})).await?;
    let accepted = worker.event().await?;
    ensure!(
        accepted["type"] == "input.accepted" && accepted["client_event_id"] == "model_input",
        "input acknowledgment"
    );
    Ok(())
}
fn model_settings(endpoint: String) -> spacewalk_server::config::Settings {
    let grounder = brain::services::ServiceConfig {
        enabled: true,
        endpoint: format!(
            "{}/ground",
            endpoint.trim_end_matches("/v1").replacen("http", "ws", 1)
        ),
        timeout_ms: 2000,
    };
    spacewalk_server::config::Settings {
        models: spacewalk_server::config::Models {
            grounder,
            ..Default::default()
        },
        brain: spacewalk_server::config::BrainKind::Model,
        planner_endpoint: endpoint,
        max_steps: 2,
        ..Default::default()
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn model_brain_click_reaches_native_worker_and_succeeds() -> Result<()> {
    let (endpoint, fixture, planner) = planner_fixture(&[
        include_str!("fixtures/click.json"),
        include_str!("fixtures/finish.json"),
    ])
    .await?;
    let config = model_settings(endpoint).service()?;
    let metrics = config.metrics.clone();
    let (url, server) = serve(config).await?;
    let mut worker = Worker::new().await?;
    connect(&mut worker, &url, offer()).await?;
    typed(&mut worker, "Open the folder").await?;
    let click = ready(&mut worker).await?;
    let cmd = &click["updates"][0]["command"];
    ensure!(
        cmd["type"] == "computer.click" && cmd["x"] == 160 && cmd["y"] == 120,
        "click payload: {cmd}"
    );
    ack(&worker, &click, false).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !metrics.results.lock().unwrap().is_empty()
                && fixture.requests.lock().await.len() == 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    ensure!(
        metrics.results.lock().unwrap()[0].status == "succeeded",
        "server did not receive success"
    );
    let requests = fixture.requests.lock().await;
    ensure!(requests[0]["model"] == "qwen4", "configured model ignored");
    ensure!(
        !requests[0].to_string().contains("image_url")
            && requests[0]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["content"].is_string()),
        "planner must only receive text"
    );
    ensure!(
        requests[1].to_string().contains("succeeded"),
        "next plan lacks execution result"
    );
    drop(requests);
    worker.close().await?;
    server.abort();
    planner.abort();
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn model_brain_denial_never_sends_followup_commands() -> Result<()> {
    let (endpoint, fixture, planner) =
        planner_fixture(&[include_str!("fixtures/delete.json")]).await?;
    let config = model_settings(endpoint).service()?;
    let (url, server) = serve(config).await?;
    let mut worker = Worker::new().await?;
    connect(&mut worker, &url, offer()).await?;
    typed(&mut worker, "Delete the file").await?;
    let safety = ready(&mut worker).await?;
    ensure!(
        safety["updates"][0]["command"]["type"] == "computer.safety.started",
        "safety start"
    );
    ack(&worker, &safety, false).await?;
    let confirm = ready(&mut worker).await?;
    ensure!(
        confirm["updates"][0]["command"]["type"] == "computer.confirm",
        "confirm"
    );
    ensure!(
        confirm["updates"][0]["command"]["prompt"]
            .as_str()
            .context("prompt")?
            .contains("delete"),
        "confirmation lacks reason"
    );
    ack(&worker, &confirm, true).await?;
    let finished = ready(&mut worker).await?;
    ensure!(
        finished["updates"][0]["command"]["type"] == "computer.safety.finished",
        "safety finish"
    );
    ack(&worker, &finished, false).await?;
    ensure!(
        fixture.requests.lock().await.len() == 1,
        "denied action was replanned"
    );
    ensure!(
        tokio::time::timeout(Duration::from_millis(250), worker.event())
            .await
            .is_err(),
        "unexpected command after denial"
    );
    worker.close().await?;
    server.abort();
    planner.abort();
    Ok(())
}

struct WireEventsBrain;
#[async_trait::async_trait]
impl brain::Brain for WireEventsBrain {
    async fn start(&mut self, _: &protocol::SessionInfo) -> Result<()> {
        Ok(())
    }
    async fn on_results(
        &mut self,
        _: &[protocol::CommandResult],
        _: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        Ok(())
    }
    async fn on_input(
        &mut self,
        _: protocol::UserInput,
        io: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        use protocol::ServerEvent;
        for event in [
            ServerEvent::SafetyStarted {
                event_id: String::new(),
            },
            ServerEvent::ConfirmCancel {
                event_id: String::new(),
                command_id: "pending_confirm".into(),
            },
            ServerEvent::SafetyFinished {
                event_id: String::new(),
            },
            ServerEvent::LabelUpdated {
                event_id: String::new(),
                label: "Review complete".into(),
            },
            ServerEvent::Ink {
                event_id: String::new(),
                tool: "text1".into(),
                points: vec!["32,32".into()],
                color: Some("cyan".into()),
                size: 32,
                text: Some("Review complete".into()),
            },
        ] {
            io.send_event(event).await?;
        }
        Ok(())
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_notifications_keep_types_and_unique_ids() -> Result<()> {
    let config = Config {
        brain: Arc::new(|| Ok(Box::new(WireEventsBrain))),
        ..Default::default()
    };
    let (url, server) = serve(config).await?;
    let mut worker = Worker::new().await?;
    connect(&mut worker, &url, offer()).await?;
    typed(&mut worker, "Review").await?;
    let mut ids = std::collections::HashSet::new();
    for kind in [
        "computer.safety.started",
        "computer.confirm.cancel",
        "computer.safety.finished",
        "computer.label.updated",
        "computer.ink",
    ] {
        let event = worker.event().await?;
        ensure!(event["type"] == kind, "notification type: {event}");
        let id = event["event_id"].as_str().context("event id")?;
        ensure!(
            !id.is_empty() && ids.insert(id.to_owned()),
            "duplicate/missing event id"
        );
        match kind {
            "computer.confirm.cancel" => {
                ensure!(event["command_id"] == "pending_confirm", "cancel target")
            }
            "computer.label.updated" => ensure!(event["label"] == "Review complete", "label"),
            "computer.ink" => ensure!(
                event["tool"] == "text1"
                    && event["points"][0] == "32,32"
                    && event["text"] == "Review complete",
                "ink fields"
            ),
            _ => {}
        }
    }
    worker.close().await?;
    server.abort();
    Ok(())
}

struct SpeechBrain {
    endpoint: String,
}
#[async_trait::async_trait]
impl brain::Brain for SpeechBrain {
    async fn start(&mut self, _: &protocol::SessionInfo) -> Result<()> {
        Ok(())
    }
    async fn on_results(
        &mut self,
        _: &[protocol::CommandResult],
        _: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        Ok(())
    }
    async fn on_input(
        &mut self,
        _: protocol::UserInput,
        io: &mut dyn brain::BrainIo,
    ) -> Result<()> {
        let mut tts = brain::clients::tts::QwenTts::new(brain::services::ServiceConfig {
            enabled: true,
            endpoint: self.endpoint.clone(),
            timeout_ms: 1000,
        })?;
        let pcm = brain::services::Tts::synthesize(&mut tts, "Hello").await?;
        io.play_audio(pcm).await?;
        io.send_commands(vec![protocol::Command::LabelUpdated {
            label: "spoken".into(),
        }])
        .await?;
        Ok(())
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tts_wav_reaches_worker_as_opus_audio() -> Result<()> {
    let mut wav = std::io::Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(
            &mut wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: 24000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )?;
        for i in 0..4800 {
            writer.write_sample(
                ((i as f64 * 440. * std::f64::consts::TAU / 24000.).sin() * 8000.) as i16,
            )?;
        }
        writer.finalize()?;
    }
    let bytes = wav.into_inner();
    let app = axum::Router::new().route(
        "/synthesize",
        axum::routing::post(move || {
            let bytes = bytes.clone();
            async move { ([("content-type", "audio/wav")], bytes) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let http = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let config = Config {
        brain: Arc::new(move || {
            Ok(Box::new(SpeechBrain {
                endpoint: endpoint.clone(),
            }))
        }),
        ..Default::default()
    };
    let (url, server) = serve(config).await?;
    let mut worker = Worker::new().await?;
    connect(&mut worker, &url, offer()).await?;
    typed(&mut worker, "Say hello").await?;
    let label = ready(&mut worker).await?;
    ensure!(
        label["updates"][0]["command"]["label"] == "spoken",
        "speech completion"
    );
    ack(&worker, &label, false).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    worker.close().await?;
    let mut recording = hound::WavReader::open(worker._temp.path().join("received.wav"))?;
    let samples: Vec<i16> = recording.samples().collect::<std::result::Result<_, _>>()?;
    ensure!(
        samples.len() >= 4800 && samples.iter().any(|s| s.unsigned_abs() > 1000),
        "no decoded speech audio"
    );
    server.abort();
    http.abort();
    Ok(())
}

#[derive(Clone)]
struct VoiceFixture {
    consequential: bool,
    goal: String,
    calls: Arc<std::sync::Mutex<Vec<&'static str>>>,
}
#[derive(serde::Deserialize)]
struct GroundPacket {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, with = "serde_bytes")]
    frame: Vec<u8>,
}
async fn ground_socket(
    mut ws: axum::extract::ws::WebSocket,
    calls: Option<Arc<std::sync::Mutex<Vec<&'static str>>>>,
) {
    use axum::extract::ws::Message;
    for (kind, reply) in [
        (
            "config",
            json!({"type":"server_config","protocol_version":106}),
        ),
        (
            "view",
            json!({"type":"view_set","capture":{"x":0,"y":0,"w":320,"h":240}}),
        ),
        ("warmup", json!({"type":"warmup_done"})),
        (
            "session_begin",
            json!({"type":"session_ready","session_id":"ground"}),
        ),
        ("instruction", Value::Null),
        (
            "obs",
            json!({"type":"actions","session_id":"ground","rows":[[0.5,0.5,0,0,0]],"first_frame_id":1,"read_frame_id":0,"step_status":"none"}),
        ),
        (
            "session_end",
            json!({"type":"session_ended","session_id":"ground"}),
        ),
    ] {
        let Some(Ok(Message::Binary(bytes))) = ws.recv().await else {
            return;
        };
        let packet: GroundPacket = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(packet.kind, kind);
        if kind == "obs" {
            assert!(packet.frame.starts_with(&[255, 216]));
            if let Some(calls) = &calls {
                calls.lock().unwrap().push("ground");
            }
        }
        if !reply.is_null()
            && ws
                .send(Message::Binary(
                    rmp_serde::to_vec_named(&reply).unwrap().into(),
                ))
                .await
                .is_err()
        {
            return;
        }
    }
}
async fn voice_fixtures(
    consequential: bool,
) -> Result<(String, VoiceFixture, tokio::task::JoinHandle<()>)> {
    use axum::{
        Json, Router,
        extract::{
            State,
            ws::{Message, WebSocketUpgrade},
        },
        routing::{get, post},
    };
    async fn planner(State(s): State<VoiceFixture>, Json(request): Json<Value>) -> Json<Value> {
        if request.to_string().contains("old slow goal") {
            s.calls.lock().unwrap().push("old_planner");
            tokio::time::sleep(Duration::from_secs(5)).await;
            return Json(
                json!({"choices":[{"message":{"content":json!({"actions":[{"op":"target","target":"old target"}]}).to_string()}}]}),
            );
        }
        ensure_goal(&request, &s.goal);
        let mut calls = s.calls.lock().unwrap();
        let next = if calls.contains(&"planner") {
            json!({"op":"finish"})
        } else {
            json!({"op":"target","target":if s.consequential{"Send"}else{"Open folder"}})
        };
        calls.push("planner");
        Json(json!({"choices":[{"message":{"content":json!({"actions":[next]}).to_string()}}]}))
    }
    fn ensure_goal(request: &Value, goal: &str) {
        assert!(
            request.to_string().contains(goal),
            "voice transcript missing from planner prompt"
        );
    }
    async fn decision(State(s): State<VoiceFixture>, Json(v): Json<Value>) -> Json<Value> {
        s.calls.lock().unwrap().push("gate");
        assert!(
            v["input"]
                .as_str()
                .unwrap()
                .contains("Planned action: click")
        );
        assert_eq!(v["questions"][0]["choices"][1]["value"], "confirm");
        Json(
            json!({"answers":[{"type":"choice","name":null,"choice":if s.consequential{"confirm"}else{"allow"},"probabilities":[{"value":"allow","probability":if s.consequential{0.01}else{0.99}},{"value":"confirm","probability":if s.consequential{0.98}else{0.005}},{"value":"block","probability":0.01}],"confidence":0.9}]}),
        )
    }
    async fn asr(
        State(s): State<VoiceFixture>,
        upgrade: WebSocketUpgrade,
    ) -> impl axum::response::IntoResponse {
        upgrade.on_upgrade(move|mut ws|async move {
            let Some(Ok(Message::Text(_)))=ws.recv().await else{return};if ws.send(Message::Text(json!({"type":"ready"}).to_string().into())).await.is_err(){return;}
            let mut saw_speech=false;
            while let Some(Ok(message))=ws.recv().await {match message {
                Message::Binary(bytes)=>{if bytes.chunks_exact(2).any(|b|i16::from_le_bytes([b[0],b[1]]).unsigned_abs()>500) && !saw_speech {saw_speech=true;s.calls.lock().unwrap().push("stt_pcm");let _=ws.send(Message::Text(json!({"type":"transcript","text":"New speech","final":false,"utterance_id":"u1"}).to_string().into())).await;}},
                Message::Text(text) if serde_json::from_str::<Value>(&text).unwrap()["type"]=="flush"=>{assert!(saw_speech,"silent fixture is not a spoken command");s.calls.lock().unwrap().push("stt_final");let _=ws.send(Message::Text(json!({"type":"transcript","text":s.goal,"final":true,"utterance_id":"u1"}).to_string().into())).await;},_=>{},
            }}
        })
    }
    async fn ground(
        State(s): State<VoiceFixture>,
        upgrade: WebSocketUpgrade,
    ) -> impl axum::response::IntoResponse {
        upgrade.on_upgrade(move |ws| ground_socket(ws, Some(s.calls)))
    }
    let fixture = VoiceFixture {
        consequential,
        goal: if consequential {
            "Send the message".into()
        } else {
            "Open the folder".into()
        },
        calls: Default::default(),
    };
    let app = Router::new()
        .route("/stt", get(asr))
        .route("/ground", get(ground))
        .route("/v1/chat/completions", post(planner))
        .route("/v1/decisions", post(decision))
        .with_state(fixture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Ok((endpoint, fixture, task))
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spoken_command_is_grounded_reviewed_and_confirmed_when_required() -> Result<()> {
    for consequential in [false, true] {
        let (endpoint, fixture, http) = voice_fixtures(consequential).await?;
        let mut settings = model_settings(format!("{endpoint}/v1"));
        settings.models.stt = brain::services::ServiceConfig {
            enabled: true,
            endpoint: format!("{}/stt", endpoint.replacen("http://", "ws://", 1)),
            timeout_ms: 1000,
        };
        settings.models.grounder = brain::services::ServiceConfig {
            enabled: true,
            endpoint: format!("{}/ground", endpoint.replacen("http://", "ws://", 1)),
            timeout_ms: 1000,
        };
        settings.models.decision = brain::services::ServiceConfig {
            enabled: true,
            endpoint: endpoint.clone(),
            timeout_ms: 1000,
        };
        let config = settings.service()?;
        let metrics = config.metrics.clone();
        let (url, server) = serve(config).await?;
        let mut worker = Worker::with_voice(Some(&fixture.goal)).await?;
        connect(&mut worker, &url, offer()).await?;
        ensure!(
            worker.event().await?["type"] == "session.created",
            "created"
        );
        if !consequential {
            worker.send(json!({"event_id":"old_goal","type":"input.text.append","text":"old slow goal","source":"typed","submission_id":"old"})).await?;
            ensure!(
                worker.event().await?["type"] == "input.accepted",
                "old input ack"
            );
            tokio::time::timeout(Duration::from_secs(1), async {
                loop {
                    if fixture.calls.lock().unwrap().contains(&"old_planner") {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await?;
        }
        if consequential {
            let start = ready(&mut worker).await?;
            ensure!(
                start["updates"][0]["command"]["type"] == "computer.safety.started",
                "safety start"
            );
            ack(&worker, &start, false).await?;
            let confirm = ready(&mut worker).await?;
            ensure!(
                confirm["updates"][0]["command"]["type"] == "computer.confirm",
                "learned gate did not request confirmation"
            );
            ack(&worker, &confirm, true).await?;
            let finished = ready(&mut worker).await?;
            ensure!(
                finished["updates"][0]["command"]["type"] == "computer.safety.finished",
                "safety finish"
            );
            ack(&worker, &finished, false).await?;
        } else {
            let click = ready(&mut worker).await?;
            let command = &click["updates"][0]["command"];
            ensure!(
                command["type"] == "computer.click" && command["x"] == 160 && command["y"] == 120,
                "grounded click: {command}"
            );
            ack(&worker, &click, false).await?;
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if metrics
                        .results
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|r| r.status == "succeeded")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
        }
        let calls = fixture.calls.lock().unwrap().clone();
        for stage in ["stt_pcm", "stt_final", "planner", "ground", "gate"] {
            ensure!(calls.contains(&stage), "missing stage {stage}: {calls:?}");
        }
        let ground = calls.iter().position(|v| *v == "ground").unwrap();
        let gate = calls.iter().position(|v| *v == "gate").unwrap();
        ensure!(ground < gate, "review preceded grounding");
        worker.close().await?;
        server.abort();
        http.abort();
    }
    Ok(())
}
