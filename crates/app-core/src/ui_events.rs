//! what the window sees: the hub that fans `Event`s out to `Subscribe`
//! connections, the audio levels for the circle, and the saved window state.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ipc_local::Event;
use serde_json::Value;
use tokio::sync::{broadcast, watch};

use crate::config::AppRole;
use crate::status::{AppState, Health};
use crate::voice::{VoiceHandle, VoiceStatus};

/// where the setup wizard stands, as the window needs to know it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupState {
    pub first_run: bool,
    /// `role|pair|ai|test|done`
    pub onboarding: String,
    /// `desktop.local.yaml` is there but unusable: the app runs without it
    pub local_error: Option<String>,
}

impl Default for SetupState {
    fn default() -> Self {
        SetupState {
            first_run: false,
            onboarding: "done".into(),
            local_error: None,
        }
    }
}

/// a slow subscriber loses the oldest events (`Lagged`); the newest state wins
const CAPACITY: usize = 16;
/// ~30 frames per second
pub const LEVELS_TICK: Duration = Duration::from_millis(33);

pub struct UiHub {
    tx: broadcast::Sender<Event>,
    /// the latest `Event::State`, sent first to a new subscriber
    state: Mutex<Option<Event>>,
    ui_state: Mutex<Value>,
    /// how many `Show`s were published; a lagging subscriber compares it with
    /// the ones it has been delivered
    shows: AtomicU64,
}

impl Default for UiHub {
    fn default() -> Self {
        UiHub {
            tx: broadcast::channel(CAPACITY).0,
            state: Mutex::new(None),
            ui_state: Mutex::new(Value::Null),
            shows: AtomicU64::new(0),
        }
    }
}

impl UiHub {
    pub fn new() -> UiHub {
        UiHub::default()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.tx.subscribe()
    }

    pub fn publish(&self, ev: Event) {
        if matches!(ev, Event::State { .. }) {
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(ev.clone());
        }
        if ev == Event::Show {
            self.shows.fetch_add(1, Ordering::SeqCst);
        }
        // no receivers is fine
        let _ = self.tx.send(ev);
    }

    /// the number of `Show`s published so far
    pub fn shows(&self) -> u64 {
        self.shows.load(Ordering::SeqCst)
    }

    pub fn subscribers(&self) -> usize {
        self.tx.receiver_count()
    }

    /// the latest state, if one was published
    pub fn current(&self) -> Option<Event> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn ui_state(&self) -> Value {
        self.ui_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_ui_state(&self, v: Value) {
        *self.ui_state.lock().unwrap_or_else(|e| e.into_inner()) = v;
    }
}

/// what `OpenWindow` does
#[async_trait::async_trait]
pub trait WindowOpener: Send + Sync {
    async fn open(&self, hub: &UiHub) -> anyhow::Result<()>;
}

/// (mic, out, bass), each 0..=1
pub trait LevelSource: Send + Sync {
    fn levels(&self) -> (f32, f32, f32);
}

impl LevelSource for VoiceHandle {
    fn levels(&self) -> (f32, f32, f32) {
        self.meter().levels()
    }
}

/// publishes `Levels` ~30 times a second, and only while someone listens:
/// without a window nothing is polled
pub async fn run_levels(hub: Arc<UiHub>, source: Arc<dyn LevelSource>) {
    let mut tick = tokio::time::interval(LEVELS_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if hub.subscribers() == 0 {
            continue;
        }
        let (mic, out, bass) = source.levels();
        hub.publish(Event::Levels { mic, out, bass });
    }
}

pub fn state_event(
    s: &AppState,
    voice: &VoiceStatus,
    last_reply: &str,
    setup: &SetupState,
) -> Event {
    Event::State {
        role: match s.role {
            AppRole::Host => "host",
            AppRole::Client => "client",
        }
        .into(),
        health: match s.health {
            Health::Ok => "ok",
            Health::Connecting => "connecting",
            Health::Down => "down",
        }
        .into(),
        title: s.title.clone(),
        body: s.body.clone(),
        listening: *voice == VoiceStatus::Ready(voice::VoicePhase::Listening),
        voice: voice.label(),
        last_reply: last_reply.into(),
        host: s.host.clone(),
        diagnosis: {
            // only a link that is not up has something to explain
            let link = if s.health == Health::Ok || s.role == AppRole::Host {
                String::new()
            } else {
                s.summary()
            };
            match &setup.local_error {
                Some(e) if link.is_empty() => e.clone(),
                Some(e) => format!("{e}\n{link}"),
                None => link,
            }
        },
        first_run: setup.first_run,
        onboarding: setup.onboarding.clone(),
    }
}

async fn changed<T>(rx: &mut watch::Receiver<T>) {
    if rx.changed().await.is_err() {
        // the sender is gone: this source never changes again
        std::future::pending::<()>().await;
    }
}

/// publishes `Event::State` whenever the app state, the voice status or the
/// last reply changes
pub async fn run_state(
    hub: Arc<UiHub>,
    mut state: watch::Receiver<AppState>,
    mut voice: watch::Receiver<VoiceStatus>,
    mut reply: watch::Receiver<String>,
    mut setup: watch::Receiver<SetupState>,
) {
    loop {
        let ev = state_event(
            &state.borrow_and_update(),
            &voice.borrow_and_update(),
            &reply.borrow_and_update(),
            &setup.borrow_and_update(),
        );
        hub.publish(ev);
        tokio::select! {
            _ = changed(&mut state) => {}
            _ = changed(&mut voice) => {}
            _ = changed(&mut reply) => {}
            _ = changed(&mut setup) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(AtomicUsize);
    impl LevelSource for Counting {
        fn levels(&self) -> (f32, f32, f32) {
            self.0.fetch_add(1, Ordering::SeqCst);
            (0.1, 0.2, 0.3)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn levels_not_polled_without_subscribers() {
        let hub = Arc::new(UiHub::new());
        let src = Arc::new(Counting(AtomicUsize::new(0)));
        tokio::spawn(run_levels(hub.clone(), src.clone()));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(src.0.load(Ordering::SeqCst), 0);

        let rx = hub.subscribe();
        tokio::time::sleep(Duration::from_secs(1)).await;
        let polled = src.0.load(Ordering::SeqCst);
        assert!((25..=35).contains(&polled), "{polled} polls in a second");

        // the subscriber leaves: polling stops
        drop(rx);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let after = src.0.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(src.0.load(Ordering::SeqCst), after);
    }

    #[test]
    fn state_event_carries_host_and_diagnosis() {
        use vynkor::bridge::{BridgeFailure, BridgeStatus};
        let facts = crate::status::LocalFacts { tailscale_up: true };
        let down = crate::status::diagnose(
            AppRole::Client,
            &BridgeStatus::Failed {
                kind: BridgeFailure::Unreachable,
                detail: String::new(),
                retry_in: Duration::from_secs(1),
            },
            "10.0.0.5:7777",
            &facts,
        );
        let ev = state_event(
            &down,
            &VoiceStatus::Unavailable("x".into()),
            "",
            &SetupState::default(),
        );
        let Event::State {
            host, diagnosis, ..
        } = ev
        else {
            panic!("not a state")
        };
        assert_eq!(host, "10.0.0.5:7777");
        assert!(diagnosis.contains("Host unreachable"), "{diagnosis}");
        // a healthy link has nothing to diagnose
        let up = crate::status::diagnose(
            AppRole::Client,
            &BridgeStatus::Connected {
                transport: vynkor::bridge::TransportKind::Direct,
            },
            "10.0.0.5:7777",
            &facts,
        );
        let Event::State { diagnosis, .. } = state_event(
            &up,
            &VoiceStatus::Unavailable("x".into()),
            "",
            &SetupState::default(),
        ) else {
            panic!()
        };
        assert!(diagnosis.is_empty());
    }

    #[test]
    fn ui_state_round_trips() {
        let hub = UiHub::new();
        assert_eq!(hub.ui_state(), Value::Null);
        hub.set_ui_state(serde_json::json!({"screen": "chats"}));
        assert_eq!(hub.ui_state()["screen"], "chats");
    }

    #[test]
    fn newest_state_is_kept_for_late_subscribers() {
        let hub = UiHub::new();
        assert!(hub.current().is_none());
        let ev = |t: &str| Event::State {
            role: "host".into(),
            health: "ok".into(),
            title: t.into(),
            body: String::new(),
            listening: false,
            voice: "idle".into(),
            last_reply: String::new(),
            host: String::new(),
            diagnosis: String::new(),
            first_run: false,
            onboarding: "done".into(),
        };
        hub.publish(ev("a"));
        hub.publish(Event::Show);
        hub.publish(ev("b"));
        assert_eq!(hub.current(), Some(ev("b")));
    }
}
