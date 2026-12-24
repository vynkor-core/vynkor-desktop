//! The circle and the space bar as a talk key: held, it records until let go; tapped, the
//! app itself hears when the person has finished.

use std::time::{Duration, Instant};

use ipc_local::Request;

/// a shorter press is a tap
const TAP: Duration = Duration::from_millis(300);

#[derive(Debug, Default)]
pub struct TalkKey {
    /// the press that started the recording, until it is let go
    since: Option<Instant>,
}

impl TalkKey {
    /// `listening`: the app is recording now, whoever started it
    pub fn press(&mut self, now: Instant, listening: bool) -> Request {
        self.since = (!listening).then_some(now);
        Request::Ptt { start: !listening }
    }

    /// None: this press stopped a recording, letting go means nothing
    pub fn release(&mut self, now: Instant) -> Option<Request> {
        let since = self.since.take()?;
        Some(if now.saturating_duration_since(since) < TAP {
            Request::PttHandsFree
        } else {
            Request::Ptt { start: false }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_goes_on_and_a_hold_ends_on_release() {
        let (mut k, t) = (TalkKey::default(), Instant::now());
        assert_eq!(k.press(t, false), Request::Ptt { start: true });
        let up = t + Duration::from_millis(120);
        assert_eq!(k.release(up), Some(Request::PttHandsFree));
        assert_eq!(k.press(t, false), Request::Ptt { start: true });
        let up = t + Duration::from_secs(2);
        assert_eq!(k.release(up), Some(Request::Ptt { start: false }));
    }

    #[test]
    fn a_press_while_it_listens_stops_it() {
        let (mut k, t) = (TalkKey::default(), Instant::now());
        assert_eq!(k.press(t, true), Request::Ptt { start: false });
        assert_eq!(k.release(t), None);
    }
}
