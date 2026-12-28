//! Waits for an assistant's name. While nothing else is going on the cleaned microphone goes
//! to the `speech` plugin of this computer's kernel, which looks for the names and nothing
//! else; once one is said, the same microphone is handed to the voice loop. No sound leaves
//! the computer before that.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::{mpsc, watch, Notify};
use tracing::{info, warn};
use voice::audio::{AudioIo, CaptureHandle};
use voice::models::{ensure_model, ModelSpec, NAMES_RU};
use voice::pcm::STT_RATE;
use voice::{Pcm, VoiceCmd, VoicePhase};

use crate::agent_link::AgentLink;
use crate::ai_setup::{env_get, env_set, load_def, write_atomic};
use crate::assistants::{Assistant, AssistantsConfig};

const MODEL_ENV: &str = "STT_PLUGIN_NAMES_MODEL_DIR";
const RATE: usize = STT_RATE as usize;
/// sound goes out in pieces of this size
const PIECE: usize = RATE / 10;
/// quieter than this nobody is talking to the computer (the noise is already cleaned off)
const QUIET_DB: f32 = -55.0;
/// the search goes on this long after the last sound: a name is recognised a little later
const HANG: usize = RATE * 3 / 2;
/// and starts this much before the first one
const LEAD: usize = RATE / 2;
/// what was sent and may still turn out to be the start of the request
const KEPT: usize = RATE * 6;
/// for a plugin that does not say where the name ended: the request starts about here
const SINCE_NAME_MS: u64 = 250;
/// how often the plugin is asked whether it still listens (it may have been restarted)
const CHECK: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(3);
const RETRY_MAX: Duration = Duration::from_secs(60);

/// the assistant the person is talking to
pub type Called = Arc<Mutex<Option<Assistant>>>;

pub fn called(c: &Called) -> Option<Assistant> {
    c.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_called(c: &Called, who: Option<Assistant>) {
    *c.lock().unwrap_or_else(|e| e.into_inner()) = who;
}

/// how the waiting goes, for the settings
#[derive(Debug, Clone, PartialEq)]
pub enum EarsState {
    Off,
    /// fetching the model: percent, if known
    Preparing(Option<u8>),
    Waiting,
    Failed(Problem),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    /// the `speech` plugin is not installed
    NoPlugin,
    /// it is, but it is too old to look for names
    OldPlugin,
    Other(String),
}

impl EarsState {
    pub fn json(&self) -> serde_json::Value {
        let (state, detail) = match self {
            EarsState::Off => ("off", String::new()),
            EarsState::Preparing(p) => ("preparing", p.map(|p| p.to_string()).unwrap_or_default()),
            EarsState::Waiting => ("waiting", String::new()),
            EarsState::Failed(Problem::NoPlugin) => ("no_plugin", String::new()),
            EarsState::Failed(Problem::OldPlugin) => ("old_plugin", String::new()),
            EarsState::Failed(Problem::Other(e)) => ("failed", e.clone()),
        };
        json!({"state": state, "detail": detail})
    }
}

/// what the app gives to the ears
#[derive(Clone)]
pub struct Names {
    pub assistants: watch::Receiver<AssistantsConfig>,
    pub state: Arc<watch::Sender<EarsState>>,
    /// the main config: where the plugins are declared
    pub config: PathBuf,
    /// the running kernel's plugin reload
    pub reload: Arc<Notify>,
    /// somebody else makes the sound of listening (a running window), or nobody should
    pub no_beep: Arc<dyn Fn() -> bool + Send + Sync>,
}

pub struct Ears {
    pub link: AgentLink,
    pub audio: Arc<dyn AudioIo>,
    pub cmds: mpsc::Sender<VoiceCmd>,
    pub phase: watch::Receiver<VoicePhase>,
    pub called: Called,
    pub models_root: PathBuf,
    /// hears names in the language the person speaks
    pub model: &'static ModelSpec,
    pub names: Names,
}

/// a call by name starts a talk now, or answers a question
fn resting(p: &VoicePhase) -> bool {
    matches!(p, VoicePhase::Idle | VoicePhase::AwaitingConfirmation)
}

impl Ears {
    /// until the voice loop ends
    pub async fn run(mut self) {
        let mut pause = RETRY;
        loop {
            let cfg = self.names.assistants.borrow_and_update().clone();
            let mut changes = self.names.assistants.clone();
            if !cfg.listen || cfg.list.is_empty() {
                self.say(EarsState::Off);
                if changes.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                continue;
            }
            let state = self.names.state.clone();
            let why = tokio::select! {
                p = self.wait(&cfg) => p,
                Ok(()) = changes.changed() => {
                    pause = RETRY;
                    continue;
                }
            };
            if self.phase.has_changed().is_err() {
                // nobody to hand a talk to any more
                self.say(EarsState::Off);
                return;
            }
            if *state.borrow() == EarsState::Waiting {
                // it worked for a while
                pause = RETRY;
            }
            warn!(?why, "not waiting for names");
            self.say(EarsState::Failed(why));
            tokio::select! {
                _ = tokio::time::sleep(pause) => pause = (pause * 2).min(RETRY_MAX),
                Ok(()) = changes.changed() => pause = RETRY,
            }
        }
    }

    fn say(&self, s: EarsState) {
        self.names.state.send_if_modified(|cur| {
            let new = *cur != s;
            *cur = s;
            new
        });
    }

    /// goes on until something breaks
    async fn wait(&mut self, cfg: &AssistantsConfig) -> Problem {
        match self.wait_or_fail(cfg).await {
            Ok(never) => match never {},
            Err(p) => p,
        }
    }

    async fn wait_or_fail(
        &mut self,
        cfg: &AssistantsConfig,
    ) -> Result<std::convert::Infallible, Problem> {
        while !self.link.is_connected() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        self.prepare().await?;
        let mut heard = self.link.names_heard();
        let stream = Stream {
            link: self.link.clone(),
            id: stream_id(),
            names: cfg.names(self.model.name == NAMES_RU.name),
        };
        if !stream.open().await? {
            return Err(Problem::Other("the listening stream is taken".into()));
        }
        let mut sound = Sound::default();
        loop {
            if self.phase.wait_for(resting).await.is_err() {
                return Err(Problem::Other("the voice loop ended".into()));
            }
            let audio = self.audio.clone();
            let mut mic = tokio::task::spawn_blocking(move || audio.start_capture())
                .await
                .map_err(|e| Problem::Other(e.to_string()))?
                .map_err(|e| Problem::Other(format!("microphone unavailable: {e:#}")))?;
            self.say(EarsState::Waiting);
            let mut check = tokio::time::interval(CHECK);
            check.reset();
            let called = loop {
                tokio::select! {
                    chunk = mic.chunks.recv() => match chunk {
                        Some(c) => sound.hear(&c, |piece| self.link.send_sound(stream.id, piece)),
                        None => return Err(Problem::Other("the microphone stopped".into())),
                    },
                    n = heard.recv() => match n {
                        Ok(n) if n.stream_id == stream.id => {
                            if let Some(a) = cfg.get(&n.name) {
                                break Some((a.clone(), sound.since(n.end_ms.unwrap_or(n.at_ms.saturating_sub(SINCE_NAME_MS)))));
                            }
                        }
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(e) => return Err(Problem::Other(e.to_string())),
                    },
                    p = self.phase.changed() => {
                        if p.is_err() || !resting(&self.phase.borrow()) {
                            break None;
                        }
                    }
                    _ = check.tick() => {
                        if stream.open().await? {
                            info!("the speech plugin was restarted, waiting for names again");
                            sound = Sound::default();
                        }
                    }
                }
            };
            sound.pause();
            match called {
                Some((who, before)) => self.hand_over(who, mic, before).await,
                None => drop(mic),
            }
        }
    }

    /// the talk is the voice loop's from here; comes back when it is over
    async fn hand_over(&mut self, who: Assistant, mic: CaptureHandle, before: Vec<f32>) {
        info!(assistant = %who.id, "called by name");
        set_called(&self.called, Some(who));
        self.phase.borrow_and_update();
        if self.cmds.send(VoiceCmd::Wake { mic, before }).await.is_ok() {
            let begun = self.phase.wait_for(|p| !resting(p));
            if matches!(
                tokio::time::timeout(Duration::from_secs(2), begun).await,
                Ok(Ok(_))
            ) {
                if !(self.names.no_beep)() {
                    let _ = self.audio.play(beep());
                }
                let _ = self.phase.wait_for(resting).await;
            }
        }
        set_called(&self.called, None);
    }

    /// the model is here and the plugin knows where
    async fn prepare(&self) -> Result<(), Problem> {
        let other = |e: String| Problem::Other(e);
        // no download for a plugin that is not there
        let cfg = crate::config::load(&self.names.config).map_err(|e| other(format!("{e:#}")))?;
        if !cfg.kernel.plugins.iter().any(|p| p.id == "speech") {
            return Err(Problem::NoPlugin);
        }
        if !voice::models::have(self.model, &self.models_root) {
            self.say(EarsState::Preparing(None));
        }
        let dir = ensure_model(self.model, &self.models_root, |p| {
            self.say(EarsState::Preparing(Some(p)))
        })
        .await
        .map_err(|e| other(format!("{e:#}")))?;
        if point_at(&cfg, &dir).map_err(other)? {
            info!("the speech plugin got its model for names");
            self.names.reload.notify_one();
            // it stops and starts with the new setting
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Ok(())
    }
}

/// tells the `speech` plugin where the model is; true: it did not know. A model of the
/// person's own stays, one of ours for another language does not
fn point_at(cfg: &crate::config::LoadedConfig, dir: &Path) -> Result<bool, String> {
    let mut def = load_def(cfg, "speech")?;
    if let Some(now) = env_get(&def.env()?, MODEL_ENV) {
        let now = Path::new(now);
        let ours = now.parent() == dir.parent();
        if now == dir || (now.is_dir() && !ours) {
            return Ok(false);
        }
    }
    let dir = dir.to_str().ok_or("the model's path is not text")?;
    def.edit(|env| env_set(env, MODEL_ENV, dir))?;
    let body = serde_yaml::to_string(&def.doc).map_err(|e| e.to_string())?;
    write_atomic(&def.path, &body, def.mode)
        .map_err(|e| format!("cannot write {}: {e}", def.path.display()))?;
    Ok(true)
}

/// not 1, the plugin's default: another program may be using that one
fn stream_id() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let n = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    (n as u32) | 0x8000_0000
}

/// the listening stream in the plugin; closed when dropped
struct Stream {
    link: AgentLink,
    id: u32,
    names: serde_json::Value,
}

impl Stream {
    /// false: it is open already
    async fn open(&self) -> Result<bool, Problem> {
        let params = json!({
            "stream_id": self.id,
            "sample_rate_hz": STT_RATE,
            "num_channels": 1,
            "names": self.names,
        });
        let data = match self.link.call_action("stt_listen_start", params).await {
            Ok(d) => d,
            Err(e) if e.to_string().contains("already active") => return Ok(false),
            Err(e) => return Err(Problem::Other(e.to_string())),
        };
        let v: serde_json::Value = serde_json::from_slice(&data).unwrap_or_default();
        // an older plugin does not know `names` and starts to write down everything
        if v["names"] != true {
            return Err(Problem::OldPlugin);
        }
        Ok(true)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let (link, id) = (self.link.clone(), self.id);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = link
                    .call_action("stt_listen_stop", json!({ "stream_id": id }))
                    .await;
            });
        }
    }
}

/// what of the microphone goes to the plugin: silence does not, so that waiting costs
/// next to nothing in a quiet room
#[derive(Default)]
struct Sound {
    /// not sent yet: the last moments of quiet, or a piece that is not full
    held: VecDeque<f32>,
    /// samples left until the search pauses
    hang: usize,
    /// the end of what was sent
    kept: VecDeque<f32>,
    /// samples sent in all: the plugin's clock
    sent: u64,
}

impl Sound {
    fn hear(&mut self, chunk: &[f32], mut send: impl FnMut(&[f32]) -> bool) {
        if chunk.is_empty() {
            return;
        }
        let power = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
        if 10.0 * power.max(1e-12).log10() > QUIET_DB {
            self.hang = HANG;
        } else {
            self.hang = self.hang.saturating_sub(chunk.len());
        }
        self.held.extend(chunk);
        if self.hang == 0 {
            let extra = self.held.len().saturating_sub(LEAD);
            self.held.drain(..extra);
            return;
        }
        while self.held.len() >= PIECE {
            let piece: Vec<f32> = self.held.drain(..PIECE).collect();
            if send(&piece) {
                self.sent += piece.len() as u64;
                self.kept.extend(piece);
                let extra = self.kept.len().saturating_sub(KEPT);
                self.kept.drain(..extra);
            }
        }
    }

    /// everything since the name, which ended at `end_ms`
    fn since(&self, end_ms: u64) -> Vec<f32> {
        let from = end_ms * RATE as u64 / 1000;
        let back = self.sent.saturating_sub(from).min(self.kept.len() as u64) as usize;
        self.kept
            .iter()
            .skip(self.kept.len() - back)
            .chain(&self.held)
            .copied()
            .collect()
    }

    /// the microphone goes to somebody else: what comes next does not follow this
    fn pause(&mut self) {
        self.held.clear();
        self.kept.clear();
        self.hang = 0;
    }
}

/// two short rising notes, as the window has
fn beep() -> Pcm {
    const RATE: u32 = 22_050;
    let note = |hz: f32, secs: f32| {
        let n = (RATE as f32 * secs) as usize;
        (0..n).map(move |i| {
            let (t, left) = (i as f32 / RATE as f32, (n - i) as f32 / RATE as f32);
            let edge = (t / 0.005).min(left / 0.04).min(1.0);
            0.15 * edge * (std::f32::consts::TAU * hz * t).sin()
        })
    };
    Pcm {
        sample_rate: RATE,
        samples: note(659.3, 0.08).chain(note(987.8, 0.12)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loud(ms: usize) -> Vec<f32> {
        (0..16 * ms).map(|i| 0.1 * (i as f32 * 0.1).sin()).collect()
    }

    #[test]
    fn a_quiet_room_sends_nothing_and_a_voice_comes_with_its_start() {
        let mut s = Sound::default();
        let mut out = Vec::new();
        for _ in 0..100 {
            s.hear(&[0.0001; 160], |p| {
                out.extend_from_slice(p);
                true
            });
        }
        assert!(out.is_empty());
        s.hear(&loud(100), |p| {
            out.extend_from_slice(p);
            true
        });
        // the half second before it goes too
        assert_eq!(out.len(), LEAD + 1600);
        for _ in 0..400 {
            s.hear(&[0.0; 160], |p| {
                out.extend_from_slice(p);
                true
            });
        }
        assert!(out.len() <= LEAD + 1600 + HANG);
        assert_eq!(s.sent, out.len() as u64);
    }

    #[test]
    fn the_request_starts_after_the_name() {
        let mut s = Sound::default();
        // each sample tells its own time
        let mark: Vec<f32> = (0..32_000).map(|i| 0.1 + i as f32 / 100_000.0).collect();
        for c in mark.chunks(160) {
            s.hear(c, |_| true);
        }
        let got = s.since(750);
        assert_eq!(got[0], mark[750 * 16]);
        assert_eq!(*got.last().unwrap(), mark[31_999]);
        s.pause();
        assert!(s.since(1_000).is_empty());
    }

    #[test]
    fn sound_that_did_not_go_out_does_not_move_the_clock() {
        let mut s = Sound::default();
        s.hear(&loud(200), |_| false);
        assert_eq!(s.sent, 0);
        assert!(s.kept.is_empty());
    }

    #[test]
    fn the_plugin_is_told_where_the_model_is_once() {
        let d = tempfile::tempdir().unwrap();
        let (main, plugins) = (d.path().join("config.yaml"), d.path().join("plugins.d"));
        std::fs::create_dir(&plugins).unwrap();
        let data = d.path().join("data");
        std::fs::write(&main, format!("data_dir: {}\n", data.display())).unwrap();
        let file = plugins.join("speech.yaml");
        std::fs::write(&file, "id: speech\nbinary: /bin/true\nenv:\n  - A=1\n").unwrap();
        let load = || crate::config::load(&main).unwrap();
        let (ru, en) = (d.path().join("names/ru"), d.path().join("names/en"));
        std::fs::create_dir_all(&ru).unwrap();
        std::fs::create_dir_all(&en).unwrap();
        assert!(point_at(&load(), &ru).unwrap());
        assert!(!point_at(&load(), &ru).unwrap());
        // the person speaks another language now
        assert!(point_at(&load(), &en).unwrap());
        // from here on it is a model of their own
        assert!(!point_at(&load(), &data).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("A=1"), "{text}");
        assert!(text.contains(&format!("{MODEL_ENV}={}", en.display())));
    }
}
