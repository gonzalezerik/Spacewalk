use crate::{Metrics, media::Media};
use anyhow::{Result, ensure};
use brain::{Brain, BrainIo};
use protocol::*;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::{mpsc, oneshot, watch};
use webrtc::data_channel::{DataChannel, DataChannelEvent};

pub fn validate(value: &serde_json::Value) -> std::result::Result<SessionInfo, (String, String)> {
    let raw = serde_json::to_string(value).unwrap();
    let mut de = serde_json::Deserializer::from_str(&raw);
    let mut s: SessionInfo = serde_path_to_error::deserialize(&mut de).map_err(|e| {
        let mut path = format!("session.{}", e.path());
        let msg = e.inner().to_string();
        if let Some(field) = msg
            .split("unknown field `")
            .nth(1)
            .and_then(|s| s.split('`').next())
            && path.rsplit('.').next() != Some(field)
        {
            path = format!("{}.{}", path.trim_end_matches('.'), field);
        }
        (path, msg)
    })?;
    if s.kind != "skydive" {
        return Err(("session.type".into(), "Unsupported session type".into()));
    }
    if s.model.is_some() {
        return Err((
            "session.model".into(),
            "The requested model is unavailable.".into(),
        ));
    }
    if let Some(e) = &s.computer.reasoning_effort
        && !["none", "xlow", "low", "medium", "high", "xhigh"].contains(&e.as_str())
    {
        return Err((
            "session.computer.reasoning_effort".into(),
            "Unsupported reasoning effort".into(),
        ));
    }
    if s.computer.drawing.is_some() {
        s.computer.style_profile = Some("ink".into());
    }
    Ok(s)
}
/// How a confirmation was settled. The client still shows its question after a
/// spoken answer and runs nothing else until told to close it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    OnScreen(bool),
    Aloud(bool),
}
struct Pending {
    sent: Instant,
    hangup: bool,
    confirm: Option<oneshot::Sender<Answer>>,
    epoch: u64,
}
async fn confirmation_decision(
    rx: oneshot::Receiver<Answer>,
    closed: &mut watch::Receiver<bool>,
    timeout: std::time::Duration,
) -> (bool, bool) {
    tokio::select! {
        result = rx => match result { Ok(Answer::OnScreen(decision)) => (decision, false), Ok(Answer::Aloud(decision)) => (decision, true), Err(_) => (false, true) },
        _ = tokio::time::sleep(timeout) => (false, true),
        _ = closed.changed() => (false, false),
    }
}
pub struct Io {
    dc: Arc<dyn DataChannel>,
    media: Media,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
    completed: Arc<Mutex<HashMap<String, CommandResult>>>,
    result_ready: Arc<tokio::sync::Notify>,
    epoch: u64,
    event: u64,
    command: u64,
    batch: u64,
    closed: watch::Receiver<bool>,
    windows: watch::Receiver<Option<Vec<protocol::DesktopWindow>>>,
    focused: Arc<Mutex<VecDeque<String>>>,
}
impl Io {
    async fn interrupt(&mut self) -> Result<()> {
        self.epoch += 1;
        self.completed.lock().unwrap().clear();
        if let Some(audio) = self.media.outgoing.get() {
            audio.interrupt();
        }
        let ids: Vec<String> = {
            let mut pending = self.pending.lock().unwrap();
            let ids: Vec<_> = pending
                .iter()
                .filter(|(_, p)| p.confirm.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                pending.remove(id);
            }
            ids
        };
        for command_id in ids {
            self.send_event(ServerEvent::ConfirmCancel {
                event_id: String::new(),
                command_id,
            })
            .await?;
        }
        Ok(())
    }
    fn id(&mut self) -> String {
        self.event += 1;
        format!("evt_{}", self.event)
    }
    async fn wire(&self, value: &impl serde::Serialize) -> Result<()> {
        self.dc.send_text(&serde_json::to_string(value)?).await?;
        Ok(())
    }
}
#[async_trait::async_trait]
impl BrainIo for Io {
    async fn play_audio(&mut self, pcm: brain::services::Pcm) -> Result<()> {
        let outgoing = self
            .media
            .outgoing
            .get()
            .ok_or_else(|| anyhow::anyhow!("audio track unavailable"))?;
        outgoing.play(pcm).await
    }
    async fn play_speech(&mut self, speech: brain::services::Speech) -> Result<()> {
        let outgoing = self
            .media
            .outgoing
            .get()
            .ok_or_else(|| anyhow::anyhow!("audio track unavailable"))?;
        outgoing.play_speech(speech).await
    }
    async fn confirm_aloud(
        &mut self,
        prompt: &str,
        speech: brain::services::Speech,
    ) -> Result<bool> {
        let Some(outgoing) = self.media.outgoing.get().cloned() else {
            return self.confirm(prompt).await;
        };
        let speaker = outgoing.clone();
        tokio::spawn(async move { speaker.play_speech(speech).await });
        let decision = self.confirm(prompt).await;
        outgoing.interrupt();
        decision
    }
    fn windows(&self) -> Option<Vec<protocol::DesktopWindow>> {
        self.windows.borrow().clone()
    }
    fn earlier_windows(&self) -> Vec<String> {
        self.focused
            .lock()
            .unwrap()
            .iter()
            .skip(1)
            .cloned()
            .collect()
    }
    fn latest_frame(&self) -> Option<Arc<Frame>> {
        self.media.frames.borrow().clone()
    }
    async fn next_frame(&mut self, after: Option<u64>) -> Result<Arc<Frame>> {
        let mut rx = self.media.frames.subscribe();
        loop {
            if let Some(f) = rx.borrow_and_update().clone()
                && after.is_none_or(|a| f.timestamp > a)
            {
                return Ok(f);
            }
            tokio::select! {r=rx.changed()=>r?,_=self.closed.changed()=>anyhow::bail!("disconnected")}
        }
    }
    async fn wait_results(&mut self, ids: &[CommandId]) -> Result<Vec<CommandResult>> {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                {
                    let mut completed = self.completed.lock().unwrap();
                    if ids.iter().all(|id| completed.contains_key(id)) {
                        return Ok(ids.iter().map(|id| completed.remove(id).unwrap()).collect());
                    }
                }
                tokio::select! {
                    _ = self.result_ready.notified() => {},
                    _ = self.closed.changed() => anyhow::bail!("disconnected waiting for results"),
                }
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("command result timeout"))?
    }
    async fn send_commands(&mut self, cmds: Vec<Command>) -> Result<Vec<CommandId>> {
        ensure!(
            self.pending.lock().unwrap().len() + cmds.len() <= 4096,
            "too many outstanding commands"
        );
        let mut ids = vec![];
        let mut begin = vec![];
        let mut ready = vec![];
        for command in cmds {
            self.command += 1;
            let id = format!("cmd_{}", self.command);
            self.pending.lock().unwrap().insert(
                id.clone(),
                Pending {
                    sent: Instant::now(),
                    hangup: matches!(command, Command::Hangup),
                    confirm: None,
                    epoch: self.epoch,
                },
            );
            begin.push(CommandUpdate {
                op: UpdateOp::Begin,
                command_id: id.clone(),
                command: command.clone(),
            });
            ready.push(CommandUpdate {
                op: UpdateOp::Ready,
                command_id: id.clone(),
                command,
            });
            ids.push(id);
        }
        self.batch += 1;
        let event_id = self.id();
        self.wire(&ServerEvent::Commands {
            event_id,
            batch_seq: self.batch,
            updates: begin,
        })
        .await?;
        self.batch += 1;
        let event_id = self.id();
        self.wire(&ServerEvent::Commands {
            event_id,
            batch_seq: self.batch,
            updates: ready,
        })
        .await?;
        Ok(ids)
    }
    async fn confirm(&mut self, prompt: &str) -> Result<bool> {
        let (tx, rx) = oneshot::channel();
        // Install the result waiter before exposing the command to the peer.
        self.command += 1;
        let id = format!("cmd_{}", self.command);
        self.pending.lock().unwrap().insert(
            id.clone(),
            Pending {
                sent: Instant::now(),
                hangup: false,
                confirm: Some(tx),
                epoch: self.epoch,
            },
        );
        self.batch += 1;
        let event_id = self.id();
        let batch = ServerEvent::Commands {
            event_id,
            batch_seq: self.batch,
            updates: vec![CommandUpdate {
                op: UpdateOp::Ready,
                command_id: id.clone(),
                command: Command::Confirm {
                    prompt: prompt.into(),
                },
            }],
        };
        let ServerEvent::Commands { updates, .. } = &batch else {
            unreachable!()
        };
        let begin = updates
            .iter()
            .cloned()
            .map(|mut u| {
                u.op = UpdateOp::Begin;
                u
            })
            .collect();
        let event_id = self.id();
        self.wire(&ServerEvent::Commands {
            event_id,
            batch_seq: self.batch,
            updates: begin,
        })
        .await?;
        self.batch += 1;
        let event_id = self.id();
        let mut batch = batch;
        if let ServerEvent::Commands {
            event_id: id,
            batch_seq,
            ..
        } = &mut batch
        {
            *id = event_id;
            *batch_seq = self.batch;
        }
        self.wire(&batch).await?;
        let (decision, cancel) =
            confirmation_decision(rx, &mut self.closed, std::time::Duration::from_secs(120)).await;
        self.pending.lock().unwrap().remove(&id);
        if cancel {
            let _ = self
                .send_event(ServerEvent::ConfirmCancel {
                    event_id: String::new(),
                    command_id: id,
                })
                .await;
        }
        Ok(decision)
    }
    async fn send_event(&mut self, mut ev: ServerEvent) -> Result<()> {
        if matches!(ev, ServerEvent::Hangup { .. }) {
            self.send_commands(vec![Command::Hangup]).await?;
            return Ok(());
        }
        let id = self.id();
        ev.set_event_id(id);
        self.wire(&ev).await
    }
}
#[derive(Debug)]
enum Incoming {
    BargeIn,
    Start(SessionInfo),
    Input(String, UserInput),
    Results(u64, Vec<CommandResult>),
}
pub async fn run(
    dc: Arc<dyn DataChannel>,
    pc: Arc<dyn webrtc::peer_connection::PeerConnection>,
    session: std::result::Result<SessionInfo, (String, String)>,
    media: Media,
    mut brain: Box<dyn Brain>,
    metrics: Arc<Metrics>,
    offered: Instant,
) {
    let pending: Arc<Mutex<HashMap<String, Pending>>> = Default::default();
    let completed: Arc<Mutex<HashMap<String, CommandResult>>> = Default::default();
    let result_ready = Arc::new(tokio::sync::Notify::new());
    let (closed_tx, closed) = watch::channel(false);
    let (windows_tx, windows) = watch::channel(None);
    let focused: Arc<Mutex<VecDeque<String>>> = Default::default();
    let (tx, mut rx) = mpsc::channel(64);
    let mut io = Io {
        dc: dc.clone(),
        media,
        pending: pending.clone(),
        completed: completed.clone(),
        result_ready: result_ready.clone(),
        epoch: 0,
        event: 0,
        command: 0,
        batch: 0,
        closed,
        windows,
        focused: focused.clone(),
    };
    let ingress = tx.clone();
    let mut stt = brain.take_stt();
    let mut perception = brain.take_perception();
    let mut watcher = brain.take_watcher();
    let mut background = tokio::task::JoinSet::new();
    let (reader_dc, reader_pc) = (dc.clone(), pc.clone());
    let reader = tokio::spawn(async move {
        let mut opened = false;
        loop {
            let event = if opened {
                reader_dc.poll().await
            } else {
                match tokio::time::timeout(std::time::Duration::from_secs(20), reader_dc.poll())
                    .await
                {
                    Ok(event) => event,
                    Err(_) => break,
                }
            };
            let Some(event) = event else {
                break;
            };
            match event {
                DataChannelEvent::OnOpen => {
                    opened = true;
                    match &session {
                        Ok(s) => {
                            let ev = ServerEvent::SessionCreated {
                                event_id: "evt_created".into(),
                                session: s.clone(),
                            };
                            if reader_dc
                                .send_text(&serde_json::to_string(&ev).unwrap())
                                .await
                                .is_err()
                            {
                                break;
                            }
                            metrics
                                .offer_us
                                .lock()
                                .unwrap()
                                .push(offered.elapsed().as_micros() as u64);
                            if tx.send(Incoming::Start(s.clone())).await.is_err() {
                                break;
                            }
                        }
                        Err((param, message)) => {
                            let ev = ServerEvent::Error {
                                event_id: "evt_invalid".into(),
                                code: "invalid_session".into(),
                                message: message.clone(),
                                param: param.clone(),
                            };
                            let _ = reader_dc
                                .send_text(&serde_json::to_string(&ev).unwrap())
                                .await;
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            break;
                        }
                    }
                }
                DataChannelEvent::OnMessage(msg) if opened => {
                    match serde_json::from_slice::<ClientEvent>(&msg.data) {
                        Ok(ClientEvent::Input { event_id, input }) => {
                            if tx.send(Incoming::Input(event_id, input)).await.is_err() {
                                break;
                            }
                        }
                        Ok(ClientEvent::Results { results, .. }) => {
                            let mut accepted: std::collections::BTreeMap<u64, Vec<CommandResult>> =
                                Default::default();
                            let mut hangup = false;
                            {
                                let mut p = pending.lock().unwrap();
                                for r in results {
                                    if !matches!(r.status.as_str(), "succeeded" | "failed") {
                                        continue;
                                    }
                                    if let Some(mut item) = p.remove(&r.command_id) {
                                        metrics
                                            .command_us
                                            .lock()
                                            .unwrap()
                                            .push(item.sent.elapsed().as_micros() as u64);
                                        hangup |= item.hangup;
                                        if let Some(waiter) = item.confirm.take() {
                                            let _ = waiter
                                                .send(Answer::OnScreen(r.status == "succeeded"));
                                        }
                                        {
                                            let mut stored = completed.lock().unwrap();
                                            if stored.len() >= 4096 {
                                                stored.clear();
                                            }
                                            stored.insert(r.command_id.clone(), r.clone());
                                        }
                                        result_ready.notify_one();
                                        metrics.results.lock().unwrap().push(r.clone());
                                        accepted.entry(item.epoch).or_default().push(r);
                                    }
                                }
                            }
                            for (epoch, results) in accepted {
                                if tx.send(Incoming::Results(epoch, results)).await.is_err() {
                                    break;
                                }
                            }
                            if hangup {
                                break;
                            }
                        }
                        Ok(ClientEvent::Windows { mut windows, .. }) => {
                            windows.truncate(30);
                            for window in &mut windows {
                                window.title = window.title.chars().take(160).collect();
                            }
                            if let Some(window) = windows.iter().find(|w| w.focused) {
                                remember_focus(&mut focused.lock().unwrap(), &window.title);
                            }
                            windows_tx.send_replace(Some(windows));
                        }
                        Err(e) => eprintln!("invalid client event: {e}"),
                    }
                }
                DataChannelEvent::OnClose | DataChannelEvent::OnError => break,
                _ => {}
            }
        }
        closed_tx.send_replace(true);
        let _ = reader_pc.close().await;
    });
    let mut disconnected = io.closed.clone();
    let processing = async {
        let mut backlog = VecDeque::new();
        loop {
            let event = match backlog.pop_front() {
                Some(e) => Some(e),
                None => rx.recv().await,
            };
            let Some(event) = event else {
                break;
            };
            match event {
                Incoming::Start(s) => {
                    brain.start(&s).await?;
                    if let Some(client) = stt.take() {
                        let installed = installed(s.context.as_deref().unwrap_or_default());
                        background.spawn(stt_loop(
                            client,
                            io.media.clone(),
                            ingress.clone(),
                            installed,
                            io.windows.clone(),
                        ));
                    }
                    if let Some(watcher) = watcher.take() {
                        background.spawn(watch_loop(watcher, io.media.clone()));
                    }
                    if let Some((client, sink)) = perception.take() {
                        background.spawn(perception_loop(client, sink, io.media.clone()));
                    }
                    if let Some(messages) = s.input.as_ref().and_then(|v| v.as_array()) {
                        for message in messages {
                            if let Some(content) = message["content"].as_array() {
                                for item in content {
                                    if item["type"] == "input_text"
                                        && let Some(text) = item["text"].as_str()
                                    {
                                        backlog.push_back(Incoming::Input(
                                            String::new(),
                                            UserInput {
                                                text: text.into(),
                                                source: "initial".into(),
                                                submission_id: "initial".into(),
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                Incoming::Input(client_event_id, input) => {
                    brain.cancel();
                    io.interrupt().await?;
                    if !client_event_id.is_empty() {
                        let event_id = io.id();
                        io.wire(&ServerEvent::InputAccepted {
                            event_id,
                            client_event_id,
                        })
                        .await?;
                    }
                    invoke_input(&mut *brain, input, &mut io, &mut rx, &mut backlog).await?;
                }
                Incoming::BargeIn => {
                    brain.cancel();
                    io.interrupt().await?;
                }
                Incoming::Results(epoch, results) => {
                    if epoch == io.epoch {
                        brain.on_results(&results, &mut io).await?;
                    }
                }
            }
        }
        Ok(())
    };
    let result: Result<()> = tokio::select! {
        result = processing => result,
        _ = disconnected.changed() => Ok(()),
    };
    background.abort_all();
    if let Err(e) = result {
        eprintln!("session: {e:#}");
        reader.abort();
    }
    let _ = pc.close().await;
    let _ = reader.await;
}
fn confirming(pending: &Mutex<HashMap<String, Pending>>) -> bool {
    pending
        .lock()
        .unwrap()
        .values()
        .any(|p| p.confirm.is_some())
}
/// False when nothing was being asked.
fn answer_confirmation(pending: &Mutex<HashMap<String, Pending>>, decision: bool) -> bool {
    pending
        .lock()
        .unwrap()
        .values_mut()
        .find_map(|p| p.confirm.take())
        .is_some_and(|tx| tx.send(Answer::Aloud(decision)).is_ok())
}
/// Only a whole utterance that is an answer counts; anything longer is a new request.
fn yes_or_no(text: &str) -> Option<bool> {
    let said: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty() && !w.eq_ignore_ascii_case("please"))
        .map(str::to_lowercase)
        .collect();
    match said.join(" ").as_str() {
        "yes" | "yeah" | "yep" | "yes do it" | "do it" | "go ahead" | "yes go ahead"
        | "confirm" | "allow" | "allow it" | "yes you should" => Some(true),
        "no" | "nope" | "no don't" | "don't" | "don't do it" | "no thanks" | "cancel" | "stop"
        | "deny" => Some(false),
        _ => None,
    }
}
async fn invoke_input(
    brain: &mut dyn Brain,
    input: UserInput,
    io: &mut Io,
    rx: &mut mpsc::Receiver<Incoming>,
    backlog: &mut VecDeque<Incoming>,
) -> Result<()> {
    let pending = io.pending.clone();
    let outgoing = io.media.outgoing.clone();
    let replacement = {
        let work = brain.on_input(input, io);
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                event=rx.recv()=>match event {
                    Some(Incoming::Results(epoch,results))=>backlog.push_back(Incoming::Results(epoch,results)),
                    // While a confirmation is open, speaking first quiets the
                    // question; a plain yes or no then answers it.
                    Some(Incoming::BargeIn) if confirming(&pending)=>if let Some(audio)=outgoing.get() {audio.interrupt()},
                    Some(Incoming::Input(id,answer))=>match yes_or_no(&answer.text) {
                        Some(decision) if id.is_empty() && answer_confirmation(&pending,decision)=>eprintln!("confirmation answered aloud: {decision}"),
                        _=>break Some(Incoming::Input(id,answer)),
                    },
                    Some(event)=>break Some(event),
                    None=>break None,
                },
                result=&mut work=>{result?;break None;},
            }
        }
    };
    if let Some(event) = replacement {
        brain.cancel();
        io.interrupt().await?;
        backlog.push_front(event);
    }
    Ok(())
}
/// Speech detection relative to the background level of the microphone.
#[derive(Default)]
struct SpeechLevel {
    floor: Option<f64>,
}
impl SpeechLevel {
    fn speaking(&mut self, pcm: &[i16]) -> bool {
        let count = pcm.len().max(1) as f64;
        let offset = pcm.iter().map(|s| f64::from(*s)).sum::<f64>() / count;
        let level = pcm
            .iter()
            .map(|s| (f64::from(*s) - offset).abs())
            .sum::<f64>()
            / count;
        let floor = self.floor.get_or_insert(level.min(100.0));
        // Follow quieter input at once and louder input slowly, so speech
        // stands out while steady noise becomes the new background.
        *floor = if level < *floor {
            level
        } else {
            *floor + (level - *floor) * 0.02
        };
        level > (*floor * 2.5).max(100.0)
    }
}
/// Half a second at 16 kHz, rounded up to whole blocks.
const BEFORE_SPEECH: usize = 10240;

/// Program names from "Installed applications: helium (web browser), krita."
fn installed(context: &str) -> Vec<String> {
    let Some((_, list)) = context.split_once("Installed applications:") else {
        return Vec::new();
    };
    list.split(['.', '\n'])
        .next()
        .unwrap_or_default()
        .split(',')
        .map(|name| name.split('(').next().unwrap_or_default().trim().to_owned())
        .filter(|name| !name.is_empty() && name.len() <= 40)
        .collect()
}

/// Everything the user may call by name: open programs first, then installed ones.
fn names(installed: &[String], windows: &[protocol::DesktopWindow]) -> Vec<String> {
    let open = windows
        .iter()
        .filter_map(|w| w.app_id.rsplit('.').next().map(str::to_owned));
    let mut names: Vec<String> = Vec::new();
    for name in open.chain(installed.iter().cloned()) {
        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
    names.truncate(40);
    names
}

async fn stt_loop(
    mut stt: Box<dyn brain::services::Stt>,
    media: Media,
    tx: mpsc::Sender<Incoming>,
    installed: Vec<String>,
    windows: watch::Receiver<Option<Vec<protocol::DesktopWindow>>>,
) {
    let mut input = media.audio_events.subscribe();
    let mut buffered = Vec::new();
    // What came just before speech was noticed: words often start softly.
    let mut before: Vec<i16> = Vec::new();
    let mut active = false;
    let mut quiet = 0;
    let mut level = SpeechLevel::default();
    let mut poll = tokio::time::interval(std::time::Duration::from_millis(50));
    loop {
        let (pcm, flush) = tokio::select! {
            block=input.recv()=>match block {
                Ok(block)=>{
                    buffered.extend(block);if buffered.len()<5120 {continue;}
                    let pcm:Vec<i16>=buffered.drain(..5120).collect();
                    // Sound alone never interrupts: only recognized words do, so a
                    // noisy microphone cannot cancel a request.
                    if level.speaking(&pcm) {
                        if !active {
                            stt.expect(names(&installed, windows.borrow().as_deref().unwrap_or_default()));
                        }
                        active=true;quiet=0;
                    }else if active {quiet+=pcm.len();}
                    if !active {
                        before.extend(&pcm);
                        let old=before.len().saturating_sub(BEFORE_SPEECH);
                        before.drain(..old);
                        continue;
                    }
                    let pcm=[std::mem::take(&mut before),pcm].concat();
                    (pcm,quiet>=9600)
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>{eprintln!("STT audio overrun; discarding incomplete utterance");break;},
                Err(_)=>break,
            },
            _=poll.tick()=>{if !active {continue;} (vec![],false)},
        };
        let events = match stt.push(&pcm, flush).await {
            Ok(events) => events,
            Err(e) => {
                // The next utterance opens a new connection.
                eprintln!("STT utterance dropped: {e}");
                active = false;
                quiet = 0;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                continue;
            }
        };
        for event in events {
            if event.text.trim().is_empty() {
                continue;
            }
            if media.outgoing.get().is_some_and(|o| o.said(&event.text)) {
                continue;
            }
            if !event.is_final {
                if tx.send(Incoming::BargeIn).await.is_err() {
                    return;
                }
                continue;
            }
            eprintln!("heard: {}", event.text.trim());
            if tx
                .send(Incoming::Input(
                    String::new(),
                    UserInput {
                        text: event.text,
                        source: "voice".into(),
                        submission_id: event.utterance_id,
                    },
                ))
                .await
                .is_err()
            {
                return;
            }
        }
        if flush {
            active = false;
            quiet = 0;
        }
    }
}
/// Newest first, without repeats of the same title in a row.
fn remember_focus(focused: &mut VecDeque<String>, title: &str) {
    if title.is_empty() || focused.front().is_some_and(|t| t == title) {
        return;
    }
    focused.push_front(title.to_owned());
    focused.truncate(8);
}
async fn watch_loop(mut watcher: Box<dyn brain::services::Watcher>, media: Media) {
    while let Err(error) = watcher.watch(media.frames.subscribe()).await {
        eprintln!("Live video reconnecting: {error:#}");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}
async fn perception_loop(
    mut client: Box<dyn brain::services::Perception>,
    sink: brain::services::SharedUnderstanding,
    media: Media,
) {
    use brain::services::PerceptionInput;
    // One replaceable slot: slow inference never queues stale video frames.
    let (input, receiver) = watch::channel(None);
    let (output, mut observations) = mpsc::channel::<brain::services::Observation>(2);
    let mut audio = media.audio_events.subscribe();
    let feed = async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut pcm = VecDeque::new();
        loop {
            tokio::select! {
                block = audio.recv() => match block {
                    Ok(block) => {
                        pcm.extend(block);
                        let stale = pcm.len().saturating_sub(16000);
                        pcm.drain(..stale);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => pcm.clear(),
                    Err(_) => return,
                },
                _ = tick.tick() => {
                    let Some(frame) = media.frames.borrow().clone() else { continue; };
                    let mut samples: Vec<i16> = pcm.drain(..).collect();
                    samples.resize(16000, 0);
                    input.send_replace(Some(Arc::new(PerceptionInput { frame, pcm: samples })));
                }
            }
        }
    };
    let receive = async {
        while let Some(mut observation) = observations.recv().await {
            observation.understanding.speech = None;
            *sink.lock().unwrap() = Some(observation);
        }
    };
    let reconnect = async {
        loop {
            let result = client.stream(receiver.clone(), output.clone()).await;
            *sink.lock().unwrap() = None;
            eprintln!("Perception reconnecting: {result:?}");
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    };
    tokio::select! { _ = feed => {}, _ = receive => {}, _ = reconnect => {} }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    struct Watching(tokio::sync::mpsc::UnboundedSender<(u64, Vec<i16>)>);
    #[async_trait::async_trait]
    impl brain::services::Perception for Watching {
        async fn observe(
            &mut self,
            frame: &Frame,
            pcm: &[i16],
        ) -> Result<brain::services::Understanding> {
            self.0.send((frame.timestamp, pcm.to_vec())).unwrap();
            Ok(brain::services::Understanding {
                scene: format!("scene {}", frame.timestamp),
                ..Default::default()
            })
        }
    }
    struct ClosingOnce {
        attempts: Arc<std::sync::atomic::AtomicUsize>,
        watching: Watching,
    }
    #[async_trait::async_trait]
    impl brain::services::Perception for ClosingOnce {
        async fn observe(
            &mut self,
            _: &Frame,
            _: &[i16],
        ) -> Result<brain::services::Understanding> {
            anyhow::bail!("use stream")
        }
        async fn stream(
            &mut self,
            input: watch::Receiver<Option<Arc<brain::services::PerceptionInput>>>,
            output: mpsc::Sender<brain::services::Observation>,
        ) -> Result<()> {
            if self
                .attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0
            {
                return Ok(());
            }
            self.watching.stream(input, output).await
        }
    }
    #[test]
    fn focus_history_is_bounded_and_skips_repeats() {
        let mut focused = VecDeque::new();
        for title in ["a", "a", "", "b", "a"] {
            remember_focus(&mut focused, title);
        }
        assert_eq!(focused, ["a", "b", "a"]);
        for i in 0..20 {
            remember_focus(&mut focused, &i.to_string());
        }
        assert_eq!(focused.len(), 8);
        assert_eq!(focused[0], "19");
    }
    #[test]
    fn program_names_come_from_windows_and_context() {
        let installed = installed(
            "x\nInstalled applications: helium (web browser), rnote (simple drawing), foot. In the browser",
        );
        assert_eq!(installed, ["helium", "rnote", "foot"]);
        let window = |app: &str| protocol::DesktopWindow {
            app_id: app.into(),
            title: String::new(),
            focused: false,
        };
        assert_eq!(
            names(&installed, &[window("org.kde.krita"), window("Rnote")]),
            ["krita", "Rnote", "helium", "foot"]
        );
    }
    #[test]
    fn steady_noise_becomes_background_and_speech_stands_out() {
        let tone = |amplitude: i16| -> Vec<i16> {
            (0..5120)
                .map(|i| 4000 + if i % 2 == 0 { amplitude } else { -amplitude })
                .collect()
        };
        let mut level = SpeechLevel::default();
        assert!(
            !level.speaking(&tone(50)),
            "a constant offset is not speech"
        );
        for _ in 0..60 {
            level.speaking(&tone(1000));
        }
        assert!(!level.speaking(&tone(1000)));
        assert!(level.speaking(&tone(6000)));
    }
    #[tokio::test]
    async fn closed_perception_stream_reconnects() {
        let media = Media::default();
        media.frames.send_replace(Some(Arc::new(Frame {
            rgb: vec![0; 12],
            width: 2,
            height: 2,
            timestamp: 7,
        })));
        let (sender, mut observed) = mpsc::unbounded_channel();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let task = tokio::spawn(perception_loop(
            Box::new(ClosingOnce {
                attempts: attempts.clone(),
                watching: Watching(sender),
            }),
            Default::default(),
            media,
        ));
        let next = tokio::time::timeout(std::time::Duration::from_secs(3), observed.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.0, 7);
        assert!(attempts.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        task.abort();
        let _ = task.await;
    }
    #[tokio::test]
    async fn perception_watches_idle_session_without_replaying_microphone_audio() {
        let media = Media::default();
        let frame = |timestamp| {
            Arc::new(Frame {
                rgb: vec![0; 12],
                width: 2,
                height: 2,
                timestamp,
            })
        };
        media.frames.send_replace(Some(frame(1)));
        let sink = brain::services::SharedUnderstanding::default();
        let (sender, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(perception_loop(
            Box::new(Watching(sender)),
            sink.clone(),
            media.clone(),
        ));
        let initial = tokio::time::timeout(std::time::Duration::from_secs(3), observed.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(initial.0, 1);
        assert!(initial.1.iter().all(|sample| *sample == 0));
        for (timestamp, sample) in [(2, 11), (3, 22)] {
            media.frames.send_replace(Some(frame(timestamp)));
            media.push_pcm(&vec![sample; 16000]);
            let next = tokio::time::timeout(std::time::Duration::from_secs(3), observed.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(next.0, timestamp);
            assert_eq!(next.1, vec![sample; 16000]);
        }
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while sink
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|o| o.understanding.scene != "scene 3")
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        task.abort();
        let _ = task.await;
    }
    #[tokio::test]
    async fn a_spoken_answer_also_closes_the_question_on_the_screen() {
        let (_closed, mut closed) = watch::channel(false);
        for (answer, expected) in [
            (Answer::Aloud(true), (true, true)),
            (Answer::Aloud(false), (false, true)),
            (Answer::OnScreen(true), (true, false)),
        ] {
            let (tx, rx) = oneshot::channel();
            tx.send(answer).unwrap();
            let wait = std::time::Duration::from_secs(1);
            assert_eq!(confirmation_decision(rx, &mut closed, wait).await, expected);
        }
    }
    #[tokio::test]
    async fn only_a_plain_answer_settles_a_confirmation() {
        assert_eq!(yes_or_no("Yes, please."), Some(true));
        assert_eq!(yes_or_no("Don't do it!"), Some(false));
        assert_eq!(yes_or_no("Yes or no"), None);
        assert_eq!(yes_or_no("yes and then open Reddit"), None);
        let (tx, rx) = oneshot::channel();
        let pending = Mutex::new(HashMap::from([(
            "cmd_1".to_owned(),
            Pending {
                sent: Instant::now(),
                hangup: false,
                confirm: Some(tx),
                epoch: 0,
            },
        )]));
        assert!(confirming(&pending) && answer_confirmation(&pending, true));
        assert_eq!(rx.await.unwrap(), Answer::Aloud(true));
        assert!(!confirming(&pending) && !answer_confirmation(&pending, true));
    }
    #[tokio::test]
    async fn confirmation_timeout_fails_closed_and_requests_cancel() {
        let (_sender, receiver) = oneshot::channel();
        let (_closed, mut closed) = watch::channel(false);
        assert_eq!(
            confirmation_decision(receiver, &mut closed, std::time::Duration::ZERO).await,
            (false, true)
        );
        let (sender, receiver) = oneshot::channel();
        sender.send(Answer::OnScreen(false)).unwrap();
        assert_eq!(
            confirmation_decision(receiver, &mut closed, std::time::Duration::from_secs(1)).await,
            (false, false)
        );
    }
    #[test]
    fn validation_paths_and_values() {
        let mut v: serde_json::Value =
            serde_json::from_str(include_str!("../../protocol/tests/offer.json")).unwrap();
        v["session"]["computer"]["speed"] = json!("fast");
        assert_eq!(
            validate(&v["session"]).unwrap_err().0,
            "session.computer.speed"
        );
        v["session"]["computer"]
            .as_object_mut()
            .unwrap()
            .remove("speed");
        v["session"]["computer"]["reasoning_effort"] = json!("minimal");
        assert_eq!(
            validate(&v["session"]).unwrap_err().0,
            "session.computer.reasoning_effort"
        );
    }
}
