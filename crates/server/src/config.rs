//! File defaults, command-line overrides, and per-session brain construction.
use anyhow::{Context, Result, ensure};
use brain::{
    DeterministicGate, Gate, GateReason, HttpPlanner, ModelBrain, ModelBrainConfig, PlannerConfig,
};
use clap::{Parser, ValueEnum};
use serde::Deserialize;
use std::{net::SocketAddr, path::PathBuf, sync::Arc};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    #[default]
    None,
    Token,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum BrainKind {
    #[default]
    Scripted,
    Model,
}
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Switch {
    On,
    Off,
}
#[derive(Debug, Parser)]
#[command(
    version,
    about = "Spacewalk: a Skydive-compatible WebRTC service for freefall"
)]
pub struct Cli {
    #[arg(long)]
    pub config: Option<PathBuf>,
    #[arg(long, env = "SPACEWALK_LISTEN")]
    pub listen: Option<SocketAddr>,
    #[arg(long, env = "SPACEWALK_SIGNAL_PATH")]
    pub route: Option<String>,
    #[arg(long, env = "SPACEWALK_AUTH")]
    pub auth: Option<Auth>,
    #[arg(long, env = "SPACEWALK_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    #[arg(long)]
    pub brain: Option<BrainKind>,
    #[arg(long)]
    pub planner_endpoint: Option<String>,
    #[arg(long)]
    pub planner_model: Option<String>,
    #[arg(long, action = clap::ArgAction::Set)]
    pub planner_enable_thinking: Option<bool>,
    #[arg(long)]
    pub max_steps: Option<usize>,
    #[arg(long)]
    pub gate: Option<Switch>,
}
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Models {
    pub decision: brain::services::ServiceConfig,
    pub decision_model: String,
    pub grounder: brain::services::ServiceConfig,
    pub stt: brain::services::ServiceConfig,
    pub tts: brain::services::ServiceConfig,
    pub perception: brain::clients::omni::OmniConfig,
    /// One model that watches, plans, and aims; replaces the planner,
    /// perception, and grounder services.
    pub live: brain::services::ServiceConfig,
    /// Writes pictures; any OpenAI-compatible chat endpoint.
    pub drawing: brain::services::ServiceConfig,
    pub drawing_model: String,
}
impl Default for Models {
    fn default() -> Self {
        Self {
            decision: brain::services::ServiceConfig::at("http://127.0.0.1:18031"),
            decision_model: "/models".into(),
            grounder: brain::services::ServiceConfig::at("ws://127.0.0.1:18032/ws"),
            stt: brain::services::ServiceConfig::at("ws://127.0.0.1:18035/ws"),
            tts: brain::services::ServiceConfig::at("http://127.0.0.1:18033"),
            perception: Default::default(),
            live: brain::services::ServiceConfig::at("http://127.0.0.1:18036"),
            drawing: brain::services::ServiceConfig::at("http://127.0.0.1:18092"),
            drawing_model: "qwen4".into(),
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub models: Models,
    pub listen: SocketAddr,
    pub route: String,
    pub auth: Auth,
    pub token: Option<String>,
    pub brain: BrainKind,
    pub planner_endpoint: String,
    pub planner_model: String,
    pub planner_enable_thinking: bool,
    pub max_steps: usize,
    pub gate: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            models: Default::default(),
            listen: "127.0.0.1:8080".parse().unwrap(),
            route: "/realtime/sd".into(),
            auth: Auth::None,
            token: None,
            brain: BrainKind::Scripted,
            planner_endpoint: "http://127.0.0.1:8012/v1".into(),
            planner_model: "qwen4".into(),
            planner_enable_thinking: false,
            max_steps: 12,
            gate: true,
        }
    }
}
impl Settings {
    pub fn load(cli: Cli) -> Result<Self> {
        let settings = if let Some(path) = &cli.config {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?
        } else {
            Self::default()
        };
        Self::apply(settings, cli)
    }
    fn apply(mut s: Self, cli: Cli) -> Result<Self> {
        if let Some(v) = cli.listen {
            s.listen = v;
        }
        if let Some(v) = cli.route {
            s.route = v;
        }
        if let Some(v) = cli.auth {
            s.auth = v;
        }
        if let Some(v) = cli.token {
            s.token = Some(v);
            if cli.auth.is_none() {
                s.auth = Auth::Token;
            }
        }
        if let Some(v) = cli.brain {
            s.brain = v;
        }
        if let Some(v) = cli.planner_endpoint {
            s.planner_endpoint = v;
        }
        if let Some(v) = cli.planner_model {
            s.planner_model = v;
        }
        if let Some(v) = cli.planner_enable_thinking {
            s.planner_enable_thinking = v;
        }
        if let Some(v) = cli.max_steps {
            s.max_steps = v;
        }
        if let Some(v) = cli.gate {
            s.gate = matches!(v, Switch::On);
        }
        s.validate()?;
        Ok(s)
    }
    pub fn validate(&self) -> Result<()> {
        for service in [
            &self.models.decision,
            &self.models.grounder,
            &self.models.stt,
            &self.models.tts,
            &self.models.perception.service,
            &self.models.live,
        ] {
            service.validate()?;
        }
        let enabled = [
            &self.models.decision,
            &self.models.grounder,
            &self.models.stt,
            &self.models.tts,
            &self.models.perception.service,
            &self.models.live,
        ]
        .iter()
        .any(|s| s.enabled);
        ensure!(
            !enabled || self.brain == BrainKind::Model,
            "model services require brain=model"
        );
        ensure!(
            !self.models.decision.enabled || self.gate,
            "Decision review requires gate=on"
        );
        ensure!(
            !self.models.live.enabled
                || !(self.models.perception.service.enabled || self.models.grounder.enabled),
            "the live model replaces perception and grounder; disable them"
        );
        if self.models.perception.service.enabled {
            ensure!(
                self.models.perception.local_media_dir.is_some()
                    && self.models.perception.remote_media_dir.is_some(),
                "perception requires shared local_media_dir and remote_media_dir"
            );
        }
        ensure!(
            self.route.starts_with('/') && !self.route.contains(['{', '}', '?', '#', '*']),
            "route must be a literal absolute path"
        );
        if self.auth == Auth::Token {
            ensure!(
                self.token.as_ref().is_some_and(|v| !v.trim().is_empty()),
                "auth=token requires a non-empty token"
            );
        }
        ensure!(self.max_steps > 0, "max_steps must be greater than zero");
        ensure!(
            !self.planner_model.trim().is_empty(),
            "planner_model must not be empty"
        );
        let uri: axum::http::Uri = self
            .planner_endpoint
            .parse()
            .context("invalid planner_endpoint")?;
        ensure!(
            matches!(uri.scheme_str(), Some("http" | "https")) && uri.authority().is_some(),
            "planner_endpoint must be an absolute HTTP(S) URL"
        );
        Ok(())
    }
    pub fn service(&self) -> Result<crate::Config> {
        self.validate()?;
        let mut config = crate::Config {
            path: self.route.clone(),
            token: if self.auth == Auth::Token {
                self.token.clone()
            } else {
                None
            },
            ..Default::default()
        };
        if self.brain == BrainKind::Model {
            let cfg = ModelBrainConfig {
                planner: PlannerConfig {
                    base_url: self.planner_endpoint.clone(),
                    model: self.planner_model.clone(),
                    enable_thinking: self.planner_enable_thinking,
                    ..Default::default()
                },
                max_steps: self.max_steps,
            };
            let enabled = self.gate;
            let models = self.models.clone();
            let exclusive = Arc::new(tokio::sync::Semaphore::new(1));
            config.brain = Arc::new(move || {
                let mut planner: Box<dyn brain::Planner> =
                    Box::new(HttpPlanner::new(cfg.planner.clone())?);
                let gate: Box<dyn Gate> = if models.decision.enabled {
                    let mut gate =
                        brain::clients::decision::DecisionGate::new(models.decision.clone())?;
                    gate.model = models.decision_model.clone();
                    Box::new(gate)
                } else {
                    Box::new(ReviewGate { enabled })
                };
                let mut services = brain::services::SessionServices::default();
                if models.live.enabled {
                    use brain::clients::live::{Live, LiveGrounder, LivePlanner, LiveWatcher};
                    let live = Live::new(models.live.clone())?;
                    planner = Box::new(LivePlanner::new(live.clone()));
                    services.grounder = Some(Box::new(LiveGrounder(live.clone())));
                    services.watcher = Some(Box::new(LiveWatcher(live)));
                }
                if models.drawing.enabled {
                    services.drawer = Some(Box::new(brain::clients::draw::SvgDrawer::new(
                        models.drawing.clone(),
                        models.drawing_model.clone(),
                    )?));
                }
                if models.stt.enabled {
                    services.stt = Some(Box::new(brain::clients::asr::StreamingStt::new(
                        models.stt.clone(),
                    )?));
                }
                if models.grounder.enabled {
                    services.grounder = Some(Box::new(brain::clients::dexter::Dexter::new(
                        models.grounder.clone(),
                    )?));
                }
                if models.tts.enabled {
                    services.tts = Some(Box::new(brain::clients::tts::QwenTts::new(
                        models.tts.clone(),
                    )?));
                }
                if models.perception.service.enabled {
                    services.perception = Some(Box::new(brain::clients::omni::Omni::new(
                        models.perception.clone(),
                        Some(exclusive.clone()),
                    )?));
                }
                Ok(Box::new(
                    ModelBrain::new(cfg.clone(), planner, gate).with_services(services),
                ))
            });
        }
        Ok(config)
    }
}
struct ReviewGate {
    enabled: bool,
}
impl Gate for ReviewGate {
    fn check(&self, action: &brain::planner::PlannedAction) -> Option<GateReason> {
        self.enabled
            .then(|| DeterministicGate.check(action))
            .flatten()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn models_example_parses_and_constructs_isolated_sessions() {
        let settings: Settings = toml::from_str(include_str!("../../../models.example.toml")).unwrap();
        settings.validate().unwrap();
        assert!(settings.models.decision.enabled);
        assert!(!settings.models.perception.service.enabled);
        let config = settings.service().unwrap();
        let _first = (config.brain)().unwrap();
        let _second = (config.brain)().unwrap();
    }
    #[test]
    fn defaults_and_cli_override_file() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            file.path(),
            "brain='model'\nlisten='127.0.0.1:9090'\ngate=false\nmax_steps=3",
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "server",
            "--config",
            file.path().to_str().unwrap(),
            "--listen",
            "127.0.0.1:9091",
            "--gate",
            "on",
            "--max-steps",
            "7",
            "--planner-enable-thinking",
            "true",
        ])
        .unwrap();
        let s = Settings::load(cli).unwrap();
        assert_eq!(s.listen.port(), 9091);
        assert_eq!(s.max_steps, 7);
        assert!(s.planner_enable_thinking);
        assert!(s.gate);
        assert_eq!(s.brain, BrainKind::Model);
        let s = Settings::default();
        assert!(s.gate);
        assert_eq!(s.planner_model, "qwen4");
        assert_eq!(s.planner_endpoint, "http://127.0.0.1:8012/v1");
        assert!(!s.planner_enable_thinking);
    }
    #[test]
    fn rejects_invalid_auth_route_and_limits() {
        let mut s = Settings {
            auth: Auth::Token,
            ..Default::default()
        };
        assert!(s.validate().is_err());
        s.token = Some("secret".into());
        assert!(s.validate().is_ok());
        s.route = "/bad/{param}".into();
        assert!(s.validate().is_err());
        s.route = "/realtime/sd".into();
        s.max_steps = 0;
        assert!(s.validate().is_err());
        assert!(toml::from_str::<Settings>("typo = true").is_err());
    }
    #[test]
    fn gate_switch_controls_review() {
        let action = brain::planner::PlannedAction::Click {
            x: 1.0,
            y: 1.0,
            target_text: Some("Delete".into()),
            intent: None,
            count: None,
            button: None,
        };
        assert!(ReviewGate { enabled: true }.check(&action).is_some());
        assert!(ReviewGate { enabled: false }.check(&action).is_none());
    }
}
