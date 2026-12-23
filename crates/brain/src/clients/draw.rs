//! A model that writes pictures as SVG. Shapes are handed over while it writes.
use crate::picture::{Shape, complete_part, shapes};
use crate::services::{Drawer, ServiceConfig};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// The text the model was measured with; %SUBJECT% is what to draw.
const ASK: &str = r#"Draw this as an SVG picture: %SUBJECT%.
Use viewBox="0 0 1000 1000" on a white background, and keep everything important inside it. Plan the parts and where they sit before writing. Fill shapes with suitable colours, draw what is behind first, and make it recognisable at a glance. Write words with <text>, never as hand-made outlines, and only if the request asks for words or the subject carries them. No <pattern>, scripts, images or external fonts; repeat shapes one by one.
Answer in one of two ways, with one code block and nothing else:
- normally, the SVG itself in a ```svg block;
- when exact geometry, repetition, symmetry or perspective decides whether it looks right, a short JavaScript program in a ```js block that computes the positions and prints the SVG with print(). Plain JavaScript only: no modules, document or require."#;
const MAX_BYTES: usize = 256 * 1024;

pub struct SvgDrawer {
    cfg: ServiceConfig,
    model: String,
    client: reqwest::Client,
}

impl SvgDrawer {
    pub fn new(cfg: ServiceConfig, model: String) -> Result<Self> {
        cfg.validate()?;
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .read_timeout(cfg.timeout())
            .build()?;
        Ok(Self { cfg, model, client })
    }
}

#[async_trait::async_trait]
impl Drawer for SvgDrawer {
    async fn draw(&mut self, subject: &str) -> Result<mpsc::Receiver<Result<Shape>>> {
        ensure!(self.cfg.enabled, "drawing is not set up");
        let started = std::time::Instant::now();
        let mut response = self
            .client
            .post(format!(
                "{}/v1/chat/completions",
                self.cfg.endpoint.trim_end_matches('/')
            ))
            .json(&json!({
                "model": self.model, "stream": true, "max_tokens": 7000,
                "temperature": 0.6, "top_p": 0.95, "reasoning_effort": "none",
                "messages": [{"role": "user", "content": ASK.replace("%SUBJECT%", subject)}],
            }))
            .send()
            .await?
            .error_for_status()?;
        let (tx, rx) = mpsc::channel(4096);
        // Dropping the receiver ends the task, and with it the model's work.
        tokio::spawn(async move {
            let mut events = Vec::new();
            let mut parts = Parts::default();
            let result: Result<()> = async {
                while let Some(chunk) = tokio::select! {
                    chunk = response.chunk() => chunk?,
                    _ = tx.closed() => return Ok(()),
                } {
                    events.extend_from_slice(&chunk);
                    ensure!(events.len() < MAX_BYTES, "picture is too large");
                    let mut grew = false;
                    while let Some(end) = events.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = events.drain(..=end).collect();
                        let line = String::from_utf8_lossy(&line);
                        let Some(data) = line.trim().strip_prefix("data:") else {
                            continue;
                        };
                        if let Ok(event) = serde_json::from_str::<Value>(data)
                            && let Some(text) = event["choices"][0]["delta"]["content"].as_str()
                        {
                            parts.text.push_str(text);
                            grew |= text.contains('>');
                        }
                    }
                    ensure!(parts.text.len() < MAX_BYTES, "picture is too large");
                    if grew && !parts.text.contains("```js") {
                        for shape in parts.next()? {
                            if parts.sent == 0 {
                                eprintln!(
                                    "stage=drawing first_shape_ms={}",
                                    started.elapsed().as_millis()
                                );
                            }
                            parts.sent += 1;
                            if tx.send(Ok(shape)).await.is_err() {
                                return Ok(());
                            }
                        }
                    }
                }
                if parts.text.contains("```js") {
                    let answer = std::mem::take(&mut parts.text);
                    let all = tokio::task::spawn_blocking(move || finished(&answer)).await??;
                    for shape in all {
                        parts.sent += 1;
                        if tx.send(Ok(shape)).await.is_err() {
                            return Ok(());
                        }
                    }
                }
                ensure!(parts.sent > 0, "the model wrote no picture");
                eprintln!(
                    "stage=drawing written_ms={} shapes={}",
                    started.elapsed().as_millis(),
                    parts.sent
                );
                Ok(())
            }
            .await;
            if let Err(e) = result {
                let _ = tx.send(Err(e)).await;
            }
        });
        Ok(rx)
    }
}

/// All shapes of a complete answer.
pub fn finished(text: &str) -> Result<Vec<Shape>> {
    let printed = program(text).map(|p| crate::script::run(&p)).transpose()?;
    let svg = printed.as_deref().unwrap_or(text);
    shapes(&complete_part(svg).context("no picture in the answer")?)
}

fn program(text: &str) -> Option<String> {
    let rest = text.split_once("```js")?.1;
    let code = rest.split_once('\n')?.1;
    Some(code.split("```").next()?.to_owned())
}

#[derive(Default)]
struct Parts {
    text: String,
    used: usize,
    sent: usize,
}

impl Parts {
    /// Shapes that were completed since the last call.
    fn next(&mut self) -> Result<Vec<Shape>> {
        let Some(part) = complete_part(&self.text) else {
            return Ok(Vec::new());
        };
        if part.len() == self.used {
            return Ok(Vec::new());
        }
        self.used = part.len();
        let mut all = shapes(&part)?;
        Ok(all.split_off(self.sent.min(all.len())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, routing::post};
    use std::time::Duration;

    async fn serve(pieces: Vec<&'static str>, pause: Duration) -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                let stream =
                    futures_util::stream::unfold(pieces.into_iter(), move |mut rest| async move {
                        let text = rest.next()?;
                        tokio::time::sleep(pause).await;
                        let event = json!({"choices":[{"delta":{"content":text}}]});
                        Some((Ok::<_, std::io::Error>(format!("data: {event}\n\n")), rest))
                    });
                Body::from_stream(stream)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}")
    }
    fn drawer(endpoint: &str) -> SvgDrawer {
        let cfg = ServiceConfig {
            enabled: true,
            ..ServiceConfig::at(endpoint)
        };
        SvgDrawer::new(cfg, "m".into()).unwrap()
    }

    #[tokio::test]
    async fn the_first_shape_arrives_before_the_picture_is_finished() {
        let url = serve(
            vec![
                "```svg\n<svg viewBox=\"0 0 1000 1000\"><circle cx=\"500\"",
                " cy=\"500\" r=\"90\" fill=\"red\"/>",
                "<rect width=\"50\" height=\"90\"/>",
                "</svg>\n```",
            ],
            Duration::from_millis(150),
        )
        .await;
        let started = std::time::Instant::now();
        let mut shapes = drawer(&url).draw("a ball").await.unwrap();
        shapes.recv().await.unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_millis(430));
        shapes.recv().await.unwrap().unwrap();
        assert!(shapes.recv().await.is_none());
    }

    #[tokio::test]
    async fn a_program_can_print_the_picture() {
        let url = serve(
            vec![
                "```js\nlet s='<svg viewBox=\"0 0 1000 1000\">';",
                "for (let i=0;i<8;i++) s+=`<rect x=\"${i*100}\" y=\"0\" width=\"90\" height=\"90\"/>`;",
                "print(s+'</svg>');\n```",
            ],
            Duration::ZERO,
        )
        .await;
        let mut shapes = drawer(&url).draw("tiles").await.unwrap();
        let mut count = 0;
        while let Some(shape) = shapes.recv().await {
            shape.unwrap();
            count += 1;
        }
        assert_eq!(count, 8);
    }

    #[tokio::test]
    async fn an_answer_without_a_picture_is_an_error() {
        let url = serve(vec!["I cannot draw that."], Duration::ZERO).await;
        let mut shapes = drawer(&url).draw("x").await.unwrap();
        assert!(shapes.recv().await.unwrap().is_err());
    }
}
