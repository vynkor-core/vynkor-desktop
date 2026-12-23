//! What the home screen needs computed: the scalloped orb, the greeting, which «Today»
//! cards show (pure; main.rs feeds Slint).

use std::f32::consts::TAU;
use std::fmt::Write;

use crate::model::CircleView;

/// the orb box is 440×440, centred here
const C: f32 = 220.0;
const STEPS: usize = 120;
/// the cookie at rest: radius, scallop depth, scallops
const COOKIE_R: f32 = 112.0;
const COOKIE_AMP: f32 = 7.0;
const COOKIE_N: u32 = 9;
/// radians per second of the slow turn
const SPIN: f32 = 0.12;

/// SVG path commands of a scalloped circle in a 440×440 box centred at 220,220
pub fn cookie_path(r: f32, amp: f32, n: u32, rot: f32) -> String {
    let mut d = String::with_capacity(STEPS * 16);
    for i in 0..STEPS {
        let t = i as f32 / STEPS as f32 * TAU;
        let rr = r + amp * (n as f32 * (t + rot)).cos();
        let (x, y) = (C + rr * t.cos(), C + rr * t.sin());
        let _ = write!(d, "{}{x:.1} {y:.1}", if i == 0 { 'M' } else { 'L' });
    }
    d.push('Z');
    d
}

/// the cookie for a frame: louder makes it bigger, bass deepens the scallops
pub fn orb_frame(c: CircleView, t: f32, animate: bool) -> String {
    let (radius, rot) = if animate {
        (c.radius, t * SPIN)
    } else {
        (0.5, 0.0)
    };
    let r = COOKIE_R * (0.8 + 0.4 * radius);
    let amp = COOKIE_AMP + 14.0 * c.wave;
    cookie_path(r, amp, COOKIE_N, rot)
}

/// by the local hour
pub fn greeting(hour: u32) -> String {
    crate::i18n::tr(match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        18..=22 => "Good evening",
        _ => "Good night",
    })
}

/// the cards to show, in look order: `link` only when disconnected (and then first),
/// `reply` only with a reply, `last_chat` only with a last chat; empty hides the column
pub fn today_cards(
    order: &[String],
    connected: bool,
    has_reply: bool,
    has_last_chat: bool,
) -> Vec<String> {
    let mut out: Vec<String> = order
        .iter()
        .filter(|c| match c.as_str() {
            "link" => !connected,
            "reply" => has_reply,
            "last_chat" => has_last_chat,
            _ => true,
        })
        .cloned()
        .collect();
    if let Some(i) = out.iter().position(|c| c == "link") {
        let link = out.remove(i);
        out.insert(0, link);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CircleView;

    fn points(path: &str) -> Vec<(f32, f32)> {
        path.trim_end_matches('Z')
            .split(['M', 'L'])
            .filter(|s| !s.is_empty())
            .map(|p| {
                let mut it = p.split(' ').map(|n| n.parse::<f32>().unwrap());
                (it.next().unwrap(), it.next().unwrap())
            })
            .collect()
    }

    #[test]
    fn cookie_path_closed_and_bounded() {
        let p = cookie_path(112.0, 7.0, 9, 0.3);
        assert!(p.starts_with('M') && p.ends_with('Z'));
        let pts = points(&p);
        assert!(pts.len() > 60);
        for (x, y) in pts {
            let d = ((x - 220.0).powi(2) + (y - 220.0).powi(2)).sqrt();
            assert!((105.0 - 0.1..=119.0 + 0.1).contains(&d), "{d}");
        }
    }

    #[test]
    fn greeting_by_hour() {
        assert_eq!(greeting(6), "Good morning");
        assert_eq!(greeting(13), "Good afternoon");
        assert_eq!(greeting(19), "Good evening");
        assert_eq!(greeting(2), "Good night");
        assert_eq!(greeting(23), "Good night");
    }

    fn order() -> Vec<String> {
        ["suggest", "reply", "last_chat", "link"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn today_cards_skip_empty_last_chat() {
        assert_eq!(
            today_cards(&order(), true, true, false),
            vec!["suggest", "reply"]
        );
    }

    #[test]
    fn today_cards_link_only_offline() {
        assert_eq!(
            today_cards(&order(), false, false, true),
            vec!["link", "suggest", "last_chat"]
        );
    }

    #[test]
    fn today_cards_empty_hides_column() {
        assert!(today_cards(&[], true, true, true).is_empty());
    }

    #[test]
    fn cookie_static_when_animations_off() {
        let c = CircleView {
            radius: 0.5,
            wave: 0.0,
        };
        assert_eq!(orb_frame(c, 1.0, false), orb_frame(c, 7.0, false));
        assert_ne!(orb_frame(c, 1.0, true), orb_frame(c, 7.0, true));
    }
}
