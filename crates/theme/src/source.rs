//! Theme sources: `theme.json`, the system appearance, the built-in seed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tracing::warn;

use crate::palette::{
    builtin_scheme, scheme_from_seed, token_name, Origin, Palette, Rgb, Scheme, BUILTIN_SEED,
};

/// what the desktop says about its look; a missing answer is `None`
pub trait SystemAppearance: Send + Sync {
    fn accent(&self) -> Option<Rgb>;
    fn prefers_dark(&self) -> Option<bool>;
    /// notified when accent or scheme change, so a watcher can recompute
    fn changes(&self) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        None
    }
}

/// no portal: nothing known
pub struct NoSystem;

impl SystemAppearance for NoSystem {
    fn accent(&self) -> Option<Rgb> {
        None
    }
    fn prefers_dark(&self) -> Option<bool> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    Light,
    Dark,
    #[default]
    System,
}

/// a parsed `theme.json`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeFile {
    pub mode: Mode,
    pub seed: Option<Rgb>,
    pub light: BTreeMap<&'static str, Rgb>,
    pub dark: BTreeMap<&'static str, Rgb>,
}

/// what reading the file found
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Missing,
    /// exists but is empty, half-written or malformed
    Invalid(String),
    Valid(ThemeFile),
}

/// `<config dir>/vynkor/theme.json`; `$VYNKOR_THEME_FILE` overrides it
pub fn config_theme_path() -> PathBuf {
    if let Some(p) = std::env::var_os("VYNKOR_THEME_FILE").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config"));
    base.join("vynkor").join("theme.json")
}

fn color(v: &Value, what: &str) -> Result<Rgb, String> {
    v.as_str()
        .ok_or_else(|| format!("{what}: expected a \"#RRGGBB\" string"))?
        .parse::<Rgb>()
        .map_err(|e| format!("{what}: {e}"))
}

fn tokens(v: &Value, scheme: &str) -> Result<BTreeMap<&'static str, Rgb>, String> {
    let obj = v
        .as_object()
        .ok_or_else(|| format!("\"{scheme}\" must be an object"))?;
    let mut out = BTreeMap::new();
    for (k, val) in obj {
        match token_name(k) {
            Some(name) => {
                out.insert(name, color(val, &format!("{scheme}.{k}"))?);
            }
            None => warn!(token = %k, scheme, "unknown theme token ignored"),
        }
    }
    Ok(out)
}

/// parse the text of a `theme.json`; unknown tokens and keys are ignored (warned)
pub fn parse_theme(text: &str) -> Result<ThemeFile, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let obj = v
        .as_object()
        .ok_or_else(|| "the top level must be an object".to_string())?;
    let mut f = ThemeFile::default();
    for (k, val) in obj {
        match k.as_str() {
            "mode" => {
                f.mode = match val.as_str() {
                    Some("light") => Mode::Light,
                    Some("dark") => Mode::Dark,
                    Some("system") => Mode::System,
                    _ => return Err("mode: expected \"light\", \"dark\" or \"system\"".into()),
                }
            }
            "seed" => f.seed = Some(color(val, "seed")?),
            "light" => f.light = tokens(val, "light")?,
            "dark" => f.dark = tokens(val, "dark")?,
            other => warn!(key = %other, "unknown theme.json key ignored"),
        }
    }
    Ok(f)
}

/// read the file; a missing file is `Missing`, anything unreadable `Invalid`
pub fn read_theme(path: &Path) -> FileState {
    match std::fs::read_to_string(path) {
        Ok(text) => match parse_theme(&text) {
            Ok(f) => FileState::Valid(f),
            Err(e) => FileState::Invalid(e),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileState::Missing,
        Err(e) => FileState::Invalid(e.to_string()),
    }
}

fn overlay(mut base: Scheme, over: &BTreeMap<&'static str, Rgb>) -> Scheme {
    base.tokens.extend(over.iter().map(|(k, v)| (*k, *v)));
    base
}

/// build the palette from an already read file
pub fn resolve_state(state: &FileState, sys: &dyn SystemAppearance) -> Palette {
    let file = match state {
        FileState::Valid(f) => Some(f),
        FileState::Invalid(why) => {
            warn!(%why, "theme.json is unusable, using the next source");
            None
        }
        FileState::Missing => None,
    };
    let has_tokens = file.is_some_and(|f| !f.light.is_empty() || !f.dark.is_empty());
    let (seed, mut origin) = match file.and_then(|f| f.seed) {
        Some(s) => (s, Origin::File),
        None => match sys.accent() {
            Some(s) => (s, Origin::Portal),
            None => (BUILTIN_SEED, Origin::Builtin),
        },
    };
    if has_tokens {
        origin = Origin::File;
    }
    // the built-in seed gets its tuned scheme; a file's seed or the system accent is generated
    let builtin =
        file.and_then(|f| f.seed).is_none() && seed == BUILTIN_SEED && origin != Origin::Portal;
    let scheme = |dark| {
        if builtin {
            builtin_scheme(dark)
        } else {
            scheme_from_seed(seed, dark)
        }
    };
    let mut light = scheme(false);
    let mut dark = scheme(true);
    let mut mode = Mode::System;
    if let Some(f) = file {
        light = overlay(light, &f.light);
        dark = overlay(dark, &f.dark);
        mode = f.mode;
    }
    let dark_active = match mode {
        Mode::Light => false,
        Mode::Dark => true,
        Mode::System => sys.prefers_dark().unwrap_or(false),
    };
    Palette {
        light,
        dark,
        dark_active,
        mode,
        origin,
    }
}

/// the palette for the file at `file`, falling through to the system and the built-in seed
pub fn resolve(file: &Path, sys: &dyn SystemAppearance) -> Palette {
    resolve_state(&read_theme(file), sys)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sys(Option<Rgb>, Option<bool>);
    impl SystemAppearance for Sys {
        fn accent(&self) -> Option<Rgb> {
            self.0
        }
        fn prefers_dark(&self) -> Option<bool> {
            self.1
        }
    }

    fn file_with(text: &str) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        std::fs::write(&p, text).unwrap();
        (d, p)
    }

    fn missing() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        (d, p)
    }

    #[test]
    fn builtin_when_nothing() {
        let (_d, p) = missing();
        let pal = resolve(&p, &NoSystem);
        assert_eq!(pal.origin, Origin::Builtin);
        assert_eq!(pal.light, builtin_scheme(false));
        assert_eq!(pal.dark, builtin_scheme(true));
        assert!(!pal.dark_active);
        assert_eq!(pal.light.tokens.len(), crate::palette::TOKENS.len());
    }

    #[test]
    fn portal_accent_beats_builtin() {
        let (_d, p) = missing();
        let accent = Rgb(0x00, 0x80, 0x40);
        let pal = resolve(&p, &Sys(Some(accent), Some(true)));
        assert_eq!(pal.origin, Origin::Portal);
        assert_eq!(pal.light, scheme_from_seed(accent, false));
        assert!(pal.dark_active);
    }

    #[test]
    fn seed_in_file_wins_over_portal() {
        let (_d, p) = file_with(r##"{"seed":"#FF0000"}"##);
        let pal = resolve(&p, &Sys(Some(Rgb(0, 128, 64)), None));
        assert_eq!(pal.origin, Origin::File);
        assert_eq!(pal.light, scheme_from_seed(Rgb(255, 0, 0), false));
    }

    #[test]
    fn partial_file_scheme_filled_from_seed() {
        let (_d, p) = file_with(r##"{"seed":"#FF0000","light":{"primary":"#123456"}}"##);
        let pal = resolve(&p, &NoSystem);
        let from_seed = scheme_from_seed(Rgb(255, 0, 0), false);
        assert_eq!(pal.light.get("primary"), Some(Rgb(0x12, 0x34, 0x56)));
        assert_eq!(pal.light.get("surface"), from_seed.get("surface"));
        assert_eq!(pal.light.tokens.len(), crate::palette::TOKENS.len());
        // dark untouched
        assert_eq!(pal.dark, scheme_from_seed(Rgb(255, 0, 0), true));
    }

    #[test]
    fn tokens_without_seed_fill_from_builtin() {
        let (_d, p) = file_with(r##"{"dark":{"surface":"#000000"}}"##);
        let pal = resolve(&p, &NoSystem);
        assert_eq!(pal.origin, Origin::File);
        assert_eq!(pal.dark.get("surface"), Some(Rgb(0, 0, 0)));
        assert_eq!(pal.dark.get("primary"), builtin_scheme(true).get("primary"));
    }

    #[test]
    fn broken_json_falls_through_to_portal() {
        let (_d, p) = file_with(r##"{"seed": "#FF00"##);
        let accent = Rgb(1, 2, 3);
        let pal = resolve(&p, &Sys(Some(accent), None));
        assert_eq!(pal.origin, Origin::Portal);
        assert_eq!(pal.light, scheme_from_seed(accent, false));
    }

    #[test]
    fn old_22_token_file_fills_new_tokens() {
        let (_d, p) = file_with(r##"{"seed":"#FF0000","light":{"primary":"#123456"}}"##);
        let pal = resolve(&p, &NoSystem);
        let from_seed = scheme_from_seed(Rgb(255, 0, 0), false);
        for t in [
            "tertiaryContainer",
            "surfaceContainerLow",
            "surfaceContainerLowest",
            "surfaceContainerHighest",
        ] {
            assert_eq!(pal.light.get(t), from_seed.get(t), "{t}");
        }
    }

    #[test]
    fn unknown_token_ignored() {
        let (_d, p) = file_with(r##"{"light":{"primary":"#112233","bogus":"#445566"}}"##);
        let pal = resolve(&p, &NoSystem);
        assert_eq!(pal.light.get("primary"), Some(Rgb(0x11, 0x22, 0x33)));
        assert_eq!(pal.light.get("bogus"), None);
        assert_eq!(pal.light.tokens.len(), crate::palette::TOKENS.len());
    }

    #[test]
    fn mode_overrides_portal_dark() {
        let (_d, p) = file_with(r#"{"mode":"light"}"#);
        let pal = resolve(&p, &Sys(None, Some(true)));
        assert!(!pal.dark_active);
        assert_eq!(
            pal.origin,
            Origin::Builtin,
            "mode alone is not a color source"
        );
        let (_d2, p2) = file_with(r#"{"mode":"dark"}"#);
        assert!(resolve(&p2, &Sys(None, Some(false))).dark_active);
        let (_d3, p3) = file_with(r#"{"mode":"system"}"#);
        assert!(resolve(&p3, &Sys(None, Some(true))).dark_active);
    }

    #[test]
    fn portal_absent_is_fine() {
        let (_d, p) = missing();
        let pal = resolve(&p, &Sys(None, None));
        assert_eq!(pal.origin, Origin::Builtin);
        assert!(!pal.dark_active);
    }

    #[test]
    fn rgb_parse_rejects_bad() {
        for bad in ["red", "#12345", "#GGGGGG", "123456", "#1234567", ""] {
            assert!(bad.parse::<Rgb>().is_err(), "{bad}");
        }
        let c: Rgb = "#0a1B2c".parse().unwrap();
        assert_eq!(c, Rgb(10, 27, 44));
        assert_eq!(c.to_string(), "#0A1B2C");
    }

    #[test]
    fn bad_color_in_file_makes_it_invalid() {
        assert!(parse_theme(r#"{"seed":"red"}"#).is_err());
        assert!(parse_theme(r#"{"light":{"primary":"nope"}}"#).is_err());
        assert!(parse_theme("").is_err());
        assert!(parse_theme("[]").is_err());
    }
}
