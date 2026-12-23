//! push-to-talk: hotkey events -> start/stop listening.
//! hold = talk while held; a short tap toggles (the next press stops).
//! a backend that never sends `Released` therefore behaves as a toggle.

use std::time::{Duration, Instant};

use platform::HotkeyEvent;
use tokio::sync::mpsc;
use tracing::info;
use voice::VoicePhase;

use crate::voice::VoiceHandle;

pub const TAP_THRESHOLD: Duration = Duration::from_millis(300);
pub const MAX_LISTEN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PttAction {
    Start,
    Stop,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Idle,
    /// `held`: the press that started it has not been released yet
    Listening {
        since: Instant,
        held: bool,
    },
}

pub struct PttController {
    tap_threshold: Duration,
    max_listen: Duration,
    state: State,
}

impl PttController {
    pub fn new(tap_threshold: Duration, max_listen: Duration) -> Self {
        PttController {
            tap_threshold,
            max_listen,
            state: State::Idle,
        }
    }

    pub fn listening(&self) -> bool {
        matches!(self.state, State::Listening { .. })
    }

    pub fn on_event(&mut self, now: Instant, ev: HotkeyEvent) -> Option<PttAction> {
        match (self.state, ev) {
            (State::Idle, HotkeyEvent::Pressed) => {
                self.state = State::Listening {
                    since: now,
                    held: true,
                };
                Some(PttAction::Start)
            }
            (State::Idle, HotkeyEvent::Released) => None,
            (State::Listening { since, held: true }, HotkeyEvent::Released) => {
                if now.saturating_duration_since(since) >= self.tap_threshold {
                    self.stop()
                } else {
                    // a tap: keep listening until the next press
                    self.state = State::Listening { since, held: false };
                    None
                }
            }
            // key repeat right after the press
            (State::Listening { since, held: true }, HotkeyEvent::Pressed)
                if now.saturating_duration_since(since) < self.tap_threshold =>
            {
                None
            }
            // a second press: after a tap, or with no release events at all
            (State::Listening { .. }, HotkeyEvent::Pressed) => self.stop(),
            (State::Listening { held: false, .. }, HotkeyEvent::Released) => None,
        }
    }

    /// bounds a stuck "listening" (lost release, forgotten toggle)
    pub fn on_tick(&mut self, now: Instant) -> Option<PttAction> {
        match self.state {
            State::Listening { since, .. }
                if now.saturating_duration_since(since) >= self.max_listen =>
            {
                self.stop()
            }
            _ => None,
        }
    }

    /// the turn finished or ctl asked; a release still in flight is then ignored
    pub fn force_stop(&mut self) -> Option<PttAction> {
        self.stop()
    }

    fn stop(&mut self) -> Option<PttAction> {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Listening { .. } => Some(PttAction::Stop),
            State::Idle => None,
        }
    }
}

/// the voice loop got a start this long ago and is still not listening:
/// it stopped on its own (mic error, ctl), so the next press starts again
const RESYNC_AFTER: Duration = Duration::from_secs(1);

/// hotkey events -> push-to-talk on the voice loop
pub async fn run(mut events: mpsc::Receiver<HotkeyEvent>, voice: VoiceHandle) {
    let mut ptt = PttController::new(TAP_THRESHOLD, MAX_LISTEN);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut started: Option<Instant> = None;
    loop {
        let now = Instant::now();
        let action = tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => ptt.on_event(now, ev),
                None => return,
            },
            _ = tick.tick() => {
                let stale = started.is_some_and(|t| now.saturating_duration_since(t) >= RESYNC_AFTER)
                    && voice.phase() != Some(VoicePhase::Listening);
                if stale && ptt.listening() {
                    ptt.force_stop();
                    started = None;
                    continue;
                }
                ptt.on_tick(now)
            }
        };
        if let Some(action) = action {
            info!(?action, "ptt");
            let start = action == PttAction::Start;
            started = start.then_some(now);
            voice.ptt(start).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::{Pressed, Released};
    use PttAction::{Start, Stop};

    const TAP: Duration = Duration::from_millis(300);
    const MAX: Duration = Duration::from_secs(60);

    fn ptt() -> (PttController, Instant) {
        (PttController::new(TAP, MAX), Instant::now())
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn press_starts() {
        let (mut p, t) = ptt();
        assert_eq!(p.on_event(t, Pressed), Some(Start));
        assert!(p.listening());
    }

    #[test]
    fn hold_then_release_stops() {
        let (mut p, t) = ptt();
        p.on_event(t, Pressed);
        assert_eq!(p.on_event(t + ms(800), Released), Some(Stop));
        assert!(!p.listening());
    }

    #[test]
    fn tap_toggles_on_second_press() {
        let (mut p, t) = ptt();
        assert_eq!(p.on_event(t, Pressed), Some(Start));
        assert_eq!(p.on_event(t + ms(100), Released), None);
        assert!(p.listening());
        assert_eq!(p.on_event(t + ms(3000), Pressed), Some(Stop));
        // the release of the stopping press does nothing
        assert_eq!(p.on_event(t + ms(3100), Released), None);
        assert!(!p.listening());
        assert_eq!(p.on_event(t + ms(5000), Pressed), Some(Start));
    }

    #[test]
    fn no_release_events_behaves_as_toggle() {
        let (mut p, t) = ptt();
        assert_eq!(p.on_event(t, Pressed), Some(Start));
        assert_eq!(p.on_event(t + ms(2000), Pressed), Some(Stop));
        assert_eq!(p.on_event(t + ms(4000), Pressed), Some(Start));
        assert_eq!(p.on_event(t + ms(4500), Pressed), Some(Stop));
    }

    #[test]
    fn repeat_press_while_held_is_ignored() {
        let (mut p, t) = ptt();
        p.on_event(t, Pressed);
        assert_eq!(p.on_event(t + ms(50), Pressed), None);
        assert_eq!(p.on_event(t + ms(250), Pressed), None);
        assert!(p.listening());
        assert_eq!(p.on_event(t + ms(900), Released), Some(Stop));
    }

    #[test]
    fn max_listen_forces_stop() {
        let (mut p, t) = ptt();
        p.on_event(t, Pressed);
        p.on_event(t + ms(100), Released);
        assert_eq!(p.on_tick(t + MAX - ms(1)), None);
        assert_eq!(p.on_tick(t + MAX), Some(Stop));
        assert_eq!(p.on_tick(t + MAX + ms(1000)), None);
    }

    #[test]
    fn force_stop_when_idle_is_none() {
        let (mut p, t) = ptt();
        assert_eq!(p.force_stop(), None);
        p.on_event(t, Pressed);
        assert_eq!(p.force_stop(), Some(Stop));
        assert_eq!(p.on_event(t + ms(900), Released), None);
    }
}
