//! push-to-talk: hotkey events -> start/stop listening.
//! hold = talk while held; after a short tap the voice loop goes on by itself and the
//! next press stops it. A backend that never sends `Released` behaves as a toggle.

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
    /// it was a tap: the voice loop listens for the end of the phrase
    HandsFree,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Idle,
    /// the press that started it has not been released yet
    Listening {
        since: Instant,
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

    /// `active`: the voice loop is listening now, whoever started it
    pub fn on_event(&mut self, now: Instant, ev: HotkeyEvent, active: bool) -> Option<PttAction> {
        match (self.state, ev) {
            (State::Idle, HotkeyEvent::Pressed) if active => Some(PttAction::Stop),
            (State::Idle, HotkeyEvent::Pressed) => {
                self.state = State::Listening { since: now };
                Some(PttAction::Start)
            }
            (State::Idle, HotkeyEvent::Released) => None,
            (State::Listening { since }, HotkeyEvent::Released) => {
                if now.saturating_duration_since(since) >= self.tap_threshold {
                    self.stop()
                } else {
                    self.state = State::Idle;
                    Some(PttAction::HandsFree)
                }
            }
            // key repeat right after the press
            (State::Listening { since }, HotkeyEvent::Pressed)
                if now.saturating_duration_since(since) < self.tap_threshold =>
            {
                None
            }
            // a second press with no release events at all
            (State::Listening { .. }, HotkeyEvent::Pressed) => self.stop(),
        }
    }

    /// bounds a stuck "listening" (lost release, forgotten toggle)
    pub fn on_tick(&mut self, now: Instant) -> Option<PttAction> {
        match self.state {
            State::Listening { since }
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
        // the time is taken after the wait: a press is as old as its event, not as the
        // last tick, or a tap would pass for a hold
        let action = tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => {
                    let active = voice.phase() == Some(VoicePhase::Listening);
                    ptt.on_event(Instant::now(), ev, active)
                }
                None => return,
            },
            _ = tick.tick() => {
                let now = Instant::now();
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
            started = start.then(Instant::now);
            match action {
                PttAction::HandsFree => voice.hands_free().await,
                _ => voice.ptt(start).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::{Pressed, Released};
    use PttAction::{HandsFree, Start, Stop};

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
        assert_eq!(p.on_event(t, Pressed, false), Some(Start));
        assert!(p.listening());
    }

    #[test]
    fn hold_then_release_stops() {
        let (mut p, t) = ptt();
        p.on_event(t, Pressed, false);
        assert_eq!(p.on_event(t + ms(800), Released, false), Some(Stop));
        assert!(!p.listening());
    }

    #[test]
    fn a_tap_goes_hands_free_and_the_next_press_stops() {
        let (mut p, t) = ptt();
        assert_eq!(p.on_event(t, Pressed, false), Some(Start));
        assert_eq!(p.on_event(t + ms(100), Released, true), Some(HandsFree));
        assert!(!p.listening());
        assert_eq!(p.on_event(t + ms(3000), Pressed, true), Some(Stop));
        // the release of the stopping press does nothing
        assert_eq!(p.on_event(t + ms(3100), Released, false), None);
        assert_eq!(p.on_event(t + ms(5000), Pressed, false), Some(Start));
    }

    #[test]
    fn no_release_events_behaves_as_toggle() {
        let (mut p, t) = ptt();
        assert_eq!(p.on_event(t, Pressed, false), Some(Start));
        assert_eq!(p.on_event(t + ms(2000), Pressed, false), Some(Stop));
        assert_eq!(p.on_event(t + ms(4000), Pressed, false), Some(Start));
        assert_eq!(p.on_event(t + ms(4500), Pressed, false), Some(Stop));
    }

    #[test]
    fn repeat_press_while_held_is_ignored() {
        let (mut p, t) = ptt();
        p.on_event(t, Pressed, false);
        assert_eq!(p.on_event(t + ms(50), Pressed, false), None);
        assert_eq!(p.on_event(t + ms(250), Pressed, false), None);
        assert!(p.listening());
        assert_eq!(p.on_event(t + ms(900), Released, false), Some(Stop));
    }

    #[test]
    fn max_listen_forces_stop() {
        let (mut p, t) = ptt();
        p.on_event(t, Pressed, false);
        assert_eq!(p.on_tick(t + MAX - ms(1)), None);
        assert_eq!(p.on_tick(t + MAX), Some(Stop));
        assert_eq!(p.on_tick(t + MAX + ms(1000)), None);
    }

    #[test]
    fn force_stop_when_idle_is_none() {
        let (mut p, t) = ptt();
        assert_eq!(p.force_stop(), None);
        p.on_event(t, Pressed, false);
        assert_eq!(p.force_stop(), Some(Stop));
        assert_eq!(p.on_event(t + ms(900), Released, false), None);
    }

    /// the loop wakes once a second; a press must not count from there
    #[tokio::test]
    async fn a_tap_long_after_the_last_tick_is_still_a_tap() {
        use tokio::sync::watch;
        let link = crate::agent_link::AgentLink::spawn(
            "/nonexistent/vyn.sock".into(),
            None,
            watch::channel(vynkor::bridge::BridgeStatus::Disabled).1,
        );
        let (cmds, mut heard) = mpsc::channel(8);
        let (loop_phase, phase) = watch::channel(VoicePhase::Idle);
        let voice = VoiceHandle::ready(cmds, phase, link, platform::headless());
        let (keys, events) = mpsc::channel(8);
        tokio::spawn(run(events, voice));
        tokio::time::sleep(Duration::from_millis(600)).await;
        keys.send(Pressed).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        keys.send(Released).await.unwrap();
        assert!(matches!(
            heard.recv().await,
            Some(voice::VoiceCmd::PttStart)
        ));
        loop_phase.send_replace(VoicePhase::Listening);
        // the handle follows the loop from a task of its own
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(matches!(
            heard.recv().await,
            Some(voice::VoiceCmd::HandsFree)
        ));
        keys.send(Pressed).await.unwrap();
        assert!(matches!(heard.recv().await, Some(voice::VoiceCmd::PttStop)));
    }
}
