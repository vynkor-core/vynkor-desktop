//! the turn state machine against fake audio, providers and agent.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use voice::{
    split_sentences, Agent, AgentReply, AudioIo, CaptureHandle, Notifier, Pcm, SttProvider,
    SttSession, TtsProvider, VoiceCmd, VoiceLoop, VoiceLoopConfig, VoicePhase,
};

/// 0.5 s at 16 kHz
const HALF_SECOND: usize = 8_000;

#[derive(Default)]
struct FakeAudio {
    /// the next start_capture fails with this
    fail_next: Mutex<Option<String>>,
    /// samples one capture delivers
    mic: Mutex<usize>,
    /// the capture is digital silence instead of a tone
    silent: AtomicBool,
    captures: AtomicUsize,
    /// what the next captures hear, in ms of (loud, quiet); the rest get `mic`
    script: Mutex<VecDeque<(usize, usize)>>,
    played: Mutex<Vec<Pcm>>,
    /// keep "playing" until stop_playback (barge-in tests)
    hold: AtomicBool,
    playing: AtomicBool,
    stops: AtomicUsize,
}

impl AudioIo for FakeAudio {
    fn start_capture(&self) -> anyhow::Result<CaptureHandle> {
        if let Some(e) = self.fail_next.lock().unwrap().take() {
            anyhow::bail!(e);
        }
        self.captures.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some((loud, quiet)) = self.script.lock().unwrap().pop_front() {
            let pcm = (0..16 * (loud + quiet))
                .map(|i| match i / 16 {
                    // the sound of listening and the room come first
                    ms if (500..500 + loud).contains(&ms) => {
                        0.2 * (std::f32::consts::TAU * 200.0 * i as f32 / 16_000.0).sin()
                    }
                    _ => 0.0,
                })
                .collect();
            tx.send(pcm).unwrap();
            return Ok(CaptureHandle::new(rx, move || drop(tx)));
        }
        let n = *self.mic.lock().unwrap();
        let silent = self.silent.load(Ordering::SeqCst);
        let pcm = (0..n)
            .map(|i| {
                if silent {
                    0.0
                } else {
                    0.2 * (std::f32::consts::TAU * 200.0 * i as f32 / 16_000.0).sin()
                }
            })
            .collect();
        tx.send(pcm).unwrap();
        // stop drops the sender: the receiver closes after the queued audio
        Ok(CaptureHandle::new(rx, move || drop(tx)))
    }
    fn play(&self, pcm: Pcm) -> anyhow::Result<()> {
        self.played.lock().unwrap().push(pcm);
        if self.hold.load(Ordering::SeqCst) {
            self.playing.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
    fn stop_playback(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.playing.store(false, Ordering::SeqCst);
    }
    fn playback_idle(&self) -> bool {
        !self.playing.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct FakeStt {
    transcripts: Mutex<VecDeque<String>>,
    fed: Arc<AtomicUsize>,
    warmed: AtomicUsize,
    unloads: AtomicUsize,
}

struct FakeSession {
    text: String,
    fed: Arc<AtomicUsize>,
}

impl SttSession for FakeSession {
    fn feed(&mut self, s: &[f32]) {
        self.fed.fetch_add(s.len(), Ordering::SeqCst);
    }
    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        Ok(self.text)
    }
}

impl SttProvider for FakeStt {
    fn start(&self, _: &str) -> anyhow::Result<Box<dyn SttSession>> {
        let text = self
            .transcripts
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default();
        Ok(Box::new(FakeSession {
            text,
            fed: self.fed.clone(),
        }))
    }
    fn warm(&self) {
        self.warmed.fetch_add(1, Ordering::SeqCst);
    }
    fn unload(&self) {
        self.unloads.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakeTts {
    spoken: Mutex<Vec<String>>,
    warmed: AtomicUsize,
    unloads: AtomicUsize,
}

impl TtsProvider for FakeTts {
    fn synthesize(&self, text: &str, sink: &mut dyn FnMut(Pcm) -> bool) -> anyhow::Result<()> {
        for s in split_sentences(text) {
            self.spoken.lock().unwrap().push(s);
            let go = sink(Pcm {
                sample_rate: 22_050,
                samples: vec![0.0; 10],
            });
            if !go {
                break;
            }
        }
        Ok(())
    }
    fn warm(&self) {
        self.warmed.fetch_add(1, Ordering::SeqCst);
    }
    fn unload(&self) {
        self.unloads.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct FakeAgent {
    replies: Mutex<VecDeque<AgentReply>>,
    turns: Mutex<Vec<String>>,
    typed: Mutex<Vec<String>>,
    resumes: Mutex<Vec<(String, bool)>>,
    prepared: AtomicUsize,
}

#[async_trait::async_trait]
impl Agent for FakeAgent {
    async fn turn(&self, text: &str) -> AgentReply {
        self.turns.lock().unwrap().push(text.into());
        self.next()
    }
    async fn typed_turn(&self, text: &str) -> AgentReply {
        self.typed.lock().unwrap().push(text.into());
        self.next()
    }
    async fn resume(&self, goal_id: &str, approve: bool) -> AgentReply {
        self.resumes.lock().unwrap().push((goal_id.into(), approve));
        self.next()
    }
    fn prepare(&self) {
        self.prepared.fetch_add(1, Ordering::SeqCst);
    }
}

impl FakeAgent {
    fn next(&self) -> AgentReply {
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(AgentReply::Failed("no scripted reply".into()))
    }
}

#[derive(Default)]
struct FakeNotifier {
    seen: Mutex<Vec<(String, String)>>,
}

impl Notifier for FakeNotifier {
    fn notify(&self, title: &str, body: &str) {
        self.seen.lock().unwrap().push((title.into(), body.into()));
    }
}

struct Rig {
    audio: Arc<FakeAudio>,
    stt: Arc<FakeStt>,
    tts: Arc<FakeTts>,
    agent: Arc<FakeAgent>,
    notes: Arc<FakeNotifier>,
    tx: mpsc::Sender<VoiceCmd>,
    phase: watch::Receiver<VoicePhase>,
}

fn rig() -> Rig {
    rig_with(VoiceLoopConfig::default())
}

fn rig_with(cfg: VoiceLoopConfig) -> Rig {
    let audio = Arc::new(FakeAudio::default());
    *audio.mic.lock().unwrap() = HALF_SECOND;
    let stt = Arc::new(FakeStt::default());
    let tts = Arc::new(FakeTts::default());
    let agent = Arc::new(FakeAgent::default());
    let notes = Arc::new(FakeNotifier::default());
    let (tx, phase) = VoiceLoop::spawn(
        audio.clone(),
        stt.clone(),
        tts.clone(),
        agent.clone(),
        notes.clone(),
        cfg,
    );
    Rig {
        audio,
        stt,
        tts,
        agent,
        notes,
        tx,
        phase,
    }
}

impl Rig {
    fn hear(&self, text: &str) {
        self.stt.transcripts.lock().unwrap().push_back(text.into());
    }
    fn reply(&self, r: AgentReply) {
        self.agent.replies.lock().unwrap().push_back(r);
    }
    async fn wait(&mut self, p: VoicePhase) {
        let ok = tokio::time::timeout(Duration::from_secs(5), self.phase.wait_for(|x| *x == p))
            .await
            .is_ok();
        assert!(
            ok,
            "phase never became {p:?}, is {:?}",
            *self.phase.borrow()
        );
    }
    /// press, release, and wait for the turn to settle into `end`
    async fn talk(&mut self, end: VoicePhase) {
        self.tx.send(VoiceCmd::PttStart).await.unwrap();
        self.wait(VoicePhase::Listening).await;
        self.tx.send(VoiceCmd::PttStop).await.unwrap();
        self.wait(end).await;
    }
    fn spoken(&self) -> Vec<String> {
        self.tts.spoken.lock().unwrap().clone()
    }
    fn notes(&self) -> Vec<(String, String)> {
        self.notes.seen.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn ptt_cycle_speaks_answer() {
    let mut r = rig();
    r.hear("какая погода");
    r.reply(AgentReply::Answer("Солнечно. Плюс десять.".into()));
    r.talk(VoicePhase::Idle).await;
    assert_eq!(*r.agent.turns.lock().unwrap(), vec!["какая погода"]);
    assert_eq!(r.stt.fed.load(Ordering::SeqCst), HALF_SECOND);
    assert_eq!(r.spoken(), vec!["Солнечно.", "Плюс десять."]);
    assert_eq!(r.audio.played.lock().unwrap().len(), 2);
}

/// a microphone that heard a name: `pcm` comes after the hand-over, then quiet
fn woken_mic(pcm: Vec<f32>) -> CaptureHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    for c in pcm.chunks(1_600) {
        tx.send(c.to_vec()).unwrap();
    }
    CaptureHandle::new(rx, move || drop(tx))
}

fn tone(ms: usize) -> Vec<f32> {
    (0..16 * ms)
        .map(|i| 0.2 * (std::f32::consts::TAU * 200.0 * i as f32 / 16_000.0).sin())
        .collect()
}

#[tokio::test]
async fn a_request_in_one_breath_with_the_name_is_answered() {
    let mut r = rig();
    // else the phase may pass before a busy machine sees it
    r.audio.hold.store(true, Ordering::SeqCst);
    r.hear("привет");
    r.reply(AgentReply::Answer("Привет.".into()));
    // the word was over before the name was recognised
    let before = [vec![0.0; 16 * 100], tone(400)].concat();
    let mic = woken_mic(vec![0.0; 16 * 2_000]);
    r.tx.send(VoiceCmd::Wake { mic, before }).await.unwrap();
    r.wait(VoicePhase::Speaking).await;
    assert_eq!(*r.agent.turns.lock().unwrap(), vec!["привет"]);
}

#[tokio::test]
async fn the_sound_of_listening_is_not_a_request() {
    let mut r = rig();
    // else the phase may pass before a busy machine sees it
    r.audio.hold.store(true, Ordering::SeqCst);
    // the beep, then the person thinks for three seconds, then talks
    let pcm = [
        tone(300),
        vec![0.0; 16 * 3_000],
        tone(600),
        vec![0.0; 16 * 2_000],
    ];
    let all: usize = pcm.iter().map(Vec::len).sum();
    r.hear("включи свет");
    r.reply(AgentReply::Answer("Готово.".into()));
    let mic = woken_mic(pcm.concat());
    let before = vec![0.0; 16 * 200];
    r.tx.send(VoiceCmd::Wake { mic, before }).await.unwrap();
    r.wait(VoicePhase::Speaking).await;
    assert_eq!(*r.agent.turns.lock().unwrap(), vec!["включи свет"]);
    assert_eq!(r.stt.fed.load(Ordering::SeqCst), all + 16 * 200);
}

#[tokio::test]
async fn the_engines_load_while_the_person_talks() {
    let mut r = rig();
    let mic = woken_mic(vec![0.0; 16 * 9_000]);
    let before = Vec::new();
    r.tx.send(VoiceCmd::Wake { mic, before }).await.unwrap();
    let left_idle = tokio::time::timeout(Duration::from_secs(5), r.phase.changed());
    left_idle.await.unwrap().unwrap();
    r.wait(VoicePhase::Idle).await;
    // nothing was said, so nothing else has called them
    for _ in 0..50 {
        if r.stt.warmed.load(Ordering::SeqCst) + r.tts.warmed.load(Ordering::SeqCst) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(r.stt.warmed.load(Ordering::SeqCst), 1);
    assert_eq!(r.tts.warmed.load(Ordering::SeqCst), 1);
    assert_eq!(r.agent.prepared.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_name_and_then_silence_ends_quietly() {
    let mut r = rig();
    let mic = woken_mic(vec![0.0; 16 * 9_000]);
    let before = Vec::new();
    r.tx.send(VoiceCmd::Wake { mic, before }).await.unwrap();
    // all the sound is there at once: the listening may be over before anyone looks
    let left_idle = tokio::time::timeout(Duration::from_secs(5), r.phase.changed());
    left_idle.await.unwrap().unwrap();
    r.wait(VoicePhase::Idle).await;
    assert!(r.agent.turns.lock().unwrap().is_empty());
    assert!(r.notes().is_empty());
}

#[tokio::test]
async fn empty_transcript_skips_turn() {
    let mut r = rig();
    // a tap: 0.1 s of audio, below min_audio
    *r.audio.mic.lock().unwrap() = 1_600;
    r.talk(VoicePhase::Idle).await;
    // skipped before stt: the recognizer never sees it
    assert_eq!(r.stt.fed.load(Ordering::SeqCst), 0);
    // enough audio, but nothing recognised
    *r.audio.mic.lock().unwrap() = HALF_SECOND;
    r.hear("  ");
    r.talk(VoicePhase::Idle).await;
    assert!(r.agent.turns.lock().unwrap().is_empty());
    assert!(r.spoken().is_empty(), "no speech: {:?}", r.spoken());
    // once per 60 s, not per miss
    assert_eq!(
        r.notes(),
        vec![("Vynkor".to_string(), "Didn't catch that".to_string())]
    );
}

#[tokio::test]
async fn silent_capture_skips_stt_and_turn() {
    let mut r = rig();
    r.audio.silent.store(true, Ordering::SeqCst);
    *r.audio.mic.lock().unwrap() = 16_000;
    // the transcript would be garbage if stt ran
    r.hear("thank you for watching");
    r.talk(VoicePhase::Idle).await;
    assert_eq!(r.stt.fed.load(Ordering::SeqCst), 0, "stt must not run");
    assert!(r.agent.turns.lock().unwrap().is_empty());
    assert!(r.spoken().is_empty());
}

#[tokio::test]
async fn gate_can_be_turned_off() {
    let mut r = rig_with(VoiceLoopConfig {
        vad: false,
        ..VoiceLoopConfig::default()
    });
    r.audio.silent.store(true, Ordering::SeqCst);
    *r.audio.mic.lock().unwrap() = 16_000;
    r.hear("hello");
    r.talk(VoicePhase::Idle).await;
    assert_eq!(*r.agent.turns.lock().unwrap(), vec!["hello"]);
}

#[tokio::test]
async fn confirmation_by_voice_yes_resumes() {
    let mut r = rig();
    r.hear("открой файрфокс");
    r.reply(AgentReply::NeedsConfirmation {
        goal_id: "g1".into(),
        tool: "open_app".into(),
    });
    r.talk(VoicePhase::AwaitingConfirmation).await;
    assert_eq!(
        r.spoken(),
        vec!["Нужно подтверждение: open_app.", "Скажите «да» или «нет»."]
    );
    r.hear("Да.");
    r.reply(AgentReply::Answer("Открыл.".into()));
    r.talk(VoicePhase::Idle).await;
    assert_eq!(*r.agent.resumes.lock().unwrap(), vec![("g1".into(), true)]);
    assert_eq!(r.agent.turns.lock().unwrap().len(), 1);
    assert_eq!(r.spoken().last().unwrap(), "Открыл.");
}

#[tokio::test]
async fn unclear_confirmation_reprompts_once_then_declines() {
    let mut r = rig();
    r.hear("открой файрфокс");
    r.reply(AgentReply::NeedsConfirmation {
        goal_id: "g1".into(),
        tool: "open_app".into(),
    });
    r.talk(VoicePhase::AwaitingConfirmation).await;
    r.hear("может быть");
    r.talk(VoicePhase::AwaitingConfirmation).await;
    // asked twice, nothing resumed yet
    assert_eq!(
        r.spoken()
            .iter()
            .filter(|s| s.starts_with("Нужно подтверждение"))
            .count(),
        2
    );
    assert!(r.agent.resumes.lock().unwrap().is_empty());
    r.hear("ну не знаю");
    r.reply(AgentReply::Declined);
    r.talk(VoicePhase::Idle).await;
    assert_eq!(*r.agent.resumes.lock().unwrap(), vec![("g1".into(), false)]);
    assert_eq!(r.spoken().last().unwrap(), "Хорошо, отменено.");
}

#[tokio::test]
async fn failed_turn_is_spoken_and_notified() {
    let mut r = rig();
    r.hear("какая погода");
    r.reply(AgentReply::Failed("host not connected".into()));
    r.talk(VoicePhase::Idle).await;
    assert_eq!(r.spoken(), vec!["Не получилось: host not connected"]);
    assert_eq!(
        r.notes(),
        vec![(
            "Vynkor: error".to_string(),
            "That didn't work: host not connected".to_string()
        )]
    );
}

#[tokio::test]
async fn mic_error_is_reported_not_silent() {
    let mut r = rig();
    *r.audio.fail_next.lock().unwrap() = Some("device busy".into());
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    // wait_for may see Idle before the failing start: settle on the speech
    tokio::time::timeout(Duration::from_secs(5), async {
        while r.spoken().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    r.wait(VoicePhase::Idle).await;
    assert_eq!(
        r.spoken(),
        vec!["Не получилось: микрофон недоступен (device busy)"]
    );
    assert_eq!(
        r.notes(),
        vec![(
            "Vynkor: error".to_string(),
            "That didn't work: microphone unavailable (device busy)".to_string()
        )]
    );
    // still usable
    r.hear("какая погода");
    r.reply(AgentReply::Answer("Ясно.".into()));
    r.talk(VoicePhase::Idle).await;
    assert_eq!(r.spoken().last().unwrap(), "Ясно.");
}

#[tokio::test]
async fn start_during_playback_barges_in() {
    let mut r = rig();
    r.audio.hold.store(true, Ordering::SeqCst);
    r.hear("расскажи сказку");
    r.reply(AgentReply::Answer("Раз. Два. Три.".into()));
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.wait(VoicePhase::Listening).await;
    r.tx.send(VoiceCmd::PttStop).await.unwrap();
    r.wait(VoicePhase::Speaking).await;
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.wait(VoicePhase::Listening).await;
    assert_eq!(r.audio.stops.load(Ordering::SeqCst), 1);
    assert!(r.audio.playback_idle());
    assert_eq!(r.audio.captures.load(Ordering::SeqCst), 2);
    // the cut-off turn queues nothing after the barge-in
    let played = r.audio.played.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(r.audio.played.lock().unwrap().len(), played);
    // and the new capture is a normal turn
    r.audio.hold.store(false, Ordering::SeqCst);
    r.hear("стоп");
    r.reply(AgentReply::Answer("Хорошо.".into()));
    r.tx.send(VoiceCmd::PttStop).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    assert_eq!(r.agent.turns.lock().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn idle_unload_drops_models() {
    let mut r = rig();
    r.hear("какая погода");
    r.reply(AgentReply::Answer("Ясно.".into()));
    r.talk(VoicePhase::Idle).await;
    tokio::time::sleep(Duration::from_secs(299)).await;
    assert_eq!(r.stt.unloads.load(Ordering::SeqCst), 0);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(r.stt.unloads.load(Ordering::SeqCst), 1);
    assert_eq!(r.tts.unloads.load(Ordering::SeqCst), 1);
    // nothing more while idle
    tokio::time::sleep(Duration::from_secs(900)).await;
    assert_eq!(r.stt.unloads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ctl_say_with_speak_plays_answer() {
    let mut r = rig();
    r.reply(AgentReply::Answer("Привет.".into()));
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::Say {
        text: "привет".into(),
        speak: true,
        reply: tx,
    })
    .await
    .unwrap();
    assert_eq!(rx.await.unwrap(), AgentReply::Answer("Привет.".into()));
    r.wait(VoicePhase::Idle).await;
    assert_eq!(r.spoken(), vec!["Привет."]);

    r.reply(AgentReply::Answer("Тихо.".into()));
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::Say {
        text: "без звука".into(),
        speak: false,
        reply: tx,
    })
    .await
    .unwrap();
    assert_eq!(rx.await.unwrap(), AgentReply::Answer("Тихо.".into()));
    r.wait(VoicePhase::Idle).await;
    assert_eq!(r.spoken(), vec!["Привет."], "--no-speak stays silent");
}

#[tokio::test]
async fn ctl_confirm_resumes_pending() {
    let mut r = rig();
    r.hear("удали файл");
    r.reply(AgentReply::NeedsConfirmation {
        goal_id: "g7".into(),
        tool: "fs_delete".into(),
    });
    r.talk(VoicePhase::AwaitingConfirmation).await;
    r.reply(AgentReply::Declined);
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::PendingApproval(tx)).await.unwrap();
    assert_eq!(
        rx.await.unwrap(),
        Some(AgentReply::NeedsConfirmation {
            goal_id: "g7".into(),
            tool: "fs_delete".into()
        })
    );
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::Confirm {
        expected: Some("g6".into()),
        approve: true,
        reply: tx,
    })
    .await
    .unwrap();
    assert!(matches!(rx.await.unwrap(), AgentReply::Failed(_)));
    assert!(r.agent.resumes.lock().unwrap().is_empty());
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::Confirm {
        expected: Some("g7".into()),
        approve: false,
        reply: tx,
    })
    .await
    .unwrap();
    assert_eq!(rx.await.unwrap(), AgentReply::Declined);
    r.wait(VoicePhase::Idle).await;
    assert_eq!(*r.agent.resumes.lock().unwrap(), vec![("g7".into(), false)]);
    // nothing pending any more
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::Confirm {
        expected: None,
        approve: true,
        reply: tx,
    })
    .await
    .unwrap();
    assert_eq!(
        rx.await.unwrap(),
        AgentReply::Failed("nothing to confirm".into())
    );
    // refused up front: no turn, so nothing spoken or notified
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(r.spoken().last().unwrap(), "Хорошо, отменено.");
    assert!(r.notes().is_empty(), "{:?}", r.notes());
}

#[tokio::test]
async fn ctl_say_is_a_typed_turn() {
    let r = rig();
    r.reply(AgentReply::Answer("ok.".into()));
    let (tx, rx) = oneshot::channel();
    r.tx.send(VoiceCmd::Say {
        text: "typed".into(),
        speak: false,
        reply: tx,
    })
    .await
    .unwrap();
    rx.await.unwrap();
    assert_eq!(*r.agent.typed.lock().unwrap(), vec!["typed"]);
    assert!(r.agent.turns.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancel_recording_discards_capture() {
    let mut r = rig();
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.wait(VoicePhase::Listening).await;
    r.tx.send(VoiceCmd::PttCancel).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    r.tx.send(VoiceCmd::PttStop).await.unwrap();
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.wait(VoicePhase::Listening).await;
    r.tx.send(VoiceCmd::PttCancel).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    assert!(r.spoken().is_empty());
    assert!(r.notes().is_empty());
}

#[tokio::test]
async fn cancel_while_speaking_hushes_it_and_ends_the_talk() {
    let mut r = rig();
    r.audio.hold.store(true, Ordering::SeqCst);
    r.audio.script.lock().unwrap().push_back((800, 2500));
    r.hear("tell me a story");
    r.reply(AgentReply::Answer("One. Two. Three.".into()));
    tap(&r).await;
    r.wait(VoicePhase::Speaking).await;
    r.tx.send(VoiceCmd::PttCancel).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    assert_eq!(r.audio.stops.load(Ordering::SeqCst), 1);
    let played = r.audio.played.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(r.audio.played.lock().unwrap().len(), played);
    assert_eq!(*r.phase.borrow(), VoicePhase::Idle);
    assert_eq!(r.audio.captures.load(Ordering::SeqCst), 1);
}

/// one tap, then nothing is pressed any more
async fn tap(r: &Rig) {
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.tx.send(VoiceCmd::HandsFree).await.unwrap();
}

#[tokio::test]
async fn a_tap_sends_the_phrase_after_a_pause_and_listens_again() {
    let mut r = rig();
    // a question, another one, and then silence
    r.audio
        .script
        .lock()
        .unwrap()
        .extend([(1000, 2500), (800, 2500), (0, 9000)]);
    r.hear("one");
    r.hear("two");
    r.reply(AgentReply::Answer("First.".into()));
    r.reply(AgentReply::Answer("Second.".into()));
    tap(&r).await;
    let spoken = async {
        while r.spoken().len() < 2 || *r.phase.borrow() != VoicePhase::Idle {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), spoken)
        .await
        .expect("the talk went on and ended by itself");
    assert_eq!(*r.agent.turns.lock().unwrap(), ["one", "two"]);
    assert_eq!(r.audio.captures.load(Ordering::SeqCst), 3);
    assert!(r.notes().is_empty(), "silence is no error: {:?}", r.notes());
    // the talk is over: a new press starts another one
    r.wait(VoicePhase::Idle).await;
}

#[tokio::test]
async fn a_held_key_is_not_cut_off_and_does_not_listen_again() {
    let mut r = rig();
    r.audio.script.lock().unwrap().push_back((800, 5000));
    r.hear("one");
    r.reply(AgentReply::Answer("First.".into()));
    r.tx.send(VoiceCmd::PttStart).await.unwrap();
    r.wait(VoicePhase::Listening).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*r.phase.borrow(), VoicePhase::Listening);
    r.tx.send(VoiceCmd::PttStop).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    assert_eq!(r.audio.captures.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn without_auto_stop_a_tap_waits_for_the_next_press() {
    let mut r = rig_with(VoiceLoopConfig {
        auto_stop: None,
        ..Default::default()
    });
    r.audio.script.lock().unwrap().push_back((800, 5000));
    r.hear("one");
    r.reply(AgentReply::Answer("First.".into()));
    tap(&r).await;
    r.wait(VoicePhase::Listening).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*r.phase.borrow(), VoicePhase::Listening);
    r.tx.send(VoiceCmd::PttStop).await.unwrap();
    r.wait(VoicePhase::Idle).await;
    assert_eq!(r.audio.captures.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_confirmation_can_be_answered_by_voice_with_no_press() {
    let mut r = rig();
    r.audio
        .script
        .lock()
        .unwrap()
        .extend([(1000, 2500), (400, 2500), (0, 9000)]);
    r.hear("delete the note");
    r.hear("да");
    r.reply(AgentReply::NeedsConfirmation {
        goal_id: "g#1".into(),
        tool: "note_delete".into(),
    });
    r.reply(AgentReply::Answer("Done.".into()));
    tap(&r).await;
    let done = async {
        while r.spoken().last().map(String::as_str) != Some("Done.") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), done)
        .await
        .unwrap();
    assert_eq!(
        *r.agent.resumes.lock().unwrap(),
        [("g#1".to_string(), true)]
    );
    r.wait(VoicePhase::Idle).await;
}
