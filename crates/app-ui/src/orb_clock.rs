//! Only pace the orb. The window still handles input and IPC on every tick.
use std::time::Duration;

const IDLE_FRAME: Duration = Duration::from_millis(80);

#[derive(Default)]
pub struct OrbClock {
    // Last idle frame, including the appearance it was drawn for.
    idle: Option<(Duration, bool, bool)>,
}

impl OrbClock {
    pub fn reset(&mut self) {
        self.idle = None;
    }

    pub fn due(&mut self, now: Duration, active: bool, cookie: bool, animate: bool) -> bool {
        if active {
            // The first quiet frame must clear the last voice levels immediately.
            self.reset();
            return true;
        }
        if let Some((at, was_cookie, was_animated)) = self.idle {
            if cookie == was_cookie
                && animate == was_animated
                && (!animate || now.saturating_sub(at) < IDLE_FRAME)
            {
                return false;
            }
        }
        self.idle = Some((now, cookie, animate));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_only_updates_every_fifth_tick() {
        let mut clock = OrbClock::default();
        let frames: Vec<_> = (0..63)
            .filter(|i| clock.due(Duration::from_millis(i * 16), false, true, true))
            .collect();
        assert_eq!(frames, (0..63).step_by(5).collect::<Vec<_>>());
    }

    #[test]
    fn voice_and_first_quiet_frame_never_wait() {
        let mut clock = OrbClock::default();
        let now = Duration::ZERO;
        for active in [false, true, true, false] {
            assert!(clock.due(now, active, false, true));
        }
        assert!(!clock.due(now, false, false, true));
    }

    #[test]
    fn reduced_motion_and_appearance_changes() {
        let mut clock = OrbClock::default();
        let now = Duration::from_secs(10);
        assert!(clock.due(Duration::ZERO, false, true, false));
        assert!(!clock.due(now, false, true, false));
        assert!(clock.due(now, false, false, false));
        assert!(clock.due(now, false, false, true));
        assert!(clock.due(now, false, false, false));
        clock.reset();
        assert!(clock.due(now, false, false, false));
    }
}
