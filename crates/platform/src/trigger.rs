//! a shortcut as the settings write it (`CTRL+SUPER+space`) and as each
//! system wants it. The names of the keys are ours: letters, digits, `F1`..`F24`
//! and [`NAMED`]; the macOS launcher (`Shortcut.swift`) reads the same ones.

/// the shortcut of a fresh install
#[cfg(not(target_os = "macos"))]
pub const DEFAULT: &str = "SUPER+ALT+space";
/// Finder search owns ⌥⌘Space and input sources own ⌃⌥Space
#[cfg(target_os = "macos")]
pub const DEFAULT: &str = "SHIFT+ALT+space";

/// our name, the xkb keysym, the W3C code; aliases follow in [`canonical`]
const NAMED: [(&str, &str, &str); 23] = [
    ("space", "space", "Space"),
    ("tab", "Tab", "Tab"),
    ("return", "Return", "Enter"),
    ("left", "Left", "ArrowLeft"),
    ("right", "Right", "ArrowRight"),
    ("up", "Up", "ArrowUp"),
    ("down", "Down", "ArrowDown"),
    ("home", "Home", "Home"),
    ("end", "End", "End"),
    ("pageup", "Prior", "PageUp"),
    ("pagedown", "Next", "PageDown"),
    ("insert", "Insert", "Insert"),
    ("delete", "Delete", "Delete"),
    ("pause", "Pause", "Pause"),
    ("grave", "grave", "Backquote"),
    ("minus", "minus", "Minus"),
    ("equal", "equal", "Equal"),
    ("comma", "comma", "Comma"),
    ("period", "period", "Period"),
    ("slash", "slash", "Slash"),
    ("semicolon", "semicolon", "Semicolon"),
    ("apostrophe", "apostrophe", "Quote"),
    ("backslash", "backslash", "Backslash"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub ctrl: bool,
    pub sup: bool,
    pub alt: bool,
    pub shift: bool,
    /// a name of ours
    key: String,
}

/// one key by any name people and systems use for it
fn canonical(name: &str) -> Option<String> {
    let n = name.to_ascii_lowercase();
    let n = match n.as_str() {
        "enter" => "return",
        "`" | "backquote" => "grave",
        "prior" | "page_up" => "pageup",
        "next" | "page_down" => "pagedown",
        "-" => "minus",
        "=" => "equal",
        "," => "comma",
        "." => "period",
        "/" => "slash",
        ";" => "semicolon",
        "'" | "quote" => "apostrophe",
        "\\" => "backslash",
        other => other,
    };
    let single = n.len() == 1 && n.as_bytes()[0].is_ascii_alphanumeric();
    let known = single || function_key(n) || NAMED.iter().any(|k| k.0 == n);
    known.then(|| match function_key(n) {
        true => n.to_ascii_uppercase(),
        false => n.to_string(),
    })
}

fn function_key(n: &str) -> bool {
    n.strip_prefix(['f', 'F'])
        .filter(|d| !d.starts_with('0'))
        .and_then(|d| d.parse::<u8>().ok())
        .is_some_and(|d| (1..=24).contains(&d))
}

impl Trigger {
    /// the error is a sentence for the user
    pub fn parse(text: &str) -> Result<Trigger, String> {
        let mut t = Trigger {
            ctrl: false,
            sup: false,
            alt: false,
            shift: false,
            key: String::new(),
        };
        for part in text.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => t.ctrl = true,
                "super" | "meta" | "win" | "logo" | "cmd" | "command" => t.sup = true,
                "alt" | "opt" | "option" => t.alt = true,
                "shift" => t.shift = true,
                _ if !t.key.is_empty() => {
                    return Err(format!(
                        "`{text}` has more than one key besides Ctrl, Alt, Shift and Super"
                    ))
                }
                _ => {
                    t.key = canonical(part).ok_or_else(|| {
                        format!("`{part}` is not a key Vynkor can use in a shortcut")
                    })?
                }
            }
        }
        if t.key.is_empty() {
            return Err(format!(
                "`{text}` has no key besides Ctrl, Alt, Shift and Super"
            ));
        }
        // a bare letter would stop working in every other app
        if !(t.ctrl || t.sup || t.alt || function_key(&t.key) || t.key == "pause") {
            return Err("Add Ctrl, Alt or Super to the shortcut".into());
        }
        Ok(t)
    }

    fn join(&self, names: [&str; 4], sep: &str, key: &str) -> String {
        let held = [self.ctrl, self.sup, self.alt, self.shift];
        let mut parts: Vec<&str> = (0..4).filter(|i| held[*i]).map(|i| names[i]).collect();
        parts.push(key);
        parts.join(sep)
    }

    /// the xkb keysym name
    pub fn keysym(&self) -> String {
        match NAMED.iter().find(|k| k.0 == self.key) {
            Some(k) => k.1.into(),
            None => self.key.clone(),
        }
    }

    /// the freedesktop shortcuts spec, for the portal
    pub fn portal(&self) -> String {
        self.join(["CTRL", "LOGO", "ALT", "SHIFT"], "+", &self.keysym())
    }

    /// a GTK accelerator, for GNOME's own settings
    pub fn gtk(&self) -> String {
        self.join(
            ["<Control>", "<Super>", "<Alt>", "<Shift>"],
            "",
            &self.keysym(),
        )
    }

    /// `hl.bind` of a Lua Hyprland config
    pub fn hypr_lua(&self) -> String {
        self.join(["CTRL", "SUPER", "ALT", "SHIFT"], " + ", &self.keysym())
    }

    /// the first two fields of a `bind =` line
    pub fn hypr_conf(&self) -> String {
        let all = self.join(["CTRL", "SUPER", "ALT", "SHIFT"], " ", "");
        format!("{}, {}", all.trim_end(), self.keysym())
    }

    /// wlroots modifier bits, as `hyprctl binds -j` reports them
    pub fn modmask(&self) -> u64 {
        u64::from(self.shift)
            | u64::from(self.ctrl) << 2
            | u64::from(self.alt) << 3
            | u64::from(self.sup) << 6
    }

    /// what the `global-hotkey` crate parses
    pub fn w3c(&self) -> String {
        let key = match NAMED.iter().find(|k| k.0 == self.key) {
            Some(k) => k.2.to_string(),
            None => self.key.to_ascii_uppercase(),
        };
        self.join(["CONTROL", "SUPER", "ALT", "SHIFT"], "+", &key)
    }
}

/// `CTRL+SUPER+ALT+SHIFT+key`, the way it is saved
impl std::fmt::Display for Trigger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.join(["CTRL", "SUPER", "ALT", "SHIFT"], "+", &self.key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_system_gets_its_own_spelling() {
        let t = Trigger::parse("SUPER+ALT+space").unwrap();
        assert_eq!(t.to_string(), "SUPER+ALT+space");
        assert_eq!(t.portal(), "LOGO+ALT+space");
        assert_eq!(t.gtk(), "<Super><Alt>space");
        assert_eq!(t.hypr_lua(), "SUPER + ALT + space");
        assert_eq!(t.hypr_conf(), "SUPER ALT, space");
        assert_eq!(t.modmask(), 72);
        assert_eq!(t.w3c(), "SUPER+ALT+Space");
        let t = Trigger::parse("shift + ctrl + Page_Up").unwrap();
        assert_eq!(t.to_string(), "CTRL+SHIFT+pageup");
        assert_eq!(t.gtk(), "<Control><Shift>Prior");
        let t = Trigger::parse("f9").unwrap();
        assert_eq!((t.gtk(), t.hypr_conf()), ("F9".into(), ", F9".into()));
        assert_eq!(t.to_string(), "F9");
    }

    #[test]
    fn what_cannot_be_a_shortcut_is_refused() {
        for bad in [
            "",
            "SUPER",
            "v",
            "SHIFT+v",
            "CTRL+a+b",
            "CTRL+bogus",
            "F0",
            "F25",
            "CTRL+",
        ] {
            assert!(Trigger::parse(bad).is_err(), "{bad}");
        }
        for good in ["F1", "SHIFT+F24", "ctrl+v", "CMD+,", "pause", DEFAULT] {
            assert!(Trigger::parse(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn a_saved_trigger_reads_back_the_same() {
        for (name, ..) in NAMED {
            let t = Trigger::parse(&format!("CTRL+{name}")).unwrap();
            assert_eq!(Trigger::parse(&t.to_string()).unwrap(), t);
            // and from the names the systems use
            assert_eq!(Trigger::parse(&format!("CTRL+{}", t.keysym())).unwrap(), t);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_knows_every_key() {
        let keys = NAMED.iter().map(|k| k.0.to_string());
        for k in keys.chain(["a".into(), "7".into(), "F12".into()]) {
            let t = Trigger::parse(&format!("SUPER+{k}")).unwrap();
            assert!(
                t.w3c().parse::<global_hotkey::hotkey::HotKey>().is_ok(),
                "{k}"
            );
        }
    }
}
