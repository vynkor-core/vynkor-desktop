//! the push-to-talk shortcut on the Settings screen: from the keys a person
//! presses to the text that is saved, from that text to key caps, and from how
//! the shortcut is doing to a line that says so.

use slint::platform::Key;

use crate::i18n::{tr, trf};

/// Slint's name of a key to the one a shortcut is saved with (`platform::trigger`).
/// None: a modifier, or a key no shortcut can use.
///
/// Slint gives the letter of the active layout, not the key, so a Russian layout is
/// read by the place of the key: `м` is `v`. A shortcut then does not depend on it.
pub fn key_name(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let (c, None) = (chars.next()?, chars.next()) else {
        return None;
    };
    const SPECIAL: [(Key, &str); 14] = [
        (Key::Space, "space"),
        (Key::Tab, "tab"),
        (Key::Backtab, "tab"),
        (Key::Return, "return"),
        (Key::LeftArrow, "left"),
        (Key::RightArrow, "right"),
        (Key::UpArrow, "up"),
        (Key::DownArrow, "down"),
        (Key::Home, "home"),
        (Key::End, "end"),
        (Key::PageUp, "pageup"),
        (Key::PageDown, "pagedown"),
        (Key::Insert, "insert"),
        (Key::Pause, "pause"),
    ];
    if let Some((_, name)) = SPECIAL.iter().find(|(k, _)| char::from(*k) == c) {
        return Some((*name).into());
    }
    if c == char::from(Key::Delete) {
        return Some("delete".into());
    }
    let (f1, f24) = (char::from(Key::F1) as u32, char::from(Key::F24) as u32);
    if (f1..=f24).contains(&(c as u32)) {
        return Some(format!("F{}", c as u32 - f1 + 1));
    }
    let c = c.to_lowercase().next()?;
    const RU: &str = "йцукенгшщзфывапролджэячсмитьбюё";
    const EN: &str = "qwertyuiopasdfghjkl;'zxcvbnm,.`";
    // the brackets are left out: no name for them that every system knows
    let c = match RU
        .chars()
        .filter(|r| !"хъ".contains(*r))
        .position(|r| r == c)
    {
        Some(i) => EN.chars().nth(i)?,
        None => c,
    };
    // the digit row and the signs, with Shift or without
    const SIGNS: [(&str, &str); 19] = [
        ("`~", "grave"),
        ("-_", "minus"),
        ("=+", "equal"),
        (",<", "comma"),
        (".>", "period"),
        ("/?", "slash"),
        (";:", "semicolon"),
        ("'\"", "apostrophe"),
        ("\\|", "backslash"),
        ("1!", "1"),
        ("2@", "2"),
        ("3#", "3"),
        ("4$", "4"),
        ("5%", "5"),
        ("6^", "6"),
        ("7&", "7"),
        ("8*", "8"),
        ("9(", "9"),
        ("0)", "0"),
    ];
    if let Some((_, name)) = SIGNS.iter().find(|(s, _)| s.contains(c)) {
        return Some((*name).into());
    }
    c.is_ascii_alphanumeric().then(|| c.to_string())
}

/// the modifiers held with a key
#[derive(Debug, Clone, Copy, Default)]
pub struct Held {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub sup: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Pressed {
    /// a modifier, or a key that means nothing here: keep listening
    More,
    /// cannot be a shortcut, and why
    Refused(String),
    Done(String),
}

/// one key press while the field listens
pub fn pressed(text: &str, held: Held) -> Pressed {
    let Some(key) = key_name(text) else {
        return Pressed::More;
    };
    let function = key.len() > 1 && key.starts_with('F');
    // a bare letter would stop working in every other app
    if !(held.ctrl || held.alt || held.sup || function || key == "pause") {
        return Pressed::Refused(tr("Hold Ctrl, Alt or Super together with the key"));
    }
    let mods = [
        (held.ctrl, "CTRL"),
        (held.sup, "SUPER"),
        (held.alt, "ALT"),
        (held.shift, "SHIFT"),
    ];
    let mut parts: Vec<&str> = mods.iter().filter(|m| m.0).map(|m| m.1).collect();
    parts.push(&key);
    Pressed::Done(parts.join("+"))
}

/// a saved shortcut as key caps, the way this system writes its keys
pub fn caps(trigger: &str, mac: bool) -> Vec<String> {
    let cap = |part: &str| -> String {
        let p = part.trim().to_ascii_lowercase();
        let named = match (p.as_str(), mac) {
            ("ctrl" | "control", true) => "⌃",
            ("alt" | "opt" | "option", true) => "⌥",
            ("shift", true) => "⇧",
            ("super" | "meta" | "win" | "logo" | "cmd" | "command", true) => "⌘",
            ("ctrl" | "control", false) => "Ctrl",
            ("alt" | "opt" | "option", false) => "Alt",
            ("shift", false) => "Shift",
            ("super" | "meta" | "win" | "logo" | "cmd" | "command", false) => "Super",
            ("space", _) => return tr("Space"),
            ("return" | "enter", _) => "Enter",
            ("pageup", _) => "Page Up",
            ("pagedown", _) => "Page Down",
            ("left", _) => "←",
            ("right", _) => "→",
            ("up", _) => "↑",
            ("down", _) => "↓",
            ("grave", _) => "`",
            ("minus", _) => "-",
            ("equal", _) => "=",
            ("comma", _) => ",",
            ("period", _) => ".",
            ("slash", _) => "/",
            ("semicolon", _) => ";",
            ("apostrophe", _) => "'",
            ("backslash", _) => "\\",
            (other, _) => {
                let mut c = other.chars();
                return c
                    .next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default();
            }
        };
        named.into()
    };
    trigger
        .split('+')
        .filter(|p| !p.trim().is_empty())
        .map(cap)
        .collect()
}

/// what the card says under the keys
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusLine {
    pub text: String,
    /// it does not work until the person does something
    pub alert: bool,
    /// a command to copy into the desktop's own settings
    pub command: String,
}

/// `state`, `keys`, `detail`: `hotkey_status` of the settings reply
pub fn status_line(state: &str, keys: &str, detail: &str, mac: bool) -> StatusLine {
    let line = |text: String| StatusLine {
        text,
        ..Default::default()
    };
    let alert = |text: String| StatusLine {
        text,
        alert: true,
        ..Default::default()
    };
    match state {
        "active" if mac => line(tr(
            "Hold to talk, or tap to start and tap again to stop. The menu bar turns the shortcut on and off.",
        )),
        "active" => line(tr("Hold to talk, or tap to start and tap again to stop.")),
        "in_config" => line(tr(
            "Hold to talk, or tap to start and tap again to stop. The key comes from your Hyprland config.",
        )),
        "system" if keys.trim().is_empty() => line(tr(
            "Hold to talk, or tap to start and tap again to stop. Your desktop has the last word on the key: see its keyboard settings.",
        )),
        "system" => line(trf(
            "Your desktop uses: {}. Hold to talk, or tap to start and tap again to stop.",
            &[&keys.trim()],
        )),
        "tap_only" => line(tr(
            "Press to start talking, press again to stop. This desktop cannot tell when a key is released.",
        )),
        "asking" => line(tr("Your desktop may ask about this shortcut in its own window. Allow it there.")),
        "taken" if detail.is_empty() => alert(tr("Another program uses this shortcut. Choose a different one.")),
        "taken" => alert(trf(
            "Already in use: {}. Choose a different shortcut.",
            &[&detail],
        )),
        "manual" => StatusLine {
            text: tr("This desktop does not let apps set a shortcut. Bind a key to this command in its settings:"),
            alert: true,
            command: detail.into(),
        },
        "failed" => alert(trf("The shortcut does not work: {}", &[&tr(detail)])),
        "off" => line(tr("The shortcut is off. The voice button on Home still works.")),
        _ => line(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(k: Key) -> String {
        char::from(k).to_string()
    }

    #[test]
    fn keys_have_one_name_in_every_layout() {
        for (typed, name) in [
            ("v", "v"),
            ("V", "v"),
            ("м", "v"),
            ("М", "v"),
            ("й", "q"),
            ("э", "apostrophe"),
            ("б", "comma"),
            ("ю", "period"),
            ("ё", "grave"),
            ("ж", "semicolon"),
            ("!", "1"),
            ("<", "comma"),
        ] {
            assert_eq!(key_name(typed).as_deref(), Some(name), "{typed}");
        }
        assert_eq!(key_name(&text(Key::F1)).as_deref(), Some("F1"));
        assert_eq!(key_name(&text(Key::F24)).as_deref(), Some("F24"));
        assert_eq!(key_name(&text(Key::Space)).as_deref(), Some("space"));
        for none in [Key::Control, Key::Meta, Key::MetaR, Key::AltGr, Key::Escape] {
            assert_eq!(key_name(&text(none)), None);
        }
        for none in ["", "ab", "х", "€"] {
            assert_eq!(key_name(none), None, "{none}");
        }
    }

    #[test]
    fn a_press_becomes_a_shortcut_or_says_why_not() {
        let ctrl_super = Held {
            ctrl: true,
            sup: true,
            ..Default::default()
        };
        assert_eq!(pressed(&text(Key::Meta), ctrl_super), Pressed::More);
        assert_eq!(
            pressed(" ", ctrl_super),
            Pressed::Done("CTRL+SUPER+space".into())
        );
        let shift = Held {
            shift: true,
            ..Default::default()
        };
        assert!(matches!(pressed("V", shift), Pressed::Refused(_)));
        assert_eq!(
            pressed(&text(Key::F9), Held::default()),
            Pressed::Done("F9".into())
        );
    }

    #[test]
    fn caps_follow_the_system() {
        assert_eq!(caps("CTRL+SUPER+space", false), ["Ctrl", "Super", "Space"]);
        assert_eq!(caps("SHIFT+ALT+space", true), ["⇧", "⌥", "Space"]);
        assert_eq!(caps("CTRL+v", false), ["Ctrl", "V"]);
        assert_eq!(caps("F12", false), ["F12"]);
        assert!(caps("", false).is_empty());
    }

    #[test]
    fn a_state_that_needs_the_person_is_an_alert() {
        for state in ["taken", "manual", "failed"] {
            assert!(status_line(state, "", "x", false).alert, "{state}");
        }
        for state in ["active", "in_config", "system", "tap_only", "off"] {
            let l = status_line(state, "", "", false);
            assert!(!l.alert && !l.text.is_empty(), "{state}");
        }
        assert_eq!(
            status_line("manual", "", "vynkor ctl", false).command,
            "vynkor ctl"
        );
        assert_eq!(
            status_line("starting", "", "", false),
            StatusLine::default()
        );
    }
}
