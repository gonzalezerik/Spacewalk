use crate::services::{Grounder, Point, ServiceConfig};
use anyhow::{Context, Result, ensure};
use futures_util::{SinkExt, StreamExt};
use protocol::Frame;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
#[derive(Clone, Copy, Deserialize)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}
#[derive(Serialize)]
struct ImageMessage<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(with = "serde_bytes")]
    frame: &'a [u8],
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<[f64; 5]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    t: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request: Option<bool>,
}
const DEXTER_MAX_STEPS: usize = 8;
const DEXTER_SETTLE_NORM: f64 = 0.004;
pub struct Dexter {
    cfg: ServiceConfig,
}
impl Dexter {
    pub fn new(cfg: ServiceConfig) -> Result<Self> {
        cfg.validate()?;
        Ok(Self { cfg })
    }
    async fn send(ws: &mut Socket, value: &impl Serialize) -> Result<()> {
        ws.send(Message::Binary(rmp_serde::to_vec_named(value)?.into()))
            .await?;
        Ok(())
    }
    async fn receive(ws: &mut Socket, kind: &str) -> Result<Value> {
        loop {
            match ws.next().await.context("Dexter disconnected")?? {
                Message::Binary(bytes) => {
                    let v: Value = rmp_serde::from_slice(&bytes)?;
                    if v["type"] == kind {
                        return Ok(v);
                    }
                    ensure!(
                        kind == "actions" && v["type"] == "obs_ack",
                        "unexpected Dexter message: {v}"
                    );
                }
                Message::Ping(_) | Message::Pong(_) => {}
                _ => anyhow::bail!("Dexter requires binary MessagePack"),
            }
        }
    }
    async fn request(&self, target: &str, frame: &Frame) -> Result<Point> {
        ensure!(self.cfg.enabled, "grounding disabled");
        ensure!(!target.trim().is_empty(), "empty target");
        let (mut ws, _) = tokio_tungstenite::connect_async(&self.cfg.endpoint).await?;
        Self::send(&mut ws,&json!({"type":"config","protocol_version":106,"package_version":env!("CARGO_PKG_VERSION"),"platform":"linux","features":[]})).await?;
        let config = Self::receive(&mut ws, "server_config").await?;
        ensure!(
            config["protocol_version"] == 106,
            "unsupported Dexter protocol"
        );
        let rect = json!({"x":0,"y":0,"w":frame.width,"h":frame.height});
        Self::send(
            &mut ws,
            &json!({"type":"view","display":rect,"wanted":rect}),
        )
        .await?;
        let view = Self::receive(&mut ws, "view_set").await?;
        let capture: Rect = serde_json::from_value(view["capture"].clone())?;
        ensure!(
            capture.w > 0
                && capture.h > 0
                && capture.w <= u16::MAX.into()
                && capture.h <= u16::MAX.into()
                && capture
                    .x
                    .checked_add(capture.w)
                    .is_some_and(|x| x <= frame.width)
                && capture
                    .y
                    .checked_add(capture.h)
                    .is_some_and(|y| y <= frame.height),
            "Dexter capture outside frame"
        );
        ensure!(
            frame.rgb.len() == frame.width as usize * frame.height as usize * 3,
            "invalid RGB buffer"
        );
        let mut rgb = Vec::with_capacity((capture.w * capture.h * 3) as usize);
        for y in capture.y..capture.y + capture.h {
            let start = ((y * frame.width + capture.x) * 3) as usize;
            rgb.extend_from_slice(&frame.rgb[start..start + capture.w as usize * 3]);
        }
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, 80).encode(
            &rgb,
            capture.w as u16,
            capture.h as u16,
            jpeg_encoder::ColorType::Rgb,
        )?;
        Self::send(
            &mut ws,
            &ImageMessage {
                kind: "warmup",
                frame: &jpeg,
                session_id: None,
                state: None,
                frame_id: None,
                t: None,
                request: None,
            },
        )
        .await?;
        Self::receive(&mut ws, "warmup_done").await?;
        Self::send(
            &mut ws,
            &json!({"type":"session_begin","session_id":"ground"}),
        )
        .await?;
        let ready = Self::receive(&mut ws, "session_ready").await?;
        ensure!(ready["session_id"] == "ground", "wrong Dexter session");
        Self::send(
            &mut ws,
            &json!({"type":"instruction","session_id":"ground","text":target,"frame_id":0}),
        )
        .await?;
        // Dexter is a closed-loop pointer policy: each answer moves the cursor
        // part of the way. Feed its own cursor back until it presses, reports
        // completion, or stops moving, the way its reference client plays steps.
        let mut cursor = [0.5_f64, 0.5_f64];
        let mut settled: Option<[f64; 2]> = None;
        for step in 0..DEXTER_MAX_STEPS {
            let frame_id = step as u64;
            Self::send(
                &mut ws,
                &ImageMessage {
                    kind: "obs",
                    frame: &jpeg,
                    session_id: Some("ground"),
                    state: Some([cursor[0], cursor[1], 0., 0., 0.]),
                    frame_id: Some(frame_id),
                    t: Some(step as f64 * 0.1),
                    request: Some(true),
                },
            )
            .await?;
            let actions = Self::receive(&mut ws, "actions").await?;
            ensure!(
                actions["session_id"] == "ground" && actions["read_frame_id"] == frame_id,
                "stale or mismatched Dexter actions"
            );
            ensure!(
                actions["step_status"] != "impossible",
                "Dexter cannot locate target"
            );
            let rows: Vec<[f64; 5]> = serde_json::from_value(actions["rows"].clone())?;
            ensure!(!rows.is_empty(), "empty Dexter rows");
            ensure!(
                rows.iter().all(|r| r.iter().all(|v| v.is_finite())
                    && (0.0..=1.0).contains(&r[0])
                    && (0.0..=1.0).contains(&r[1])),
                "invalid Dexter point"
            );
            if let Some(press) = rows.iter().find(|r| r[2] >= 0.5) {
                settled = Some([press[0], press[1]]);
                break;
            }
            let last = rows[rows.len() - 1];
            let moved = (last[0] - cursor[0]).abs().max((last[1] - cursor[1]).abs());
            cursor = [last[0], last[1]];
            eprintln!(
                "stage=grounder_step step={step} cursor=({:.4},{:.4}) status={}",
                cursor[0], cursor[1], actions["step_status"]
            );
            if actions["step_status"] == "complete" || moved < DEXTER_SETTLE_NORM {
                settled = Some(cursor);
                break;
            }
        }
        let row = settled.unwrap_or(cursor);
        let point = Point {
            x: (capture.x as f64 + row[0] * capture.w as f64)
                .round()
                .min((capture.x + capture.w - 1) as f64),
            y: (capture.y as f64 + row[1] * capture.h as f64)
                .round()
                .min((capture.y + capture.h - 1) as f64),
        };
        Self::send(
            &mut ws,
            &json!({"type":"session_end","session_id":"ground"}),
        )
        .await?;
        Self::receive(&mut ws, "session_ended").await?;
        let _ = ws.close(None).await;
        Ok(point)
    }
}
#[async_trait::async_trait]
impl Grounder for Dexter {
    async fn ground(&mut self, target: &str, frame: &Frame) -> Result<Point> {
        let start = std::time::Instant::now();
        let result = tokio::time::timeout(self.cfg.timeout(), self.request(target, frame))
            .await
            .context("Dexter timeout")?;
        eprintln!("stage=grounding latency_ms={}", start.elapsed().as_millis());
        result
    }
}
