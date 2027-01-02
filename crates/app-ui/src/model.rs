//! what the main screen shows, as plain data: no Slint in here.

use ipc_local::Event;

use crate::i18n::{tr, trf};

/// what the link tells the window
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UiMsg {
    Connected(bool),
    Event(Event),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MainModel {
    pub connected: bool,
    pub listening: bool,
    /// the app's voice label: idle, listening, thinking, speaking, ...
    pub voice: String,
    pub last_reply: String,
    /// mic, out, bass (0..=1)
    pub levels: (f32, f32, f32),
}

/// both 0..=1: `radius` of the filled circle, `wave` of the ripple rings
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CircleView {
    pub radius: f32,
    pub wave: f32,
}

const BREATH_HZ: f32 = 0.25;

impl MainModel {
    pub fn apply(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::Connected(up) => {
                self.connected = up;
                if !up {
                    self.listening = false;
                    self.levels = (0.0, 0.0, 0.0);
                }
            }
            UiMsg::Event(Event::State {
                listening,
                voice,
                last_reply,
                ..
            }) => {
                self.listening = listening;
                self.voice = voice;
                self.last_reply = last_reply;
            }
            UiMsg::Event(Event::Levels { mic, out, bass }) => self.levels = (mic, out, bass),
            UiMsg::Event(
                Event::Show
                | Event::Look { .. }
                | Event::Settings { .. }
                | Event::Remembered { .. }
                | Event::BlockData { .. },
            ) => {}
        }
    }

    fn answering(&self) -> bool {
        self.voice == "speaking"
    }

    /// `t` is seconds since the window started
    pub fn circle(&self, t: f32) -> CircleView {
        let (mic, out, bass) = self.levels;
        if self.connected && self.listening {
            CircleView {
                radius: 0.5 + 0.45 * mic.clamp(0.0, 1.0),
                wave: 0.0,
            }
        } else if self.connected && self.answering() {
            CircleView {
                radius: 0.5 + 0.4 * out.clamp(0.0, 1.0),
                wave: bass.clamp(0.0, 1.0),
            }
        } else {
            let breath = (2.0 * std::f32::consts::PI * BREATH_HZ * t).sin();
            CircleView {
                radius: 0.5 + 0.04 * breath,
                wave: 0.0,
            }
        }
    }

    /// the line under the circle
    /// `name`: the one the microphone waits for
    pub fn status_text(&self, name: Option<&str>) -> String {
        if !self.connected {
            return tr("Reconnecting…");
        }
        match self.voice.as_str() {
            "" | "idle" if name.is_some() => {
                trf("Say “{}” or tap the circle", &[&name.unwrap_or_default()])
            }
            "" | "idle" => tr("Tap the circle or press Space to talk"),
            "listening" => tr("Listening… Esc to cancel"),
            "thinking" => tr("Thinking…"),
            "speaking" => tr("Speaking… Esc to stop"),
            "awaiting_confirmation" => tr("Waiting for yes or no"),
            v if v.starts_with("downloading") => trf(
                "Voice: {}",
                &[&v.replacen("downloading", &tr("downloading"), 1)],
            ),
            "unpacking" => tr("Unpacking voice models…"),
            "preparing" => tr("Preparing voice…"),
            v => trf("Voice: {}", &[&v]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(listening: bool, voice: &str, reply: &str) -> UiMsg {
        UiMsg::Event(Event::State {
            role: "host".into(),
            health: "ok".into(),
            title: String::new(),
            body: String::new(),
            listening,
            voice: voice.into(),
            last_reply: reply.into(),
            host: String::new(),
            diagnosis: String::new(),
            first_run: false,
            onboarding: String::new(),
        })
    }

    fn levels(mic: f32, out: f32, bass: f32) -> UiMsg {
        UiMsg::Event(Event::Levels { mic, out, bass })
    }

    fn connected() -> MainModel {
        let mut m = MainModel::default();
        m.apply(UiMsg::Connected(true));
        m
    }

    #[test]
    fn breathing_when_idle() {
        let mut m = connected();
        m.apply(state(false, "idle", ""));
        let radii: Vec<f32> = (0..40).map(|i| m.circle(i as f32 * 0.1).radius).collect();
        let (lo, hi) = radii
            .iter()
            .fold((f32::MAX, f32::MIN), |(l, h), &r| (l.min(r), h.max(r)));
        assert!(hi - lo > 0.02, "it moves: {lo}..{hi}");
        assert!(lo >= 0.5 * 0.9 && hi <= 0.5 * 1.1, "within 10%: {lo}..{hi}");
    }

    #[test]
    fn mic_drives_radius_while_listening() {
        let mut m = connected();
        m.apply(state(true, "listening", ""));
        m.apply(levels(0.0, 0.0, 0.0));
        let quiet = m.circle(0.0).radius;
        m.apply(levels(0.8, 0.0, 0.0));
        let loud = m.circle(0.0).radius;
        assert!(loud > quiet + 0.3, "{quiet} -> {loud}");
        // time does not matter while listening
        assert_eq!(m.circle(0.0), m.circle(1.7));
    }

    #[test]
    fn bass_drives_wave_while_answering() {
        let mut m = connected();
        m.apply(state(false, "speaking", "hi"));
        m.apply(levels(0.0, 0.5, 0.9));
        let v = m.circle(0.0);
        assert!(v.wave > 0.8);
        assert!(v.radius > 0.6);
        m.apply(state(false, "idle", "hi"));
        assert_eq!(m.circle(0.0).wave, 0.0);
    }

    #[test]
    fn at_rest_it_says_the_name_to_call() {
        let mut m = MainModel::default();
        m.apply(UiMsg::Connected(true));
        m.apply(state(false, "idle", ""));
        assert!(m.status_text(Some("Jarvis")).contains("Jarvis"));
        assert!(!m.status_text(None).contains("Jarvis"));
        m.apply(state(true, "listening", ""));
        assert!(!m.status_text(Some("Jarvis")).contains("Jarvis"));
    }

    #[test]
    fn disconnect_shows_reconnecting() {
        let mut m = connected();
        m.apply(state(true, "listening", "x"));
        m.apply(levels(0.9, 0.0, 0.0));
        m.apply(UiMsg::Connected(false));
        assert_eq!(m.status_text(None), "Reconnecting…");
        assert!(!m.listening);
        assert_eq!(m.levels, (0.0, 0.0, 0.0));
        // the last reply stays readable
        assert_eq!(m.last_reply, "x");
        m.apply(UiMsg::Connected(true));
        assert_ne!(m.status_text(None), "Reconnecting…");
    }

    #[test]
    fn model_unpack_is_not_shown_as_download() {
        let mut m = connected();
        m.apply(state(false, "unpacking", ""));
        assert_eq!(m.status_text(None), "Unpacking voice models…");
    }
}
