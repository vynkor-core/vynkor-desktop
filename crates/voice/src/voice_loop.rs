//! the turn state machine: push-to-talk -> stt -> agent -> tts -> speaker.
//! One loop task owns the state; each turn runs as its own task and reports
//! back by id, so a barged-in turn can never touch the state again.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{info, warn};

use crate::audio::{AudioIo, CaptureHandle};
use crate::pcm::STT_RATE;
use crate::provider::{SttProvider, TtsProvider};
use crate::vad::{has_speech, Endpoint, Heard, VadConfig};

#[async_trait::async_trait]
pub trait Agent: Send + Sync {
    async fn turn(&self, text: &str) -> AgentReply;
    /// a turn typed through ctl rather than spoken; same conversation, other source
    async fn typed_turn(&self, text: &str) -> AgentReply {
        self.turn(text).await
    }
    async fn resume(&self, goal_id: &str, approve: bool) -> AgentReply;
    /// the person has started to talk: get ready, without making anyone wait
    fn prepare(&self) {}
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentReply {
    Answer(String),
    NeedsConfirmation {
        goal_id: String,
        tool: String,
    },
    Declined,
    /// stopped by the user (`goal_cancel`); nothing to say
    Cancelled,
    Failed(String),
}

pub enum VoiceCmd {
    PttStart,
    PttStop,
    PttCancel,
    /// the key was tapped, not held: the capture ends by itself after a pause, and once
    /// the answer is out the loop listens again
    HandsFree,
    /// the person called an assistant by name: go on with the microphone that heard it.
    /// `before` is what was said after the name so far. Ignored when something is going on
    Wake {
        mic: CaptureHandle,
        before: Vec<f32>,
    },
    /// a typed turn (ctl); `speak` also reads the answer out
    Say {
        text: String,
        speak: bool,
        reply: oneshot::Sender<AgentReply>,
    },
    PendingApproval(oneshot::Sender<Option<AgentReply>>),
    /// Voice UI supplies the exact step it displayed. CLI can answer the current one.
    Confirm {
        expected: Option<String>,
        approve: bool,
        reply: oneshot::Sender<AgentReply>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePhase {
    Idle,
    Listening,
    Thinking,
    Speaking,
    AwaitingConfirmation,
}

pub trait Notifier: Send + Sync {
    fn notify(&self, title: &str, body: &str);
}

#[derive(Debug, Clone)]
pub struct VoiceLoopConfig {
    /// stt language; also picks the language of the spoken prompts
    pub language: String,
    /// shorter captures are treated as an accidental tap
    pub min_audio: Duration,
    /// skip stt when the capture holds no speech (silence, noise, a stray click)
    pub vad: bool,
    /// minimum voiced time for the capture to count as speech
    pub vad_min_speech: Duration,
    /// models are dropped after this long without a turn
    pub idle_unload: Duration,
    /// the pause that ends a phrase nobody holds a key for; None: a second press does
    pub auto_stop: Option<Duration>,
    /// listen again after an answer, so that a talk needs one press (with `auto_stop`)
    pub conversation: bool,
}

impl Default for VoiceLoopConfig {
    fn default() -> Self {
        VoiceLoopConfig {
            language: "ru".into(),
            min_audio: Duration::from_millis(300),
            vad: true,
            vad_min_speech: VadConfig::default().min_speech,
            idle_unload: Duration::from_secs(300),
            auto_stop: Some(Duration::from_millis(1200)),
            conversation: true,
        }
    }
}

pub const ERROR_TITLE: &str = "Vynkor: error";
pub const UNHEARD: &str = "Didn't catch that";
/// at most one "didn't catch that" popup per this window
const UNHEARD_EVERY: Duration = Duration::from_secs(60);
const PLAYBACK_POLL: Duration = Duration::from_millis(50);
/// how long a capture nobody holds a key for waits for the first word
const NO_SPEECH: Duration = Duration::from_secs(8);
/// ends a phrase after a name when taps do not end by themselves
const WAKE_PAUSE: Duration = Duration::from_millis(1200);
/// no capture is longer than this
const MAX_CAPTURE: Duration = Duration::from_secs(60);
/// the sound of listening, and the end of the answer when it listens again, are in the
/// room at first: not a word of the person's
const ECHO: usize = STT_RATE as usize * 4 / 10;

pub struct VoiceLoop;

impl VoiceLoop {
    pub fn spawn(
        audio: Arc<dyn AudioIo>,
        stt: Arc<dyn SttProvider>,
        tts: Arc<dyn TtsProvider>,
        agent: Arc<dyn Agent>,
        notifier: Arc<dyn Notifier>,
        cfg: VoiceLoopConfig,
    ) -> (mpsc::Sender<VoiceCmd>, watch::Receiver<VoicePhase>) {
        let (tx, rx) = mpsc::channel(16);
        let (phase_tx, phase_rx) = watch::channel(VoicePhase::Idle);
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let deps = Arc::new(Deps {
            phrases: Phrases::for_language(&cfg.language),
            audio,
            stt,
            tts,
            agent,
            notifier,
            cfg,
        });
        let state = State {
            deps,
            phase: phase_tx,
            capture: None,
            turn: None,
            next_id: 0,
            pending: None,
            last_unheard: None,
            unload_at: None,
            listen_until: None,
            ev_tx,
        };
        tokio::spawn(state.run(rx, ev_rx));
        (tx, phase_rx)
    }
}

struct Deps {
    audio: Arc<dyn AudioIo>,
    stt: Arc<dyn SttProvider>,
    tts: Arc<dyn TtsProvider>,
    agent: Arc<dyn Agent>,
    notifier: Arc<dyn Notifier>,
    cfg: VoiceLoopConfig,
    phrases: Phrases,
}

/// a confirmation the agent is waiting for
#[derive(Debug, Clone)]
struct Pending {
    goal_id: String,
    tool: String,
    /// the prompt was already repeated once after an unclear answer
    reprompted: bool,
}

struct Capture {
    handle: CaptureHandle,
    samples: Vec<f32>,
    /// set for a tapped capture: it listens for the end of the phrase
    end: Option<Endpoint>,
    /// tapped rather than held, whether or not it ends by itself
    tapped: bool,
    /// the loop started it after an answer: silence is a fine reply
    follow_up: bool,
    /// the endpoint does not listen up to this sample, see [`ECHO`]
    deaf_until: usize,
}

impl Capture {
    fn new(handle: CaptureHandle) -> Self {
        Capture {
            handle,
            samples: Vec::new(),
            end: None,
            tapped: false,
            follow_up: false,
            deaf_until: ECHO,
        }
    }

    /// more audio; true: the phrase is over, or nobody said anything
    fn hear(&mut self, chunk: Vec<f32>) -> bool {
        let from = self
            .deaf_until
            .saturating_sub(self.samples.len())
            .min(chunk.len());
        let done = self.end.as_mut().is_some_and(|e| {
            e.feed(&chunk[from..]);
            match e.heard() {
                Heard::Nothing(t) => t >= NO_SPEECH,
                Heard::Speaking => false,
                Heard::Finished => true,
            }
        });
        self.samples.extend(chunk);
        done
    }

    fn silent(&self) -> bool {
        self.end
            .as_ref()
            .is_some_and(|e| matches!(e.heard(), Heard::Nothing(_)))
    }
}

enum Input {
    Audio(Capture),
    Text(String),
    Confirm(bool),
    /// speak a failure that happened before any turn (no mic)
    Announce(String),
}

struct Turn {
    id: u64,
    task: JoinHandle<()>,
    /// listen again when it is over
    converse: bool,
    /// set under the lock together with stop_playback, so a sentence
    /// synthesized after a barge-in is never queued
    cancelled: Arc<Mutex<bool>>,
}

enum Ev {
    Phase(u64, VoicePhase),
    Pending(Option<Pending>),
    Unheard(u64),
    /// the turn is over; true: it said something the person may want to reply to
    Done(u64, bool),
}

struct State {
    deps: Arc<Deps>,
    phase: watch::Sender<VoicePhase>,
    capture: Option<Capture>,
    turn: Option<Turn>,
    next_id: u64,
    pending: Option<Pending>,
    last_unheard: Option<Instant>,
    unload_at: Option<Instant>,
    listen_until: Option<Instant>,
    ev_tx: mpsc::UnboundedSender<Ev>,
}

impl State {
    async fn run(
        mut self,
        mut cmds: mpsc::Receiver<VoiceCmd>,
        mut evs: mpsc::UnboundedReceiver<Ev>,
    ) {
        loop {
            let unload_at = self.unload_at;
            let listen_until = self.listen_until.filter(|_| self.capture.is_some());
            tokio::select! {
                cmd = cmds.recv() => match cmd {
                    Some(c) => self.on_cmd(c),
                    None => break,
                },
                chunk = next_chunk(&mut self.capture) => match chunk {
                    Some(c) => {
                        if self.capture.as_mut().is_some_and(|cap| cap.hear(c)) {
                            self.stop_listening();
                        }
                    }
                    // the mic went away mid-capture: decode what we have
                    None => {
                        warn!("microphone stream ended while listening");
                        self.stop_listening();
                    }
                },
                Some(ev) = evs.recv() => self.on_ev(ev),
                _ = sleep_until(listen_until) => self.stop_listening(),
                _ = sleep_until(unload_at) => {
                    self.unload_at = None;
                    if self.turn.is_none() && self.capture.is_none() {
                        info!("voice models idle, unloading");
                        self.deps.stt.unload();
                        self.deps.tts.unload();
                        release_freed_memory();
                    }
                }
            }
        }
        if let Some(t) = self.turn.take() {
            t.task.abort();
        }
    }

    fn set_phase(&self, p: VoicePhase) {
        self.phase.send_replace(p);
    }

    fn current(&self) -> VoicePhase {
        *self.phase.borrow()
    }

    fn on_cmd(&mut self, cmd: VoiceCmd) {
        match cmd {
            VoiceCmd::PttStart => self.start_listening(),
            VoiceCmd::PttStop => self.stop_listening(),
            VoiceCmd::PttCancel => {
                if self.capture.take().is_some() {
                    self.rest();
                } else if self.current() == VoicePhase::Speaking {
                    // hushed: it does not listen again either
                    self.barge_in();
                    self.rest();
                }
            }
            VoiceCmd::HandsFree => self.hands_free(),
            VoiceCmd::Wake { mic, before } => self.woken(mic, before),
            VoiceCmd::Say { text, speak, reply } => {
                if self.busy() {
                    let _ = reply.send(AgentReply::Failed(
                        "busy: another turn is in progress".into(),
                    ));
                    return;
                }
                self.begin(Input::Text(text), speak, Some(reply));
            }
            VoiceCmd::PendingApproval(reply) => {
                let _ = reply.send(
                    self.pending
                        .as_ref()
                        .map(|p| AgentReply::NeedsConfirmation {
                            goal_id: p.goal_id.clone(),
                            tool: p.tool.clone(),
                        }),
                );
            }
            VoiceCmd::Confirm {
                expected,
                approve,
                reply,
            } => {
                // a click answers before the voice does
                if self.pending.is_some() {
                    self.capture = None;
                }
                if self.busy() {
                    let _ = reply.send(AgentReply::Failed(
                        "busy: another turn is in progress".into(),
                    ));
                    return;
                }
                if self
                    .pending
                    .as_ref()
                    .is_none_or(|p| expected.as_ref().is_some_and(|id| id != &p.goal_id))
                {
                    let _ = reply.send(AgentReply::Failed("nothing to confirm".into()));
                    return;
                }
                self.begin(Input::Confirm(approve), true, Some(reply));
            }
        }
    }

    fn busy(&self) -> bool {
        self.capture.is_some() || self.turn.is_some()
    }

    /// nothing is going on any more
    fn rest(&mut self) {
        self.unload_at = Some(Instant::now() + self.deps.cfg.idle_unload);
        self.set_phase(if self.pending.is_some() {
            VoicePhase::AwaitingConfirmation
        } else {
            VoicePhase::Idle
        });
    }

    fn endpoint(&self) -> Option<Endpoint> {
        let cfg = &self.deps.cfg;
        cfg.auto_stop
            .map(|pause| Endpoint::new(STT_RATE, pause, cfg.vad_min_speech))
    }

    fn hands_free(&mut self) {
        let end = self.endpoint();
        if let Some(cap) = self.capture.as_mut().filter(|c| !c.tapped) {
            cap.tapped = true;
            cap.end = end;
            // what came in before the key was let go may already hold the whole phrase
            let before = std::mem::take(&mut cap.samples);
            if cap.hear(before) {
                self.stop_listening();
            }
        }
    }

    fn woken(&mut self, mic: CaptureHandle, before: Vec<f32>) {
        let resting = matches!(
            self.current(),
            VoicePhase::Idle | VoicePhase::AwaitingConfirmation
        );
        if self.busy() || !resting {
            return;
        }
        // nobody holds a key, so it has to end by itself whatever the settings say
        let cfg = &self.deps.cfg;
        let mut end = Endpoint::new(
            STT_RATE,
            cfg.auto_stop.unwrap_or(WAKE_PAUSE),
            cfg.vad_min_speech,
        );
        // the sound of listening comes after this, and must not pass for a word
        end.feed(&before);
        self.listen(Capture {
            end: Some(end),
            tapped: true,
            follow_up: true,
            deaf_until: before.len() + ECHO,
            samples: before,
            ..Capture::new(mic)
        });
    }

    fn listen(&mut self, cap: Capture) {
        // the models load and the agent gets ready while the person talks
        self.deps.agent.prepare();
        let (stt, tts) = (self.deps.stt.clone(), self.deps.tts.clone());
        tokio::task::spawn_blocking(move || stt.warm());
        tokio::task::spawn_blocking(move || tts.warm());
        self.unload_at = None;
        self.listen_until = Some(Instant::now() + MAX_CAPTURE);
        self.capture = Some(cap);
        self.set_phase(VoicePhase::Listening);
    }

    /// the answer is out: the person's turn, with no key pressed
    fn listen_again(&mut self) {
        match self.deps.audio.start_capture() {
            Ok(handle) => {
                let end = self.endpoint();
                self.listen(Capture {
                    end,
                    tapped: true,
                    follow_up: true,
                    ..Capture::new(handle)
                });
            }
            Err(e) => {
                warn!(error = %format!("{e:#}"), "microphone unavailable, the talk is over");
                self.rest();
            }
        }
    }

    fn start_listening(&mut self) {
        match self.current() {
            VoicePhase::Listening | VoicePhase::Thinking => return,
            VoicePhase::Speaking => self.barge_in(),
            VoicePhase::Idle | VoicePhase::AwaitingConfirmation => {}
        }
        if self.turn.is_some() {
            // a turn that is not speaking yet (a ctl say): one at a time
            return;
        }
        self.unload_at = None;
        match self.deps.audio.start_capture() {
            Ok(handle) => self.listen(Capture::new(handle)),
            Err(e) => {
                warn!(error = %format!("{e:#}"), "microphone unavailable");
                let msg = self.deps.phrases.mic_unavailable(&format!("{e:#}"));
                self.deps.notifier.notify(
                    ERROR_TITLE,
                    &format!("That didn't work: microphone unavailable ({e:#})"),
                );
                self.begin(Input::Announce(msg), true, None);
            }
        }
    }

    fn stop_listening(&mut self) {
        if let Some(cap) = self.capture.take() {
            if cap.follow_up && cap.silent() {
                info!("nothing more was said, the talk is over");
                self.rest();
                return;
            }
            self.begin(Input::Audio(cap), true, None);
        }
    }

    /// stops the speaking turn; its pending confirmation (already reported) stays
    fn barge_in(&mut self) {
        if let Some(t) = self.turn.take() {
            let mut c = t.cancelled.lock().unwrap_or_else(|e| e.into_inner());
            *c = true;
            self.deps.audio.stop_playback();
            drop(c);
            t.task.abort();
            info!("barge-in: playback stopped");
        }
    }

    fn begin(&mut self, input: Input, speak: bool, reply: Option<oneshot::Sender<AgentReply>>) {
        self.next_id += 1;
        let id = self.next_id;
        self.unload_at = None;
        let cancelled = Arc::new(Mutex::new(false));
        let ctx = TurnCtx {
            id,
            deps: self.deps.clone(),
            ev: self.ev_tx.clone(),
            cancelled: cancelled.clone(),
        };
        let pending = self.pending.clone();
        let cfg = &self.deps.cfg;
        let converse = cfg.conversation
            && cfg.auto_stop.is_some()
            && matches!(&input, Input::Audio(cap) if cap.tapped);
        self.set_phase(match input {
            Input::Announce(_) => VoicePhase::Speaking,
            _ => VoicePhase::Thinking,
        });
        let task = tokio::spawn(async move {
            let said = ctx.run(input, pending, speak, reply).await;
            let _ = ctx.ev.send(Ev::Done(ctx.id, said));
        });
        self.turn = Some(Turn {
            id,
            task,
            converse,
            cancelled,
        });
    }

    fn on_ev(&mut self, ev: Ev) {
        let live = |id: u64, s: &State| s.turn.as_ref().is_some_and(|t| t.id == id);
        match ev {
            Ev::Phase(id, p) if live(id, self) => self.set_phase(p),
            // a barged-in turn may still have asked for a confirmation
            Ev::Pending(p) => self.pending = p,
            Ev::Unheard(id) if live(id, self) => {
                let now = Instant::now();
                if self
                    .last_unheard
                    .is_none_or(|t| now.duration_since(t) >= UNHEARD_EVERY)
                {
                    self.last_unheard = Some(now);
                    self.deps.notifier.notify("Vynkor", UNHEARD);
                }
            }
            Ev::Done(id, said) if live(id, self) => {
                let converse = self.turn.take().is_some_and(|t| t.converse);
                if converse && said {
                    self.listen_again();
                } else {
                    self.rest();
                }
            }
            _ => {}
        }
    }
}

/// glibc keeps freed model memory in its arenas; hand it back to the os,
/// or an unloaded model still counts against RSS
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: malloc_trim only returns free heap pages; no pointers are touched
        unsafe {
            malloc_trim(0);
        }
    }
}

async fn next_chunk(c: &mut Option<Capture>) -> Option<Vec<f32>> {
    match c {
        Some(cap) => cap.handle.chunks.recv().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

struct TurnCtx {
    id: u64,
    deps: Arc<Deps>,
    ev: mpsc::UnboundedSender<Ev>,
    cancelled: Arc<Mutex<bool>>,
}

impl TurnCtx {
    fn send(&self, ev: Ev) {
        let _ = self.ev.send(ev);
    }

    async fn run(
        &self,
        input: Input,
        pending: Option<Pending>,
        speak: bool,
        reply: Option<oneshot::Sender<AgentReply>>,
    ) -> bool {
        let d = &self.deps;
        let answer = match input {
            Input::Announce(text) => {
                self.speak(&text).await;
                return false;
            }
            Input::Text(text) => d.agent.typed_turn(&text).await,
            Input::Confirm(approve) => match &pending {
                Some(p) => d.agent.resume(&p.goal_id, approve).await,
                None => AgentReply::Failed("nothing to confirm".into()),
            },
            Input::Audio(cap) => {
                let Some(text) = self.recognize(cap).await else {
                    return false;
                };
                match pending {
                    Some(p) => match yes_no(&text) {
                        Some(approve) => d.agent.resume(&p.goal_id, approve).await,
                        None if !p.reprompted => {
                            info!(heard = %text, "unclear confirmation, asking again");
                            let prompt = d.phrases.confirm(&p.tool);
                            self.send(Ev::Pending(Some(Pending {
                                reprompted: true,
                                ..p
                            })));
                            self.speak(&prompt).await;
                            return true;
                        }
                        None => {
                            info!(heard = %text, "unclear confirmation again, declining");
                            d.agent.resume(&p.goal_id, false).await
                        }
                    },
                    None => d.agent.turn(&text).await,
                }
            }
        };
        let (say, next) = match &answer {
            AgentReply::Answer(t) => (crate::plain_text(t), None),
            AgentReply::NeedsConfirmation { goal_id, tool } => (
                d.phrases.confirm(tool),
                Some(Pending {
                    goal_id: goal_id.clone(),
                    tool: tool.clone(),
                    reprompted: false,
                }),
            ),
            AgentReply::Declined => (d.phrases.declined().to_string(), None),
            AgentReply::Cancelled => (String::new(), None),
            AgentReply::Failed(m) => {
                warn!(error = %m, "voice turn failed");
                d.notifier
                    .notify(ERROR_TITLE, &format!("That didn't work: {m}"));
                (d.phrases.failed(m), None)
            }
        };
        self.send(Ev::Pending(next));
        let goes_on = !matches!(answer, AgentReply::Cancelled | AgentReply::Failed(_));
        if let Some(r) = reply {
            let _ = r.send(answer);
        }
        if speak && !say.is_empty() {
            if d.tts.speaks() {
                self.speak(&say).await;
            } else {
                // no voice for this language: the answer is read, not heard
                d.notifier.notify("Vynkor", &say);
            }
        }
        goes_on
    }

    /// None: nothing usable was heard (already reported)
    async fn recognize(&self, mut cap: Capture) -> Option<String> {
        let d = &self.deps;
        let follow_up = cap.follow_up;
        let unheard = || {
            // after an answer nobody has to say anything
            if !follow_up {
                self.send(Ev::Unheard(self.id));
            }
        };
        cap.handle.stop();
        while let Some(c) = cap.handle.chunks.recv().await {
            cap.samples.extend(c);
        }
        let heard = Duration::from_secs_f64(cap.samples.len() as f64 / STT_RATE as f64);
        if heard < d.cfg.min_audio {
            info!(?heard, "capture too short, skipping the turn");
            unheard();
            return None;
        }
        if d.cfg.vad
            && !has_speech(
                &cap.samples,
                STT_RATE,
                &VadConfig {
                    min_speech: d.cfg.vad_min_speech,
                },
            )
        {
            info!("no speech detected, skipping STT");
            unheard();
            return None;
        }
        let (stt, lang, samples) = (d.stt.clone(), d.cfg.language.clone(), cap.samples);
        let text = tokio::task::spawn_blocking(move || {
            let mut s = stt.start(&lang)?;
            s.feed(&samples);
            s.finish()
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r);
        match text {
            Ok(t) if t.trim().is_empty() => {
                info!("nothing recognised");
                unheard();
                None
            }
            Ok(t) => {
                info!(transcript = %t, "heard");
                Some(t)
            }
            Err(e) => {
                let m = format!("speech recognition failed ({e:#})");
                warn!(error = %m);
                d.notifier
                    .notify(ERROR_TITLE, &format!("That didn't work: {m}"));
                self.speak(&d.phrases.failed(&m)).await;
                None
            }
        }
    }

    /// synthesizes sentence by sentence and waits for the speaker to drain
    async fn speak(&self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.send(Ev::Phase(self.id, VoicePhase::Speaking));
        let (tts, audio, cancelled, text) = (
            self.deps.tts.clone(),
            self.deps.audio.clone(),
            self.cancelled.clone(),
            text.to_string(),
        );
        let r = tokio::task::spawn_blocking(move || {
            tts.synthesize(&text, &mut |pcm| {
                let c = cancelled.lock().unwrap_or_else(|e| e.into_inner());
                if *c {
                    return false;
                }
                match audio.play(pcm) {
                    Ok(()) => true,
                    Err(e) => {
                        warn!(error = %format!("{e:#}"), "speaker unavailable");
                        false
                    }
                }
            })
        })
        .await;
        match r {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                warn!(error = %format!("{e:#}"), "speech synthesis failed");
                self.deps.notifier.notify(
                    ERROR_TITLE,
                    &format!("That didn't work: speech synthesis failed ({e:#})"),
                );
            }
            Err(e) => warn!(error = %e, "speech synthesis task failed"),
        }
        while !self.deps.audio.playback_idle() {
            tokio::time::sleep(PLAYBACK_POLL).await;
        }
    }
}

/// how the first word says yes or no, in every language on offer: people switch
/// languages mid-talk, and no word here means the opposite in another one
const YES: &[&str] = &[
    "да",
    "ага",
    "разрешаю",
    "yes",
    "yeah",
    "ok",
    "okay",
    "ha",
    "ҳа",
    "xo\u{2bb}p",
    "иә",
    "ия",
    "так",
    "evet",
    "ja",
    "oui",
    "sí",
    "si",
    "sì",
    "sim",
    "tak",
    "はい",
    "ええ",
    "네",
    "예",
];
const NO: &[&str] = &[
    "нет",
    "не",
    "отмена",
    "no",
    "nope",
    "yo\u{2bb}q",
    "yoq",
    "йўқ",
    "жоқ",
    "ні",
    "hayır",
    "nein",
    "non",
    "não",
    "nao",
    "nie",
    "いいえ",
    "아니요",
    "아니",
];
/// these are written without spaces, so only the beginning is compared
const YES_CJK: &[&str] = &["是", "好", "对", "可以", "はい", "네"];
const NO_CJK: &[&str] = &["不", "取消", "否", "没", "いいえ", "だめ", "아니"];

/// first word, lowercased, punctuation stripped. None: neither yes nor no
pub fn yes_no(text: &str) -> Option<bool> {
    let first = text
        .split_whitespace()
        .next()?
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
        // one letter in Uzbek, typed and recognised with any of these
        .replace(['\'', '\u{2018}', '\u{2019}', '`', '\u{2bc}'], "\u{2bb}")
        // İ lowercases to i with a dot above
        .replace('\u{307}', "");
    if NO.contains(&first.as_str()) || NO_CJK.iter().any(|w| first.starts_with(w)) {
        return Some(false);
    }
    if YES.contains(&first.as_str()) || YES_CJK.iter().any(|w| first.starts_with(w)) {
        return Some(true);
    }
    None
}

/// spoken prompts follow the stt language: the voice reads that language.
/// notifications and logs stay English
struct Phrases {
    /// `{}` is the tool
    confirm: &'static str,
    declined: &'static str,
    failed: &'static str,
    mic: &'static str,
}

impl Phrases {
    fn for_language(lang: &str) -> Self {
        let p = |confirm, declined, failed, mic| Phrases {
            confirm,
            declined,
            failed,
            mic,
        };
        match crate::models::base_language(lang).as_str() {
            "ru" => p(
                "Нужно подтверждение: {}. Скажите «да» или «нет».",
                "Хорошо, отменено.",
                "Не получилось",
                "микрофон недоступен",
            ),
            "uz" => p(
                "Tasdiqlash kerak: {}. «Ha» yoki «yo\u{2bb}q» deng.",
                "Yaxshi, bekor qilindi.",
                "Bajarib bo\u{2bb}lmadi",
                "mikrofon ishlamayapti",
            ),
            "kk" => p(
                "Растау керек: {}. «Иә» немесе «жоқ» деңіз.",
                "Жақсы, тоқтатылды.",
                "Орындалмады",
                "микрофон қолжетімсіз",
            ),
            "uk" => p(
                "Потрібне підтвердження: {}. Скажіть «так» або «ні».",
                "Добре, скасовано.",
                "Не вдалося",
                "мікрофон недоступний",
            ),
            "be" => p(
                "Патрэбна пацвярджэнне: {}. Скажыце «так» або «не».",
                "Добра, скасавана.",
                "Не атрымалася",
                "мікрафон недаступны",
            ),
            "tr" => p(
                "Onay gerekiyor: {}. Evet ya da hayır deyin.",
                "Tamam, iptal edildi.",
                "Olmadı",
                "mikrofon kullanılamıyor",
            ),
            "de" => p(
                "Bestätigung nötig: {}. Sagen Sie Ja oder Nein.",
                "In Ordnung, abgebrochen.",
                "Das hat nicht geklappt",
                "Mikrofon nicht verfügbar",
            ),
            "fr" => p(
                "Confirmation nécessaire : {}. Dites oui ou non.",
                "D\u{2019}accord, annulé.",
                "Ça n\u{2019}a pas marché",
                "microphone indisponible",
            ),
            "es" => p(
                "Hace falta confirmar: {}. Diga sí o no.",
                "De acuerdo, cancelado.",
                "No ha funcionado",
                "micrófono no disponible",
            ),
            "it" => p(
                "Serve una conferma: {}. Dica sì o no.",
                "Va bene, annullato.",
                "Non ha funzionato",
                "microfono non disponibile",
            ),
            "pt" => p(
                "É preciso confirmar: {}. Diga sim ou não.",
                "Tudo bem, cancelado.",
                "Não deu certo",
                "microfone indisponível",
            ),
            "pl" => p(
                "Potrzebne potwierdzenie: {}. Powiedz tak lub nie.",
                "Dobrze, anulowano.",
                "Nie udało się",
                "mikrofon niedostępny",
            ),
            "zh" => p(
                "需要确认：{}。请说“是”或“不”。",
                "好的，已取消。",
                "没有成功",
                "麦克风不可用",
            ),
            "ja" => p(
                "確認が必要です：{}。「はい」か「いいえ」で答えてください。",
                "わかりました、取り消しました。",
                "うまくいきませんでした",
                "マイクが使えません",
            ),
            "ko" => p(
                "확인이 필요합니다: {}. 네 또는 아니요라고 말씀해 주세요.",
                "네, 취소했습니다.",
                "실패했습니다",
                "마이크를 사용할 수 없습니다",
            ),
            _ => p(
                "Confirmation needed: {}. Say yes or no.",
                "Okay, cancelled.",
                "That didn't work",
                "microphone unavailable",
            ),
        }
    }

    fn confirm(&self, tool: &str) -> String {
        self.confirm.replace("{}", tool)
    }

    fn declined(&self) -> &'static str {
        self.declined
    }

    fn failed(&self, m: &str) -> String {
        format!("{}: {m}", self.failed)
    }

    fn mic_unavailable(&self, err: &str) -> String {
        format!("{}: {} ({err})", self.failed, self.mic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_no_reads_the_first_word() {
        assert_eq!(yes_no("Да."), Some(true));
        assert_eq!(yes_no("ага, давай"), Some(true));
        assert_eq!(yes_no("Разрешаю"), Some(true));
        assert_eq!(yes_no("yes please"), Some(true));
        assert_eq!(yes_no("Нет!"), Some(false));
        assert_eq!(yes_no("не надо"), Some(false));
        assert_eq!(yes_no("отмена"), Some(false));
        assert_eq!(yes_no("NO"), Some(false));
        assert_eq!(yes_no("может быть"), None);
        assert_eq!(yes_no("  "), None);
        // only the first word counts
        assert_eq!(yes_no("наверное да"), None);
    }

    #[test]
    fn yes_no_in_other_languages() {
        for y in [
            "Ha.",
            "Иә",
            "Так!",
            "Evet",
            "Ja, bitte",
            "Oui",
            "Sí",
            "Sì",
            "Sim",
            "Tak",
        ] {
            assert_eq!(yes_no(y), Some(true), "{y}");
        }
        for n in [
            "Yo'q",
            "Yo\u{2018}q.",
            "Жоқ",
            "Ні",
            "Hayır",
            "Nein",
            "Non",
            "Não",
            "Nie",
        ] {
            assert_eq!(yes_no(n), Some(false), "{n}");
        }
        for (t, want) in [
            ("是的。", true),
            ("不是", false),
            ("好的", true),
            ("取消吧", false),
        ] {
            assert_eq!(yes_no(t), Some(want), "{t}");
        }
        for (t, want) in [
            ("はい、お願いします", true),
            ("いいえ。", false),
            ("네", true),
            ("아니요", false),
        ] {
            assert_eq!(yes_no(t), Some(want), "{t}");
        }
    }

    #[test]
    fn prompts_follow_the_language() {
        assert!(Phrases::for_language("ru").declined().starts_with("Хорошо"));
        assert_eq!(
            Phrases::for_language("ru-RU").confirm("x"),
            "Нужно подтверждение: x. Скажите «да» или «нет»."
        );
        assert!(Phrases::for_language("de").confirm("x").contains("Ja"));
        assert_eq!(Phrases::for_language("en").declined(), "Okay, cancelled.");
    }
}
