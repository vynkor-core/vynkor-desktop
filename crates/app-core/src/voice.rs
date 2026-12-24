//! the app side of the voice loop: models (downloaded on first run), the
//! agent and notification adapters, and a handle ctl, ptt and the tray share.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use platform::Platform;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{info, warn};
use voice::models::{ensure_model, ModelSpec, DEFAULT_STT, DEFAULT_TTS};
use voice::openai::{KeySource, NoKey};
use voice::openai_stt::OpenAiStt;
use voice::openai_tts::OpenAiTts;
use voice::voice_loop::ERROR_TITLE;
use voice::worker::{Conn, Spawn, WorkerStt, WorkerTts};
use voice::LevelMeter;
use voice::{
    Agent, AgentReply, CpalAudio, Notifier, SttProvider, TtsProvider, VoiceCmd, VoiceLoop,
    VoiceLoopConfig, VoicePhase,
};
use vynkor::utils::config::Config;

use crate::agent_link::{AgentLink, TurnOutcome, TurnSource};
use crate::config::{SttModelType, TtsModelType, VoiceConfig, VoiceProvider};

const THREADS: i32 = 2;

/// the speech engines run in this binary, installed next to the app
const WORKER: &str = "vynkor-voice-worker";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceStatus {
    /// fetching models: the percent of the current download, if known;
    /// 100 means the archive is in and being unpacked
    Preparing(Option<u8>),
    Ready(VoicePhase),
    Unavailable(String),
}

impl VoiceStatus {
    /// what ctl status reports
    pub fn label(&self) -> String {
        match self {
            VoiceStatus::Preparing(Some(p)) if *p >= 100 => "unpacking".into(),
            VoiceStatus::Preparing(Some(p)) => format!("downloading {p}%"),
            VoiceStatus::Preparing(None) => "preparing".into(),
            VoiceStatus::Ready(p) => match p {
                VoicePhase::Idle => "idle",
                VoicePhase::Listening => "listening",
                VoicePhase::Thinking => "thinking",
                VoicePhase::Speaking => "speaking",
                VoicePhase::AwaitingConfirmation => "awaiting_confirmation",
            }
            .into(),
            VoiceStatus::Unavailable(e) => format!("unavailable: {e}"),
        }
    }

    /// the tray tooltip suffix; None while idle
    pub fn tooltip(&self) -> Option<String> {
        Some(match self {
            VoiceStatus::Preparing(Some(p)) if *p >= 100 => "Unpacking voice models".into(),
            VoiceStatus::Preparing(Some(p)) => format!("Downloading voice models {p}%"),
            VoiceStatus::Preparing(None) => "Preparing voice".into(),
            VoiceStatus::Ready(VoicePhase::Idle) => return None,
            VoiceStatus::Ready(VoicePhase::Listening) => "Listening…".into(),
            VoiceStatus::Ready(VoicePhase::Thinking) => "Thinking…".into(),
            VoiceStatus::Ready(VoicePhase::Speaking) => "Speaking…".into(),
            VoiceStatus::Ready(VoicePhase::AwaitingConfirmation) => "Waiting for yes or no".into(),
            VoiceStatus::Unavailable(_) => "Voice unavailable".into(),
        })
    }
}

/// cheap to clone; commands sent before the loop is up are answered here
#[derive(Clone)]
pub struct VoiceHandle {
    status: watch::Receiver<VoiceStatus>,
    cmds: watch::Receiver<Option<mpsc::Sender<VoiceCmd>>>,
    link: AgentLink,
    platform: Arc<dyn Platform>,
    /// the text of the latest answer, for the window
    replies: Arc<watch::Sender<String>>,
    meter: Arc<LevelMeter>,
    /// when `ctl ptt toggle` last came, see [`VoiceHandle::toggle`]
    toggled: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
}

/// GNOME runs a shortcut's command again and again while its key is held: after half
/// a second, then many times a second
const KEY_REPEAT: std::time::Duration = std::time::Duration::from_millis(700);

/// whether a toggle at `now` is a press of its own and not the key repeating
fn own_press(last: &mut Option<std::time::Instant>, now: std::time::Instant) -> bool {
    let before = last.replace(now);
    before.is_none_or(|b| now.saturating_duration_since(b) >= KEY_REPEAT)
}

impl VoiceHandle {
    /// a handle over an already running loop (tests)
    pub fn ready(
        cmds: mpsc::Sender<VoiceCmd>,
        phase: watch::Receiver<VoicePhase>,
        link: AgentLink,
        platform: Arc<dyn Platform>,
    ) -> VoiceHandle {
        let (status_tx, status) = watch::channel(VoiceStatus::Ready(*phase.borrow()));
        tokio::spawn(mirror_phase(phase, status_tx));
        VoiceHandle {
            status,
            cmds: watch::channel(Some(cmds)).1,
            link,
            platform,
            replies: Arc::new(watch::channel(String::new()).0),
            meter: Arc::default(),
            toggled: Arc::default(),
        }
    }

    /// no voice loop at all: `say` goes straight to the agent (tests, headless)
    pub fn text_only(link: AgentLink, platform: Arc<dyn Platform>, why: &str) -> VoiceHandle {
        VoiceHandle {
            status: watch::channel(VoiceStatus::Unavailable(why.into())).1,
            cmds: watch::channel(None).1,
            link,
            platform,
            replies: Arc::new(watch::channel(String::new()).0),
            meter: Arc::default(),
            toggled: Arc::default(),
        }
    }

    pub fn status(&self) -> VoiceStatus {
        self.status.borrow().clone()
    }

    /// the latest answer's text (empty before the first)
    pub fn replies_watch(&self) -> watch::Receiver<String> {
        self.replies.subscribe()
    }

    pub fn meter(&self) -> &LevelMeter {
        &self.meter
    }

    pub fn link(&self) -> &AgentLink {
        &self.link
    }

    pub fn status_watch(&self) -> watch::Receiver<VoiceStatus> {
        self.status.clone()
    }

    pub fn phase(&self) -> Option<VoicePhase> {
        match *self.status.borrow() {
            VoiceStatus::Ready(p) => Some(p),
            _ => None,
        }
    }

    fn sender(&self) -> Option<mpsc::Sender<VoiceCmd>> {
        self.cmds.borrow().clone()
    }

    pub async fn cancel_capture(&self) -> Result<(), &'static str> {
        let tx = self.sender().ok_or("voice is not ready")?;
        tx.send(VoiceCmd::PttCancel)
            .await
            .map_err(|_| "voice worker disconnected")
    }

    /// a shortcut that can only run a command: starts, or stops when listening. The
    /// answer is what it did; None for the repeats of a held key
    pub async fn toggle(&self) -> Option<bool> {
        {
            let mut last = self.toggled.lock().unwrap_or_else(|e| e.into_inner());
            if !own_press(&mut last, std::time::Instant::now()) {
                return None;
            }
        }
        let start = self.status() != VoiceStatus::Ready(VoicePhase::Listening);
        self.ptt(start).await;
        Some(start)
    }

    /// push-to-talk; tells the user why when voice is not ready
    pub async fn ptt(&self, start: bool) {
        match self.sender() {
            Some(tx) => {
                let cmd = if start {
                    VoiceCmd::PttStart
                } else {
                    VoiceCmd::PttStop
                };
                let _ = tx.send(cmd).await;
            }
            None if start => {
                let why = match self.status() {
                    VoiceStatus::Preparing(Some(p)) if p >= 100 => {
                        "Voice models are unpacking".into()
                    }
                    VoiceStatus::Preparing(Some(p)) => {
                        format!("Voice models are downloading ({p}%)")
                    }
                    VoiceStatus::Unavailable(e) => format!("Voice is unavailable: {e}"),
                    _ => "Voice is still starting".into(),
                };
                self.platform.notify("Vynkor", &why, false);
            }
            None => {}
        }
    }

    /// a typed turn; before the voice loop is up it still reaches the agent, silently
    pub async fn say(&self, text: String, speak: bool) -> AgentReply {
        let Some(tx) = self.sender() else {
            let reply = reply_of(self.link.turn(&text, TurnSource::Ctl).await);
            note_reply(&self.replies, &reply);
            return reply;
        };
        let (reply, rx) = oneshot::channel();
        if tx.send(VoiceCmd::Say { text, speak, reply }).await.is_err() {
            return AgentReply::Failed("voice loop stopped".into());
        }
        rx.await
            .unwrap_or_else(|_| AgentReply::Failed("voice loop dropped the turn".into()))
    }

    /// a typed turn into a chat; the voice conversation is not touched
    pub async fn chat(&self, text: &str, session_id: Option<&str>) -> (AgentReply, Option<String>) {
        let (out, session) = self.link.chat_turn(text, session_id).await;
        let reply = reply_of(out);
        note_reply(&self.replies, &reply);
        (reply, session)
    }

    /// answers a confirmation by goal id (a chat's, not the voice loop's)
    pub async fn resume(&self, goal_id: &str, approve: bool) -> AgentReply {
        let reply = reply_of(self.link.resume(goal_id, approve).await);
        note_reply(&self.replies, &reply);
        reply
    }

    pub async fn pending_approval(&self) -> Option<AgentReply> {
        let (tx, rx) = oneshot::channel();
        self.sender()?
            .send(VoiceCmd::PendingApproval(tx))
            .await
            .ok()?;
        rx.await.ok().flatten()
    }

    pub async fn confirm(&self, approve: bool) -> AgentReply {
        self.confirm_step(None, approve).await
    }

    pub async fn confirm_step(&self, expected: Option<String>, approve: bool) -> AgentReply {
        let Some(tx) = self.sender() else {
            return AgentReply::Failed("nothing to confirm".into());
        };
        let (reply, rx) = oneshot::channel();
        if tx
            .send(VoiceCmd::Confirm {
                expected,
                approve,
                reply,
            })
            .await
            .is_err()
        {
            return AgentReply::Failed("voice loop stopped".into());
        }
        rx.await
            .unwrap_or_else(|_| AgentReply::Failed("voice loop dropped the turn".into()))
    }
}

async fn mirror_phase(mut phase: watch::Receiver<VoicePhase>, out: watch::Sender<VoiceStatus>) {
    loop {
        out.send_replace(VoiceStatus::Ready(*phase.borrow_and_update()));
        if phase.changed().await.is_err() {
            return;
        }
    }
}

/// resolves the engines in the background, then starts the loop
pub fn start(
    cfg: &VoiceConfig,
    kernel: &Config,
    models_root: PathBuf,
    link: AgentLink,
    platform: Arc<dyn Platform>,
) -> VoiceHandle {
    let (status_tx, status) = watch::channel(VoiceStatus::Preparing(None));
    let (cmds_tx, cmds) = watch::channel(None);
    let replies = Arc::new(watch::channel(String::new()).0);
    let meter = Arc::new(LevelMeter::default());
    let handle = VoiceHandle {
        status,
        cmds,
        link: link.clone(),
        platform: platform.clone(),
        replies: replies.clone(),
        meter: meter.clone(),
        toggled: Arc::default(),
    };
    let (cfg, kernel) = (cfg.clone(), kernel.clone());
    tokio::spawn(async move {
        let engines = Engines {
            worker: &worker_path,
            models_root: &models_root,
            status: &status_tx,
        };
        let (stt, tts) = match build_providers(&cfg, &link, &kernel, &engines).await {
            Ok(p) => p,
            Err(e) => {
                let e = format!("{e:#}");
                warn!(error = %e, "voice unavailable");
                platform.notify("Vynkor: voice unavailable", &e, true);
                status_tx.send_replace(VoiceStatus::Unavailable(e));
                return;
            }
        };
        let (tx, phase) = VoiceLoop::spawn(
            Arc::new(CpalAudio::with_meter(meter)),
            stt,
            tts,
            Arc::new(LinkAgent { link, replies }),
            Arc::new(PlatformNotifier(platform)),
            VoiceLoopConfig {
                language: cfg.stt.language.clone(),
                min_audio: Duration::from_millis(300),
                vad: cfg.vad,
                vad_min_speech: Duration::from_millis(cfg.vad_min_speech_ms),
                idle_unload: Duration::from_secs(cfg.idle_unload_secs),
            },
        );
        info!("voice ready");
        cmds_tx.send_replace(Some(tx));
        mirror_phase(phase, status_tx).await;
    });
    handle
}

/// what a sherpa side needs
pub struct Engines<'a> {
    /// the worker binary; only looked up when a side uses sherpa
    pub worker: &'a (dyn Fn() -> anyhow::Result<PathBuf> + Sync),
    pub models_root: &'a Path,
    pub status: &'a watch::Sender<VoiceStatus>,
}

/// sherpa or openai per side, mixing allowed. Config errors and a missing
/// worker fail before any model download
pub async fn build_providers(
    cfg: &VoiceConfig,
    link: &AgentLink,
    kernel: &Config,
    engines: &Engines<'_>,
) -> anyhow::Result<(Arc<dyn SttProvider>, Arc<dyn TtsProvider>)> {
    let stt_key = key_source(cfg.stt.key_secret.as_deref(), link, kernel)?;
    let tts_key = key_source(cfg.tts.key_secret.as_deref(), link, kernel)?;
    let sherpa = |p| p == VoiceProvider::Sherpa;
    let worker = if sherpa(cfg.stt.provider) || sherpa(cfg.tts.provider) {
        Some((engines.worker)()?)
    } else {
        None
    };
    let stt: Arc<dyn SttProvider> = match (cfg.stt.provider, &worker) {
        (VoiceProvider::Sherpa, Some(w)) => {
            let dir = model_dir(
                cfg.stt.model_dir.as_deref(),
                &DEFAULT_STT,
                engines.models_root,
                engines.status,
            )
            .await?;
            Arc::new(WorkerStt::new(spawner(w.clone(), stt_args(cfg, dir))))
        }
        _ => Arc::new(OpenAiStt::new(
            cfg.stt.server(),
            cfg.stt.server_model(),
            stt_key,
        )),
    };
    let tts: Arc<dyn TtsProvider> = match (cfg.tts.provider, &worker) {
        (VoiceProvider::Sherpa, Some(w)) => {
            let dir = model_dir(
                cfg.tts.model_dir.as_deref(),
                &DEFAULT_TTS,
                engines.models_root,
                engines.status,
            )
            .await?;
            Arc::new(WorkerTts::new(spawner(w.clone(), tts_args(cfg, dir))))
        }
        _ => match cfg.tts.server() {
            Some(url) => Arc::new(OpenAiTts::new(
                url,
                cfg.tts.model.as_deref().unwrap_or("tts-1"),
                cfg.tts.voice.as_deref().unwrap_or("alloy"),
                tts_key,
            )),
            None => Arc::new(NoSpeechServer),
        },
    };
    Ok((stt, tts))
}

/// answers stay readable and recognition keeps working; only speaking fails,
/// with the way out
struct NoSpeechServer;

impl TtsProvider for NoSpeechServer {
    fn synthesize(&self, _: &str, _: &mut dyn FnMut(voice::Pcm) -> bool) -> anyhow::Result<()> {
        anyhow::bail!(
            "OpenAI speech is not supported, its models shut down on 2027-01-06: \
             in Settings → Voice choose \"On this computer\" or enter the address of your own server"
        )
    }

    fn unload(&self) {}
}

/// the key lives in the `secrets` plugin of this app's own kernel: a client
/// relaying `secret_get` to the host would be denied (a device token has no
/// secrets permission there)
fn key_source(
    name: Option<&str>,
    link: &AgentLink,
    kernel: &Config,
) -> anyhow::Result<Arc<dyn KeySource>> {
    let Some(name) = name else {
        return Ok(Arc::new(NoKey));
    };
    if !kernel.plugins.iter().any(|p| p.id == "secrets") {
        anyhow::bail!("voice: key_secret is set but the secrets plugin is not configured");
    }
    Ok(Arc::new(SecretsKeySource::new(link.clone(), name)))
}

/// the API key from the `secrets` plugin, kept in memory only. No Debug: it
/// holds the key
pub struct SecretsKeySource {
    link: AgentLink,
    name: String,
    cache: Mutex<Option<String>>,
}

impl SecretsKeySource {
    pub fn new(link: AgentLink, name: &str) -> SecretsKeySource {
        SecretsKeySource {
            link,
            name: name.to_string(),
            cache: Mutex::new(None),
        }
    }
}

impl KeySource for SecretsKeySource {
    /// blocking: call from a blocking thread of the app's runtime
    fn key(&self, refresh: bool) -> anyhow::Result<Option<String>> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let (false, Some(k)) = (refresh, cache.as_ref()) {
            return Ok(Some(k.clone()));
        }
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| anyhow::anyhow!("reading the API key needs the app's runtime"))?;
        let key = rt.block_on(self.link.secret_get(&self.name))?;
        let Some(key) = key else {
            *cache = None;
            anyhow::bail!(
                "no API key `{0}` — set it with `vynkor-desktop ctl secret set {0}`",
                self.name
            );
        };
        *cache = Some(key.clone());
        Ok(Some(key))
    }
}

fn worker_path() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let p = exe.with_file_name(format!("{WORKER}{}", std::env::consts::EXE_SUFFIX));
    if !p.is_file() {
        anyhow::bail!("speech engine not installed: {}", p.display());
    }
    Ok(p)
}

fn stt_args(cfg: &VoiceConfig, dir: PathBuf) -> Vec<OsString> {
    let t = match cfg.stt.model_type {
        SttModelType::Transducer => "transducer",
        SttModelType::Whisper => "whisper",
    };
    vec![
        "stt".into(),
        "--model-type".into(),
        t.into(),
        "--dir".into(),
        dir.into(),
    ]
}

fn tts_args(cfg: &VoiceConfig, dir: PathBuf) -> Vec<OsString> {
    let t = match cfg.tts.model_type {
        TtsModelType::Piper => "piper",
        TtsModelType::Kokoro => "kokoro",
    };
    let mut a: Vec<OsString> = vec![
        "tts".into(),
        "--model-type".into(),
        t.into(),
        "--dir".into(),
        dir.into(),
    ];
    if let Some(v) = &cfg.tts.voice {
        a.extend(["--voice".into(), v.into()]);
    }
    a
}

/// starts `worker args… --threads N` on each call
fn spawner(worker: PathBuf, args: Vec<OsString>) -> Spawn {
    Arc::new(move || {
        info!(worker = %worker.display(), engine = ?args[0], "starting speech engine");
        Conn::spawn(
            Command::new(&worker)
                .args(&args)
                .args(["--threads", &THREADS.to_string()]),
        )
    })
}

/// the configured dir as is, else the default model, downloaded once
async fn model_dir(
    configured: Option<&Path>,
    spec: &ModelSpec,
    root: &Path,
    status: &watch::Sender<VoiceStatus>,
) -> anyhow::Result<PathBuf> {
    if let Some(d) = configured {
        return Ok(d.to_path_buf());
    }
    ensure_model(spec, root, |p| {
        status.send_replace(VoiceStatus::Preparing(Some(p)));
    })
    .await
}

pub struct LinkAgent {
    pub link: AgentLink,
    pub replies: Arc<watch::Sender<String>>,
}

impl LinkAgent {
    /// answers are not mirrored anywhere
    pub fn new(link: AgentLink) -> LinkAgent {
        LinkAgent {
            link,
            replies: Arc::new(watch::channel(String::new()).0),
        }
    }
}

/// remembers an answer's text for the window
fn note_reply(replies: &watch::Sender<String>, r: &AgentReply) {
    if let AgentReply::Answer(text) = r {
        replies.send_replace(text.clone());
    }
}

#[async_trait::async_trait]
impl Agent for LinkAgent {
    async fn turn(&self, text: &str) -> AgentReply {
        let r = reply_of(self.link.turn(text, TurnSource::Voice).await);
        note_reply(&self.replies, &r);
        r
    }
    async fn typed_turn(&self, text: &str) -> AgentReply {
        let r = reply_of(self.link.turn(text, TurnSource::Ctl).await);
        note_reply(&self.replies, &r);
        r
    }
    async fn resume(&self, goal_id: &str, approve: bool) -> AgentReply {
        let r = reply_of(self.link.resume(goal_id, approve).await);
        note_reply(&self.replies, &r);
        r
    }
}

pub fn reply_of(t: TurnOutcome) -> AgentReply {
    match t {
        TurnOutcome::Answer { text, .. } => AgentReply::Answer(text),
        TurnOutcome::NeedsConfirmation { goal_id, tool } => {
            AgentReply::NeedsConfirmation { goal_id, tool }
        }
        TurnOutcome::Declined { .. } => AgentReply::Declined,
        TurnOutcome::Cancelled { .. } => AgentReply::Cancelled,
        TurnOutcome::Failed { message } => AgentReply::Failed(message),
    }
}

struct PlatformNotifier(Arc<dyn Platform>);

impl Notifier for PlatformNotifier {
    fn notify(&self, title: &str, body: &str) {
        self.0.notify(title, body, title == ERROR_TITLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_key_toggles_once() {
        let t0 = std::time::Instant::now();
        let at = |ms| t0 + std::time::Duration::from_millis(ms);
        let mut last = None;
        assert!(own_press(&mut last, at(0)));
        for ms in [500, 530, 560, 1200, 1230] {
            assert!(!own_press(&mut last, at(ms)), "{ms}");
        }
        assert!(own_press(&mut last, at(2000)));
    }

    #[test]
    fn labels_and_tooltips() {
        assert_eq!(VoiceStatus::Preparing(Some(40)).label(), "downloading 40%");
        // the last download step is followed by a long unpack, not more bytes
        assert_eq!(VoiceStatus::Preparing(Some(100)).label(), "unpacking");
        assert_eq!(
            VoiceStatus::Preparing(Some(100)).tooltip().as_deref(),
            Some("Unpacking voice models")
        );
        assert_eq!(VoiceStatus::Ready(VoicePhase::Idle).label(), "idle");
        assert_eq!(
            VoiceStatus::Ready(VoicePhase::AwaitingConfirmation).label(),
            "awaiting_confirmation"
        );
        assert_eq!(
            VoiceStatus::Unavailable("x".into()).label(),
            "unavailable: x"
        );
        assert_eq!(VoiceStatus::Ready(VoicePhase::Idle).tooltip(), None);
        assert_eq!(
            VoiceStatus::Ready(VoicePhase::Listening)
                .tooltip()
                .as_deref(),
            Some("Listening…")
        );
    }

    #[test]
    fn worker_arguments_follow_the_config() {
        let mut cfg = VoiceConfig::default();
        cfg.stt.model_type = SttModelType::Whisper;
        cfg.tts.model_type = TtsModelType::Kokoro;
        cfg.tts.voice = Some("sid:3".into());
        let s = |a: Vec<OsString>| a.join(" ".as_ref()).into_string().unwrap();
        assert_eq!(
            s(stt_args(&cfg, "/m/stt".into())),
            "stt --model-type whisper --dir /m/stt"
        );
        assert_eq!(
            s(tts_args(&cfg, "/m/tts".into())),
            "tts --model-type kokoro --dir /m/tts --voice sid:3"
        );
    }

    #[test]
    fn turn_outcomes_map_to_replies() {
        assert_eq!(
            reply_of(TurnOutcome::Answer {
                goal_id: "g".into(),
                text: "hi".into()
            }),
            AgentReply::Answer("hi".into())
        );
        assert_eq!(
            reply_of(TurnOutcome::Declined {
                goal_id: "g".into()
            }),
            AgentReply::Declined
        );
        assert_eq!(
            reply_of(TurnOutcome::Failed {
                message: "m".into()
            }),
            AgentReply::Failed("m".into())
        );
    }
}
