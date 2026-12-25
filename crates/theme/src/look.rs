//! The look of the app (`look.json`): text size, density, radii, navigation, home layout,
//! orb style. Colors stay in `theme.json`.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde_json::Value;
use tracing::warn;

/// the smallest and largest `text_scale`
pub const TEXT_SCALE: (f32, f32) = (0.85, 1.3);
/// the smallest and largest `radius`
pub const RADIUS: (f32, f32) = (0.5, 1.5);

macro_rules! spelled {
    ($(#[$m:meta])* $name:ident { $($var:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($var),+ }

        impl $name {
            /// every spelling, in declaration order
            pub const ALL: &'static [&'static str] = &[$($s),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$var => $s),+ }
            }
        }

        impl FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                match s {
                    $($s => Ok(Self::$var),)+
                    _ => Err(format!("'{s}': expected one of {}", Self::ALL.join(", "))),
                }
            }
        }
    };
}

spelled!(
    /// a ready-made look; the file's other keys apply on top of it
    Preset { Berry = "berry", Night = "night" }
);
spelled!(Density { Compact = "compact", Normal = "normal", Comfy = "comfy" });
spelled!(
    /// `auto`: a drawer on wide windows, a rail on narrow ones
    Nav { Auto = "auto", Drawer = "drawer", Rail = "rail", Dock = "dock" }
);
spelled!(
    /// `free`: everything stands where it was put, see [`crate::grid`]
    HomeLayout { Split = "split", Center = "center", Free = "free" }
);
spelled!(TodaySide { Right = "right", Left = "left", Hidden = "hidden" });
spelled!(Orb { Cookie = "cookie", Sphere = "sphere" });
/// a card of the home screen's «Today» column; `block:<id>` is a free block
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Card {
    Suggest,
    Reply,
    LastChat,
    Link,
    Block(String),
}

impl Card {
    /// the fixed spellings; a block is `block:<id>`
    pub const ALL: &'static [&'static str] = &["suggest", "reply", "last_chat", "link"];

    pub fn as_str(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Card::Suggest => "suggest".into(),
            Card::Reply => "reply".into(),
            Card::LastChat => "last_chat".into(),
            Card::Link => "link".into(),
            Card::Block(id) => format!("block:{id}").into(),
        }
    }
}

impl FromStr for Card {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Ok(match s {
            "suggest" => Card::Suggest,
            "reply" => Card::Reply,
            "last_chat" => Card::LastChat,
            "link" => Card::Link,
            _ => match s.strip_prefix("block:") {
                Some(id) if valid_block_id(id) => Card::Block(id.to_string()),
                Some(id) => {
                    return Err(format!(
                        "'{id}': a block id is lowercase letters, digits and dashes, up to 32"
                    ))
                }
                None => {
                    return Err(format!(
                        "'{s}': expected one of {}, or block:<id>",
                        Card::ALL.join(", ")
                    ))
                }
            },
        })
    }
}

/// a free block id: lowercase letters, digits and dashes, 1..=32, not starting with a dash
pub fn valid_block_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
        && id.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// what `look.json` says; a key that is absent or unusable is `None`
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LookFile {
    pub preset: Option<Preset>,
    pub text_scale: Option<f32>,
    pub density: Option<Density>,
    pub radius: Option<f32>,
    pub nav: Option<Nav>,
    pub home_layout: Option<HomeLayout>,
    pub today: Option<TodaySide>,
    pub cards: Option<Vec<Card>>,
    pub places: Option<crate::grid::Places>,
    pub orb: Option<Orb>,
    pub animations: Option<bool>,
    pub sounds: Option<bool>,
}

/// the look the app shows: a preset with the file's keys on top, clamped
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub preset: Preset,
    pub text_scale: f32,
    pub density: Density,
    pub radius: f32,
    pub nav: Nav,
    pub home_layout: HomeLayout,
    pub today: TodaySide,
    pub cards: Vec<Card>,
    /// who stands where on the free home screen
    pub places: crate::grid::Places,
    pub orb: Orb,
    pub animations: bool,
    /// short sounds for listening, a sent message, a reply and errors
    pub sounds: bool,
}

impl Default for Look {
    fn default() -> Self {
        Look::preset(Preset::Berry)
    }
}

impl Look {
    pub fn preset(p: Preset) -> Look {
        let berry = Look {
            preset: Preset::Berry,
            text_scale: 1.0,
            density: Density::Normal,
            radius: 1.0,
            nav: Nav::Auto,
            home_layout: HomeLayout::Split,
            today: TodaySide::Right,
            cards: vec![Card::Suggest, Card::Reply, Card::LastChat, Card::Link],
            places: Default::default(),
            orb: Orb::Cookie,
            animations: true,
            sounds: true,
        };
        match p {
            Preset::Berry => berry,
            Preset::Night => Look {
                preset: Preset::Night,
                nav: Nav::Dock,
                home_layout: HomeLayout::Center,
                today: TodaySide::Hidden,
                orb: Orb::Sphere,
                ..berry
            },
        }
    }

    pub fn resolve(file: Option<&LookFile>) -> Look {
        let Some(f) = file else {
            return Look::default();
        };
        let mut l = Look::preset(f.preset.unwrap_or(Preset::Berry));
        if let Some(v) = f.text_scale {
            l.text_scale = v.clamp(TEXT_SCALE.0, TEXT_SCALE.1);
        }
        if let Some(v) = f.radius {
            l.radius = v.clamp(RADIUS.0, RADIUS.1);
        }
        l.density = f.density.unwrap_or(l.density);
        l.nav = f.nav.unwrap_or(l.nav);
        l.home_layout = f.home_layout.unwrap_or(l.home_layout);
        l.today = f.today.unwrap_or(l.today);
        l.orb = f.orb.unwrap_or(l.orb);
        l.animations = f.animations.unwrap_or(l.animations);
        l.sounds = f.sounds.unwrap_or(l.sounds);
        if let Some(c) = &f.cards {
            l.cards = c.clone();
        }
        if let Some(p) = &f.places {
            l.places = p.clone();
        }
        l
    }
}

/// what reading the file found
#[derive(Debug, Clone, PartialEq)]
pub enum LookState {
    Missing,
    /// exists but is empty, half-written or not a JSON object
    Invalid(String),
    Valid(LookFile),
}

/// `<config dir>/vynkor/look.json`; `$VYNKOR_LOOK_FILE` overrides it
pub fn config_look_path() -> PathBuf {
    if let Some(p) = std::env::var_os("VYNKOR_LOOK_FILE").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config"));
    base.join("vynkor").join("look.json")
}

fn spelled<T: FromStr<Err = String>>(v: &Value, key: &str) -> Option<T> {
    match v.as_str().map(str::parse) {
        Some(Ok(t)) => Some(t),
        Some(Err(e)) => {
            warn!(key, %e, "look.json value ignored");
            None
        }
        None => {
            warn!(key, "look.json value ignored: expected a string");
            None
        }
    }
}

fn number(v: &Value, key: &str) -> Option<f32> {
    match v.as_f64() {
        Some(n) if n.is_finite() => Some(n as f32),
        _ => {
            warn!(key, "look.json value ignored: expected a number");
            None
        }
    }
}

fn cards(v: &Value) -> Option<Vec<Card>> {
    let Some(arr) = v.as_array() else {
        warn!("look.json home.cards ignored: expected a list");
        return None;
    };
    let mut out = Vec::new();
    for c in arr {
        if let Some(c) = spelled::<Card>(c, "home.cards") {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    Some(out)
}

/// parse the text of a `look.json`. Only text that is not a JSON object is an error;
/// unknown keys and unusable values are skipped with a warning, so one bad key
/// does not undo the rest.
pub fn parse_look(text: &str) -> Result<LookFile, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let obj = v
        .as_object()
        .ok_or_else(|| "the top level must be an object".to_string())?;
    let mut f = LookFile::default();
    for (k, val) in obj {
        match k.as_str() {
            "preset" => f.preset = spelled(val, k),
            "text_scale" => f.text_scale = number(val, k),
            "density" => f.density = spelled(val, k),
            "radius" => f.radius = number(val, k),
            "nav" => f.nav = spelled(val, k),
            "orb" => f.orb = spelled(val, k),
            "animations" | "sounds" => match val.as_bool() {
                Some(b) if k == "sounds" => f.sounds = Some(b),
                Some(b) => f.animations = Some(b),
                None => warn!(key = %k, "look.json value ignored: expected true or false"),
            },
            "home" => match val.as_object() {
                Some(home) => {
                    for (hk, hv) in home {
                        match hk.as_str() {
                            "layout" => f.home_layout = spelled(hv, "home.layout"),
                            "today" => f.today = spelled(hv, "home.today"),
                            "cards" => f.cards = cards(hv),
                            "places" => {
                                let (places, bad) = crate::grid::parse_lenient(hv);
                                for e in bad {
                                    warn!(%e, "look.json home.places value ignored");
                                }
                                f.places = Some(places);
                            }
                            other => warn!(key = %other, "unknown look.json home key ignored"),
                        }
                    }
                }
                None => warn!("look.json home ignored: expected an object"),
            },
            other => warn!(key = %other, "unknown look.json key ignored"),
        }
    }
    Ok(f)
}

/// read the file; a missing file is `Missing`, anything unreadable `Invalid`
pub fn read_look(path: &Path) -> LookState {
    match std::fs::read_to_string(path) {
        Ok(text) => match parse_look(&text) {
            Ok(f) => LookState::Valid(f),
            Err(e) => LookState::Invalid(e),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => LookState::Missing,
        Err(e) => LookState::Invalid(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(text: &str) -> Look {
        Look::resolve(Some(&parse_look(text).unwrap()))
    }

    #[test]
    fn empty_object_is_berry() {
        assert_eq!(look("{}"), Look::preset(Preset::Berry));
        assert_eq!(Look::resolve(None), Look::default());
        assert_eq!(Look::default(), Look::preset(Preset::Berry));
    }

    #[test]
    fn berry_defaults() {
        let l = Look::default();
        assert_eq!(l.text_scale, 1.0);
        assert_eq!(l.density, Density::Normal);
        assert_eq!(l.radius, 1.0);
        assert_eq!(l.nav, Nav::Auto);
        assert_eq!(l.home_layout, HomeLayout::Split);
        assert_eq!(l.today, TodaySide::Right);
        assert_eq!(
            l.cards,
            vec![Card::Suggest, Card::Reply, Card::LastChat, Card::Link]
        );
        assert_eq!(l.orb, Orb::Cookie);
        assert!(l.animations);
        assert!(l.sounds);
    }

    #[test]
    fn sounds_key_read_and_bad_value_skipped() {
        assert!(!look(r#"{"sounds":false}"#).sounds);
        assert!(look(r#"{"sounds":"quiet"}"#).sounds);
    }

    #[test]
    fn night_preset_then_overrides() {
        let l = look(r#"{"preset":"night","nav":"rail"}"#);
        assert_eq!(l.preset, Preset::Night);
        assert_eq!(l.nav, Nav::Rail);
        assert_eq!(l.orb, Orb::Sphere);
        assert_eq!(l.home_layout, HomeLayout::Center);
        assert_eq!(l.today, TodaySide::Hidden);
    }

    #[test]
    fn values_are_clamped() {
        let l = look(r#"{"text_scale":9,"radius":0.1}"#);
        assert_eq!(l.text_scale, 1.3);
        assert_eq!(l.radius, 0.5);
        let l = look(r#"{"text_scale":0.1,"radius":7}"#);
        assert_eq!(l.text_scale, 0.85);
        assert_eq!(l.radius, 1.5);
    }

    #[test]
    fn wrong_type_skips_only_that_key() {
        let l = look(r#"{"text_scale":"big","density":"comfy","orb":5,"animations":"no"}"#);
        assert_eq!(l.text_scale, 1.0);
        assert_eq!(l.density, Density::Comfy);
        assert_eq!(l.orb, Orb::Cookie);
        assert!(l.animations);
    }

    #[test]
    fn unknown_cards_dropped_duplicates_kept_once() {
        let l = look(r#"{"home":{"cards":["reply","weather","reply","suggest"]}}"#);
        assert_eq!(l.cards, vec![Card::Reply, Card::Suggest]);
        let l = look(r#"{"home":{"cards":[]}}"#);
        assert!(l.cards.is_empty());
    }

    #[test]
    fn home_nested_keys() {
        let l = look(r#"{"home":{"layout":"center","today":"left","cards":["link"]}}"#);
        assert_eq!(l.home_layout, HomeLayout::Center);
        assert_eq!(l.today, TodaySide::Left);
        assert_eq!(l.cards, vec![Card::Link]);
    }

    #[test]
    fn enum_spellings_round_trip() {
        for s in ["auto", "drawer", "rail", "dock"] {
            assert_eq!(s.parse::<Nav>().unwrap().as_str(), s);
        }
        for s in ["suggest", "reply", "last_chat", "link"] {
            assert_eq!(s.parse::<Card>().unwrap().as_str(), s);
        }
        assert!("sideways".parse::<Nav>().is_err());
    }

    #[test]
    fn cards_accept_block_ids() {
        let c: Card = "block:weather-1".parse().unwrap();
        assert_eq!(c, Card::Block("weather-1".into()));
        assert_eq!(c.as_str(), "block:weather-1");
        let l = look(r#"{"home":{"cards":["block:w","reply","block:w"]}}"#);
        assert_eq!(l.cards, vec![Card::Block("w".into()), Card::Reply]);
    }

    #[test]
    fn cards_reject_bad_block_id() {
        for bad in ["block:", "block:../x", "block:W", "block:-a", "block:a/b"] {
            assert!(bad.parse::<Card>().is_err(), "{bad}");
        }
        assert!(valid_block_id("a-1"));
        assert!(!valid_block_id(&"a".repeat(33)));
    }

    #[test]
    fn not_an_object_is_invalid() {
        assert!(parse_look("[1]").is_err());
        assert!(parse_look("{").is_err());
    }

    #[test]
    fn read_states() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("look.json");
        assert_eq!(read_look(&p), LookState::Missing);
        std::fs::write(&p, "{").unwrap();
        assert!(matches!(read_look(&p), LookState::Invalid(_)));
        std::fs::write(&p, r#"{"orb":"sphere"}"#).unwrap();
        let LookState::Valid(f) = read_look(&p) else {
            panic!("valid")
        };
        assert_eq!(f.orb, Some(Orb::Sphere));
    }

    #[test]
    fn env_overrides_path() {
        // the only test touching this variable
        std::env::set_var("VYNKOR_LOOK_FILE", "/x/look.json");
        assert_eq!(config_look_path(), std::path::PathBuf::from("/x/look.json"));
        std::env::remove_var("VYNKOR_LOOK_FILE");
        assert!(config_look_path().ends_with("vynkor/look.json"));
    }
}
