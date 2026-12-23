//! One multimodal model that follows the screen as live video, plans the next
//! step, and aims clicks, through an SGLang streaming session.
//!
//! Frames are appended as they arrive. Each turn evicts earlier frames from
//! attention and restarts positions after the fixed system prompt, so a session
//! costs the same after an hour as after a second.
use crate::{
    planner::{ChatRequest, Planner, live_system_prompt, plan_schema},
    services::{Grounder, Point, ServiceConfig, Watcher},
};
use anyhow::{Context, Result, ensure};
use base64::Engine;
use fast_image_resize as fir;
use protocol::Frame;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, OnceCell, watch};

/// The vision encoder turns each 32x32 block of pixels into one token.
const CELL: u32 = 32;
/// Pixels per video frame, whatever the shape of the screen.
const VIDEO_AREA: f64 = 832. * 1038.;
const FRAME_INTERVAL: Duration = Duration::from_millis(200);
/// Native-resolution area examined to correct a click, enlarged so that small
/// text spans several vision cells (72 of 105 clicks on target without, 105 with).
const CROP: (u32, u32) = (704, 384);
const CROP_ZOOM: u32 = 2;
/// Aim degrades in long sessions (84% of clicks on target in the first 15
/// minutes, 53% in the next 15), so each one is replaced well before that.
const SESSION_AGE: Duration = Duration::from_secs(5 * 60);
const ASSISTANT: &str = "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";

/// Screen text and titles must not be able to form control tokens.
fn plain(text: &str) -> String {
    text.replace("<|", "< |")
}

fn video_size(width: u32, height: u32) -> (u32, u32) {
    let scale = (VIDEO_AREA / (width as f64 * height as f64)).sqrt().min(1.);
    let cells = |v: u32| ((v as f64 * scale / CELL as f64).round() as u32).max(1) * CELL;
    (cells(width), cells(height))
}

fn jpeg(rgb: &[u8], width: u32, height: u32) -> Result<String> {
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 92).encode(
        rgb,
        width.try_into()?,
        height.try_into()?,
        jpeg_encoder::ColorType::Rgb,
    )?;
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

fn resize(rgb: &[u8], from: (u32, u32), to: (u32, u32)) -> Result<Vec<u8>> {
    let source = fir::images::ImageRef::new(from.0, from.1, rgb, fir::PixelType::U8x3)?;
    let mut scaled = fir::images::Image::new(to.0, to.1, fir::PixelType::U8x3);
    fir::Resizer::new().resize(&source, &mut scaled, None)?;
    Ok(scaled.into_vec())
}

struct Picture {
    data: String,
    columns: u32,
    rows: u32,
}
fn picture(frame: &Frame) -> Result<Picture> {
    let (width, height) = video_size(frame.width, frame.height);
    let scaled = resize(&frame.rgb, (frame.width, frame.height), (width, height))?;
    Ok(Picture {
        data: jpeg(&scaled, width, height)?,
        columns: width / CELL,
        rows: height / CELL,
    })
}

/// Tokens with explicit three-axis positions. The server expands the single
/// image placeholder, but expects a position for every expanded token.
struct Turn {
    ids: Vec<u32>,
    axes: [Vec<u32>; 3],
    position: u32,
    images: Vec<String>,
}
impl Turn {
    fn at(position: u32) -> Self {
        Self {
            ids: Vec::new(),
            axes: Default::default(),
            position,
            images: Vec::new(),
        }
    }
    fn tokens(mut self, ids: &[u32]) -> Self {
        for id in ids {
            self.ids.push(*id);
            for axis in &mut self.axes {
                axis.push(self.position);
            }
            self.position += 1;
        }
        self
    }
    fn image(mut self, picture: Picture, marks: &[u32; 3]) -> Self {
        self = self.tokens(&marks[..1]);
        self.ids.push(marks[1]);
        for row in 0..picture.rows {
            for column in 0..picture.columns {
                self.axes[0].push(self.position);
                self.axes[1].push(self.position + row);
                self.axes[2].push(self.position + column);
            }
        }
        self.position += picture.columns.max(picture.rows);
        self.images.push(picture.data);
        self.tokens(&marks[2..])
    }
}

struct Fixed {
    system: Vec<u32>,
    user: Vec<u32>,
    frame_end: Vec<u32>,
    reply: Vec<u32>,
    /// Vision start, image placeholder, vision end.
    marks: [u32; 3],
    end: u32,
}

struct Session {
    id: Value,
    /// Tokens of the system prompt, which always stay in attention.
    keep: u64,
    position: u32,
    opened: Instant,
    client: reqwest::Client,
    close: String,
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let request = self
                .client
                .post(&self.close)
                .json(&json!({"session_id": self.id}));
            runtime.spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}

/// Seconds without a frame until the model may drop a session.
const SESSION_UNUSED: f64 = 60.;

/// Shared by the watcher, planner, and grounder of one connection.
pub struct Live {
    cfg: ServiceConfig,
    client: reqwest::Client,
    fixed: OnceCell<Fixed>,
    session: Mutex<Option<Session>>,
}
impl Live {
    pub fn new(cfg: ServiceConfig) -> Result<Arc<Self>> {
        cfg.validate()?;
        let client = reqwest::Client::builder().timeout(cfg.timeout()).build()?;
        Ok(Arc::new(Self {
            cfg,
            client,
            fixed: OnceCell::new(),
            session: Mutex::new(None),
        }))
    }
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.cfg.endpoint.trim_end_matches('/'))
    }
    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self.client.post(self.url(path)).json(body).send().await?;
        let status = response.status();
        let text = response.text().await?;
        ensure!(
            status.is_success(),
            "live model {path} {status}: {}",
            text.chars().take(300).collect::<String>()
        );
        Ok(serde_json::from_str(&text)?)
    }
    async fn tokenize(&self, text: &str) -> Result<Vec<u32>> {
        let reply = self
            .post(
                "/tokenize",
                &json!({"model":"/model","prompt":text,"add_special_tokens":false}),
            )
            .await?;
        Ok(serde_json::from_value(reply["tokens"].clone())?)
    }
    async fn fixed(&self) -> Result<&Fixed> {
        self.fixed
            .get_or_try_init(|| async {
                let marks = self
                    .tokenize("<|vision_start|><|image_pad|><|vision_end|>")
                    .await?;
                let end = self.tokenize("<|im_end|>").await?;
                ensure!(end.len() == 1, "unexpected end token");
                Ok(Fixed {
                    system: self
                        .tokenize(&format!(
                            "<|im_start|>system\n{}<|im_end|>\n",
                            live_system_prompt()
                        ))
                        .await?,
                    user: self.tokenize("<|im_start|>user\n").await?,
                    frame_end: self.tokenize("Frame.<|im_end|>\n").await?,
                    reply: self.tokenize(&format!("Frame.{ASSISTANT}")).await?,
                    marks: marks
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("unexpected vision tokens"))?,
                    end: end[0],
                })
            })
            .await
    }
    async fn generate(
        &self,
        session: &Session,
        turn: Turn,
        sampling: Value,
        evict: bool,
    ) -> Result<Value> {
        let mut parameters = json!({"id": session.id, "mrope_positions": turn.axes});
        if evict {
            parameters["evict_attention_to"] = session.keep.into();
        }
        let mut body = json!({"input_ids": turn.ids, "session_params": parameters, "sampling_params": sampling});
        if !turn.images.is_empty() {
            body["image_data"] = json!(turn.images);
        }
        let reply = self.post("/generate", &body).await?;
        ensure!(
            reply["meta_info"]["finish_reason"]["type"] != "abort",
            "live session aborted: {}",
            reply["meta_info"]["finish_reason"]
        );
        Ok(reply)
    }
    async fn open(&self, fixed: &Fixed) -> Result<Session> {
        let id = self
            .post(
                "/open_session",
                // A session left behind by a crash would hold one of the few
                // places for good, and the model stops answering when all are held.
                &json!({"capacity_of_str_len":1000000,"streaming":true,"attention_eviction":true,"timeout":SESSION_UNUSED}),
            )
            .await?;
        ensure!(id.is_string(), "live model returned no session");
        let mut session = Session {
            id,
            keep: 0,
            position: 0,
            opened: Instant::now(),
            client: self.client.clone(),
            close: self.url("/close_session"),
        };
        let turn = Turn::at(0).tokens(&fixed.system);
        let position = turn.position;
        let reply = self
            .generate(&session, turn, json!({"max_new_tokens":0}), false)
            .await?;
        session.keep = reply["meta_info"]["prompt_tokens"]
            .as_u64()
            .context("live model reported no prompt length")?;
        session.position = position;
        Ok(session)
    }
    /// Removes the session while a request is in flight: a failed or cancelled
    /// request leaves it in an unknown state, so it is dropped and reopened.
    async fn take(&self, slot: &mut Option<Session>, fixed: &Fixed) -> Result<Session> {
        match slot.take() {
            Some(session) if session.opened.elapsed() < SESSION_AGE => Ok(session),
            _ => self.open(fixed).await,
        }
    }
    /// Appends the newest frame. Waits its turn first, so it is never stale.
    async fn append(&self, frames: &mut watch::Receiver<Option<Arc<Frame>>>) -> Result<()> {
        let fixed = self.fixed().await?;
        let mut slot = self.session.lock().await;
        let Some(frame) = frames.borrow_and_update().clone() else {
            return Ok(());
        };
        let picture = tokio::task::spawn_blocking(move || picture(&frame)).await??;
        let session = self.take(&mut slot, fixed).await?;
        let turn = Turn::at(session.position)
            .tokens(&fixed.user)
            .image(picture, &fixed.marks)
            .tokens(&fixed.frame_end);
        self.generate(&session, turn, json!({"max_new_tokens":0}), true)
            .await?;
        *slot = Some(session);
        Ok(())
    }
    async fn plan(&self, request: &str, frame: Arc<Frame>, limit: u32) -> Result<String> {
        let fixed = self.fixed().await?;
        let question = self
            .tokenize(&format!("<|im_start|>user\n{}\n", plain(request)))
            .await?;
        let mut slot = self.session.lock().await;
        let picture = tokio::task::spawn_blocking(move || picture(&frame)).await??;
        let session = self.take(&mut slot, fixed).await?;
        let turn = Turn::at(session.position)
            .tokens(&question)
            .image(picture, &fixed.marks)
            .tokens(&fixed.reply);
        let sampling = json!({"max_new_tokens":limit,"temperature":0,"stop_token_ids":[fixed.end],"json_schema":plan_schema()});
        let reply = self.generate(&session, turn, sampling, true).await?;
        *slot = Some(session);
        reply["text"]
            .as_str()
            .map(str::to_owned)
            .context("live model returned no text")
    }
    /// Where `target` is inside a region of the frame, in frame pixels.
    async fn locate(&self, target: &str, frame: &Frame, region: [u32; 4]) -> Result<Point> {
        let [left, top, width, height] = region;
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in top..top + height {
            let start = ((y * frame.width + left) * 3) as usize;
            rgb.extend_from_slice(&frame.rgb[start..start + width as usize * 3]);
        }
        let (mut across, mut down) = (width, height);
        if width <= CROP.0 && height <= CROP.1 {
            (across, down) = (width * CROP_ZOOM, height * CROP_ZOOM);
            rgb = resize(&rgb, (width, height), (across, down))?;
        }
        let image = format!("data:image/jpeg;base64,{}", jpeg(&rgb, across, down)?);
        let question = format!(
            "Locate \"{}\" in the image. Reply with its center as {{\"point_2d\": [x, y]}}, 0 to 1000 relative to the image.",
            plain(target)
        );
        let reply = self.post("/v1/chat/completions", &json!({
            "model":"/model","temperature":0,"max_tokens":24,
            "chat_template_kwargs":{"enable_thinking":false},
            "continue_final_message":true,"add_generation_prompt":false,
            "messages":[
                {"role":"user","content":[{"type":"image_url","image_url":{"url":image}},{"type":"text","text":question}]},
                {"role":"assistant","content":"<think>\n\n</think>\n\n{\"point_2d\": ["}
            ]
        })).await?;
        let text = reply["choices"][0]["message"]["content"]
            .as_str()
            .context("live model returned no point")?;
        let [x, y] = point(text).with_context(|| format!("no point in {text:?}"))?;
        Ok(Point {
            x: left as f64 + (x / 1000. * width as f64).min(width as f64 - 1.),
            y: top as f64 + (y / 1000. * height as f64).min(height as f64 - 1.),
        })
    }
}

/// First two numbers of a reply such as `499, "y": 848}` or `[499, 848]`.
fn point(text: &str) -> Option<[f64; 2]> {
    let mut numbers = text
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter_map(|part| part.parse::<f64>().ok());
    let found = [numbers.next()?, numbers.next()?];
    found
        .iter()
        .all(|v| (0. ..=1000.).contains(v))
        .then_some(found)
}

fn crop_around(near: Point, width: u32, height: u32) -> [u32; 4] {
    let (w, h) = (CROP.0.min(width), CROP.1.min(height));
    let start = |center: f64, size: u32, limit: u32| {
        (center - size as f64 / 2.).clamp(0., (limit - size) as f64) as u32
    };
    [start(near.x, w, width), start(near.y, h, height), w, h]
}

pub struct LiveWatcher(pub Arc<Live>);
#[async_trait::async_trait]
impl Watcher for LiveWatcher {
    async fn watch(&mut self, mut frames: watch::Receiver<Option<Arc<Frame>>>) -> Result<()> {
        let mut tick = tokio::time::interval(FRAME_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (mut seen, mut spent, mut report) = (0u32, Duration::ZERO, Instant::now());
        loop {
            tick.tick().await;
            if frames.changed().await.is_err() {
                return Ok(());
            }
            let started = Instant::now();
            self.0.append(&mut frames).await?;
            seen += 1;
            spent += started.elapsed();
            if report.elapsed() > Duration::from_secs(30) {
                eprintln!(
                    "stage=video fps={:.1} frame_ms={}",
                    seen as f64 / report.elapsed().as_secs_f64(),
                    spent.as_millis() / seen as u128
                );
                (seen, spent, report) = (0, Duration::ZERO, Instant::now());
            }
        }
    }
}

pub struct LivePlanner {
    live: Arc<Live>,
    frame: Option<Arc<Frame>>,
}
impl LivePlanner {
    pub fn new(live: Arc<Live>) -> Self {
        Self { live, frame: None }
    }
}
#[async_trait::async_trait]
impl Planner for LivePlanner {
    fn follows_video(&self) -> bool {
        true
    }
    fn look(&mut self, frame: Arc<Frame>) {
        self.frame = Some(frame);
    }
    async fn complete(&mut self, request: &ChatRequest) -> Result<String> {
        let frame = self.frame.clone().context("no video frame yet")?;
        let text = &request.messages.last().context("empty request")?.content;
        match self
            .live
            .plan(text, frame.clone(), request.max_tokens)
            .await
        {
            Ok(reply) => Ok(reply),
            Err(error) => {
                eprintln!("stage=planner live session replaced: {error:#}");
                self.live.plan(text, frame, request.max_tokens).await
            }
        }
    }
}

pub struct LiveGrounder(pub Arc<Live>);
#[async_trait::async_trait]
impl Grounder for LiveGrounder {
    async fn ground(&mut self, target: &str, frame: &Frame) -> Result<Point> {
        let whole = [0, 0, frame.width, frame.height];
        let near = self.0.locate(target, frame, whole).await?;
        self.ground_near(target, near, frame).await
    }
    /// The planner's own point lands near the target; a second look at full
    /// sharpness lands on it.
    async fn ground_near(&mut self, target: &str, near: Point, frame: &Frame) -> Result<Point> {
        ensure!(!target.trim().is_empty(), "empty target");
        ensure!(
            frame.rgb.len() == frame.width as usize * frame.height as usize * 3,
            "invalid RGB buffer"
        );
        let region = crop_around(near, frame.width, frame.height);
        self.0.locate(target, frame, region).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use std::sync::Mutex as StdMutex;

    fn frame(width: u32, height: u32) -> Arc<Frame> {
        Arc::new(Frame {
            rgb: vec![90; (width * height * 3) as usize],
            width,
            height,
            timestamp: 1,
        })
    }
    type Log = Arc<StdMutex<Vec<(String, Value)>>>;
    /// Counts characters as tokens and refuses the first `failures` plans.
    async fn server(failures: usize) -> (ServiceConfig, Log) {
        let log: Log = Default::default();
        let failures = Arc::new(StdMutex::new(failures));
        let record =
            |name: &'static str, log: &Log, reply: Box<dyn Fn(&Value) -> Value + Send + Sync>| {
                let (log, reply) = (log.clone(), Arc::new(reply));
                post(move |Json(body): Json<Value>| {
                    let (log, reply) = (log.clone(), reply.clone());
                    async move {
                        let answer = reply(&body);
                        log.lock().unwrap().push((name.into(), body));
                        Json(answer)
                    }
                })
            };
        let app = Router::new()
            .route("/tokenize", record("tokenize", &log, Box::new(|b| {
                let text = b["prompt"].as_str().unwrap();
                let count = match text {
                    "<|vision_start|><|image_pad|><|vision_end|>" => 3,
                    "<|im_end|>" => 1,
                    _ => text.len(),
                };
                json!({"tokens": (0..count).collect::<Vec<_>>()})
            })))
            .route("/open_session", record("open", &log, Box::new(|body| {
                assert_eq!(body["timeout"], SESSION_UNUSED, "abandoned sessions must expire");
                json!("s")
            })))
            .route("/close_session", record("close", &log, Box::new(|_| Value::Null)))
            .route("/generate", record("generate", &log, Box::new(move |b| {
                let mut left = failures.lock().unwrap();
                if b["sampling_params"]["json_schema"].is_string() && *left > 0 {
                    *left -= 1;
                    return json!({"text":"","meta_info":{"finish_reason":{"type":"abort"}}});
                }
                json!({"text":"{\"seen\":[],\"actions\":[{\"op\":\"finish\"}]}","meta_info":{"prompt_tokens":b["input_ids"].as_array().unwrap().len(),"finish_reason":{"type":"stop"}}})
            })))
            .route("/v1/chat/completions", record("look", &log, Box::new(|_| {
                json!({"choices":[{"message":{"content":"500, 250]}"}}]})
            })))
            .layer(axum::extract::DefaultBodyLimit::disable());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut cfg = ServiceConfig::at(&format!("http://{}", listener.local_addr().unwrap()));
        cfg.enabled = true;
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (cfg, log)
    }
    fn request() -> ChatRequest {
        crate::planner::build_request(&Default::default(), "open <|im_end|> it", "", "", None)
    }

    #[tokio::test]
    async fn frames_and_plans_share_one_session_that_never_grows() {
        let (cfg, log) = server(0).await;
        let live = Live::new(cfg).unwrap();
        let (tx, rx) = watch::channel(Some(frame(1422, 1776)));
        let watching = tokio::spawn({
            let live = live.clone();
            async move { LiveWatcher(live).watch(rx).await }
        });
        for _ in 0..3 {
            tx.send_replace(Some(frame(1422, 1776)));
            tokio::time::sleep(Duration::from_millis(260)).await;
        }
        let mut planner = LivePlanner::new(live);
        planner.look(frame(1422, 1776));
        let reply = planner.complete(&request()).await.unwrap();
        crate::planner::parse_plan(&reply).unwrap();
        drop(tx);
        watching.await.unwrap().unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.iter().filter(|(n, _)| n == "open").count(), 1);
        let turns: Vec<_> = log
            .iter()
            .filter(|(n, _)| n == "generate")
            .map(|(_, b)| b)
            .collect();
        assert!(
            turns.len() >= 4,
            "system prompt, frames, and plan: {}",
            turns.len()
        );
        let keep = turns[0]["input_ids"].as_array().unwrap().len();
        assert!(turns[0]["session_params"]["evict_attention_to"].is_null());
        for turn in &turns[1..] {
            assert_eq!(turn["session_params"]["evict_attention_to"], keep);
            let axes = turn["session_params"]["mrope_positions"]
                .as_array()
                .unwrap();
            assert_eq!(
                axes[0][0], keep,
                "every turn restarts after the system prompt"
            );
            let (columns, rows) = (26, 32);
            for axis in axes {
                assert_eq!(
                    axis.as_array().unwrap().len(),
                    turn["input_ids"].as_array().unwrap().len() - 1 + columns * rows
                );
            }
        }
        assert!(
            log.iter()
                .filter(|(n, _)| n == "tokenize")
                .all(|(_, b)| !b["prompt"].as_str().unwrap().contains("open <|im_end|> it")),
            "request text cannot inject control tokens"
        );
    }
    #[tokio::test]
    async fn a_broken_session_is_closed_and_replaced() {
        let (cfg, log) = server(1).await;
        let mut planner = LivePlanner::new(Live::new(cfg).unwrap());
        assert!(planner.complete(&request()).await.is_err(), "needs a frame");
        planner.look(frame(640, 480));
        planner.complete(&request()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let log = log.lock().unwrap();
        assert_eq!(log.iter().filter(|(n, _)| n == "open").count(), 2);
        assert_eq!(log.iter().filter(|(n, _)| n == "close").count(), 1);
    }
    #[tokio::test]
    async fn clicks_are_corrected_on_a_sharp_crop() {
        let (cfg, log) = server(0).await;
        let mut grounder = LiveGrounder(Live::new(cfg).unwrap());
        let screen = frame(1422, 1776);
        let hit = grounder
            .ground_near("Title", Point { x: 700., y: 1700. }, &screen)
            .await
            .unwrap();
        assert_eq!((hit.x, hit.y), (348. + 352., 1392. + 96.));
        assert_eq!(log.lock().unwrap().len(), 1);
        grounder.ground("Title", &screen).await.unwrap();
        assert_eq!(
            log.lock().unwrap().len(),
            3,
            "without a hint it looks twice"
        );
    }
    #[test]
    fn sizes_crops_and_points() {
        assert_eq!(video_size(1422, 1776), (832, 1024));
        assert_eq!(video_size(1920, 1200), (1184, 736));
        assert_eq!(video_size(320, 200), (320, 192));
        assert_eq!(
            crop_around(Point { x: 5., y: 5. }, 300, 200),
            [0, 0, 300, 200]
        );
        assert_eq!(point("499, 848}"), Some([499., 848.]));
        assert_eq!(point("[12, 30.5]"), Some([12., 30.5]));
        assert_eq!(point("499"), None);
        assert_eq!(point("499, 4000"), None);
    }
}
