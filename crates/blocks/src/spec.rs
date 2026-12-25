//! `block.json`: what a block reads and what its buttons do

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

use crate::lang::Lang;

/// plugin actions a block may read from: low risk and read-only
pub const SOURCES: &[&str] = &[
    "weather_now",
    "weather_forecast",
    "event_upcoming",
    "event_list",
    "task_list",
    "tasks_status",
    "rss_articles",
    "metrics_latest",
    "sys_info",
    "sys_battery",
    "sys_volume",
    "sys_brightness",
    "media_status",
    "note_list",
    "uptime_status",
    "uptime_list",
];

/// plugin actions a block button may run directly: low risk, change no data
pub const BUTTON_ACTIONS: &[&str] = &[
    "media_play_pause",
    "media_play",
    "media_pause",
    "media_next",
    "media_prev",
];

/// inputs every block gets without asking
pub const BUILTINS: &[&str] = &[
    "now-time",
    "now-date",
    "weekday",
    "minute",
    "status",
    "last-reply",
    "last-chat-title",
    "loading",
    "error",
];

pub const MAX_SLINT: usize = 32 * 1024;
pub const MAX_SPEC: usize = 8 * 1024;
pub const MAX_BLOCKS: usize = 8;
/// a plugin answer longer than this is treated as an error
pub const MAX_ANSWER: usize = 64 * 1024;
/// pictures one block may carry in `images`
pub const MAX_IMAGES: usize = 6;
/// file types a block picture may be
pub const IMAGE_TYPES: &[&str] = &["png", "jpg", "jpeg", "svg"];
const MAX_TITLE: usize = 60;
/// words a widget brings in several languages
const MAX_TEXTS: usize = 24;

/// one text, or the same text in several languages (`{"en": .., "ru": ..}`)
#[derive(Debug, Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(untagged)]
pub enum Words {
    One(String),
    Many(BTreeMap<String, String>),
}

impl Words {
    pub fn pick(&self, lang: Lang) -> &str {
        match self {
            Words::One(s) => s,
            Words::Many(m) => m
                .get(lang.code())
                .or_else(|| m.get("en"))
                .or_else(|| m.values().next())
                .map_or("", String::as_str),
        }
    }
}

/// the plugin that answers a source action
pub fn source_plugin(action: &str) -> Option<&'static str> {
    Some(match action.split('_').next()? {
        "weather" => "weather",
        "event" => "calendar",
        "task" | "tasks" => "tasks",
        "rss" => "rss",
        "metrics" => "metrics",
        "sys" => "system",
        "media" => "media",
        "note" => "notes",
        "uptime" => "uptime",
        _ => return None,
    })
}
const MIN_EVERY: Duration = Duration::from_secs(60);
const MIN_EVERY_WEATHER: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, PartialEq)]
pub struct BlockSpec {
    pub title: String,
    pub card: CardStyle,
    pub sources: BTreeMap<String, Source>,
    pub fields: BTreeMap<String, Field>,
    pub buttons: BTreeMap<String, Button>,
    /// property name → picture file (in the blocks' picture store)
    pub images: BTreeMap<String, String>,
    /// property name → a text in the window's language
    pub texts: BTreeMap<String, String>,
}

impl BlockSpec {
    /// the plugins its sources ask, each once
    pub fn plugins(&self) -> Vec<&'static str> {
        let mut all: Vec<_> = self
            .sources
            .values()
            .filter_map(|s| source_plugin(&s.action))
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// what the card around a block looks like
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardStyle {
    /// the quiet card every «Today» card has
    #[default]
    Plain,
    /// secondary container color
    Tonal,
    /// primary container color, for one block that should stand out
    Accent,
    /// no fill, a thin outline
    Outline,
    /// nothing: no fill, no padding, the block sits on the app background
    None,
}

impl CardStyle {
    pub const ALL: &[(&str, CardStyle)] = &[
        ("plain", CardStyle::Plain),
        ("tonal", CardStyle::Tonal),
        ("accent", CardStyle::Accent),
        ("outline", CardStyle::Outline),
        ("none", CardStyle::None),
    ];

    pub fn name(self) -> &'static str {
        CardStyle::ALL
            .iter()
            .find(|(_, c)| *c == self)
            .map(|(n, _)| *n)
            .unwrap_or("plain")
    }

    pub fn parse(s: &str) -> Option<CardStyle> {
        CardStyle::ALL
            .iter()
            .find(|(n, _)| *n == s)
            .map(|(_, c)| *c)
    }
}

/// how a time is written
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeFormat {
    /// a strftime pattern like `%H:%M`
    Pattern(String),
    /// "in 15 min", "5 min ago"
    Relative,
}

/// one value inside each list element
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    /// read the value as a time and write it this way
    pub time: Option<TimeFormat>,
    /// write a number without its fraction
    pub round: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub action: String,
    pub params: serde_json::Value,
    pub every: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub from: String,
    pub path: String,
    pub kind: FieldKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Text,
    Number,
    Bool,
    /// a moment (ms or s since 1970, or RFC 3339), written as text
    Time(TimeFormat),
    /// a local picture: a path or a `file://` URL in the answer
    Image,
    /// item name → where inside each list element
    List(BTreeMap<String, Item>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Button {
    Action(String),
    /// send a phrase to the assistant; `speak`: read the answer aloud
    Say {
        text: String,
        speak: bool,
    },
    Open(Screen),
    /// the page of plugin `slug` in the Store
    OpenPlugin(String),
    /// the chat named `title`, made with the first message; `say`: a phrase sent into it
    Chat {
        title: String,
        say: Option<String>,
    },
    /// fetch this block's sources now
    Refresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Chats,
    Plugins,
    Store,
    Devices,
    Settings,
    /// one page of the settings
    SettingsPage(SettingsPage),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Look,
    Home,
    Voice,
    Permissions,
    Shortcuts,
    Account,
}

impl SettingsPage {
    pub const ALL: [(&'static str, SettingsPage); 7] = [
        ("settings/general", SettingsPage::General),
        ("settings/look", SettingsPage::Look),
        ("settings/home", SettingsPage::Home),
        ("settings/voice", SettingsPage::Voice),
        ("settings/permissions", SettingsPage::Permissions),
        ("settings/shortcuts", SettingsPage::Shortcuts),
        ("settings/account", SettingsPage::Account),
    ];
}

impl Screen {
    pub fn parse(s: &str) -> Option<Screen> {
        Some(match s {
            "home" => Screen::Home,
            "chats" => Screen::Chats,
            "plugins" => Screen::Plugins,
            "store" => Screen::Store,
            "devices" => Screen::Devices,
            "settings" => Screen::Settings,
            page => {
                let (_, p) = SettingsPage::ALL.iter().find(|(n, _)| *n == page)?;
                Screen::SettingsPage(*p)
            }
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Screen::Home => "home",
            Screen::Chats => "chats",
            Screen::Plugins => "plugins",
            Screen::Store => "store",
            Screen::Devices => "devices",
            Screen::Settings => "settings",
            Screen::SettingsPage(p) => SettingsPage::ALL
                .iter()
                .find(|(_, x)| *x == p)
                .map_or("settings", |(n, _)| n),
        }
    }
}

/// everything `open` takes
pub fn screens() -> Vec<&'static str> {
    ["home", "chats", "plugins", "store", "devices", "settings"]
        .into_iter()
        .chain(SettingsPage::ALL.iter().map(|(n, _)| *n))
        .chain(["plugin/<name>"])
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpec {
    title: Words,
    #[serde(default)]
    card: Option<String>,
    #[serde(default)]
    texts: BTreeMap<String, Words>,
    #[serde(default)]
    images: BTreeMap<String, String>,
    #[serde(default)]
    sources: BTreeMap<String, RawSource>,
    #[serde(default)]
    fields: BTreeMap<String, RawField>,
    #[serde(default)]
    buttons: BTreeMap<String, RawButton>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    action: String,
    #[serde(default)]
    params: Option<serde_json::Value>,
    every: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
enum RawKind {
    Text,
    Number,
    Bool,
    Time,
    Image,
    List,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawItem {
    Path(String),
    Full {
        path: String,
        #[serde(default)]
        time: Option<String>,
        /// a number without its fraction
        #[serde(default)]
        round: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawField {
    from: String,
    path: String,
    #[serde(rename = "type")]
    kind: RawKind,
    #[serde(default)]
    item: Option<BTreeMap<String, RawItem>>,
    #[serde(default)]
    format: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawButton {
    action: Option<String>,
    say: Option<Words>,
    open: Option<String>,
    chat: Option<Words>,
    #[serde(default)]
    speak: Option<bool>,
    #[serde(default)]
    refresh: Option<bool>,
}

fn time_format(s: Option<&str>) -> Result<TimeFormat, String> {
    match s {
        None => Ok(TimeFormat::Pattern("%H:%M".into())),
        Some("relative") => Ok(TimeFormat::Relative),
        Some(p) => {
            use chrono::format::{Item, StrftimeItems};
            if p.is_empty() || p.len() > 40 || StrftimeItems::new(p).any(|i| i == Item::Error) {
                Err(format!(
                    "format {p:?} is not a strftime pattern like \"%H:%M\" or \"relative\""
                ))
            } else {
                Ok(TimeFormat::Pattern(p.to_string()))
            }
        }
    }
}

/// a picture file name: `name.png`, lowercase, no folders
pub fn valid_image_file(f: &str) -> bool {
    let Some((stem, ext)) = f.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && stem.len() <= 64
        && stem
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && IMAGE_TYPES.contains(&ext)
}

/// a block id: lowercase letters, digits and dashes, 1..=32, not starting with a dash
pub fn valid_id(id: &str) -> bool {
    theme::valid_block_id(id)
}

/// a name that becomes a Slint property: starts with a letter
fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase()) && valid_id(name)
}

/// "15m", "2h"
fn parse_every(s: &str) -> Option<Duration> {
    let (n, unit) = s.split_at(s.len().checked_sub(1)?);
    let n: u64 = n.parse().ok()?;
    let secs = match unit {
        "m" => n.checked_mul(60)?,
        "h" => n.checked_mul(3600)?,
        _ => return None,
    };
    Some(Duration::from_secs(secs))
}

fn pointer(p: &str) -> bool {
    p.is_empty() || p.starts_with('/')
}

/// read and check a `block.json`; the error names the key at fault
pub fn parse_spec(json: &str) -> Result<BlockSpec, String> {
    parse_spec_in(json, crate::lang::current())
}

/// [`parse_spec`] with the language given
pub fn parse_spec_in(json: &str, lang: Lang) -> Result<BlockSpec, String> {
    if json.len() > MAX_SPEC {
        return Err(format!(
            "block.json is {} bytes, the limit is {MAX_SPEC}",
            json.len()
        ));
    }
    let raw: RawSpec = serde_json::from_str(json).map_err(|e| format!("block.json: {e}"))?;
    let title = raw.title.pick(lang).trim().to_string();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(format!("title must be 1..={MAX_TITLE} characters"));
    }
    let card = match raw.card.as_deref() {
        None => CardStyle::Plain,
        Some(c) => CardStyle::parse(c).ok_or_else(|| {
            let names: Vec<&str> = CardStyle::ALL.iter().map(|(n, _)| *n).collect();
            format!("card {c:?} is not one of {}", names.join(", "))
        })?,
    };

    let mut sources = BTreeMap::new();
    for (key, s) in raw.sources {
        if !valid_name(&key) {
            return Err(format!(
                "source name {key:?}: use lowercase letters, digits and dashes"
            ));
        }
        if !SOURCES.contains(&s.action.as_str()) {
            return Err(format!(
                "source {key:?}: {:?} is not allowed; allowed: {}",
                s.action,
                SOURCES.join(", ")
            ));
        }
        let every = parse_every(&s.every).ok_or_else(|| {
            format!(
                "source {key:?}: every {:?} is not like \"15m\" or \"2h\"",
                s.every
            )
        })?;
        let min = if s.action.starts_with("weather_") {
            MIN_EVERY_WEATHER
        } else {
            MIN_EVERY
        };
        if every < min {
            return Err(format!(
                "source {key:?}: every {:?} is too often, at least {}m",
                s.every,
                min.as_secs() / 60
            ));
        }
        let params = s.params.unwrap_or_else(|| serde_json::json!({}));
        if !params.is_object() {
            return Err(format!("source {key:?}: params must be an object"));
        }
        sources.insert(
            key,
            Source {
                action: s.action,
                params,
                every,
            },
        );
    }

    let mut fields = BTreeMap::new();
    for (name, f) in raw.fields {
        if !valid_name(&name) || name == "press" {
            return Err(format!(
                "field name {name:?}: use lowercase letters, digits and dashes"
            ));
        }
        if BUILTINS.contains(&name.as_str()) {
            return Err(format!(
                "field name {name:?} is a built-in input; pick another"
            ));
        }
        if !sources.contains_key(&f.from) {
            return Err(format!("field {name:?}: no source {:?}", f.from));
        }
        if !pointer(&f.path) {
            return Err(format!(
                "field {name:?}: path {:?} must start with /",
                f.path
            ));
        }
        if f.format.is_some() && !matches!(f.kind, RawKind::Time) {
            return Err(format!("field {name:?}: only a time takes \"format\""));
        }
        let kind = match (f.kind, f.item) {
            (RawKind::List, Some(raw_item)) if !raw_item.is_empty() => {
                let mut item = BTreeMap::new();
                for (k, ri) in raw_item {
                    if !valid_name(&k) {
                        return Err(format!(
                            "field {name:?}: item name {k:?} is not a valid name"
                        ));
                    }
                    let (path, time, round) = match ri {
                        RawItem::Path(p) => (p, None, false),
                        RawItem::Full { path, time, round } => (path, time, round),
                    };
                    if round && time.is_some() {
                        return Err(format!(
                            "field {name:?}: item {k:?}: give time or round, not both"
                        ));
                    }
                    let time = time
                        .map(|t| time_format(Some(&t)))
                        .transpose()
                        .map_err(|e| format!("field {name:?}: item {k:?}: {e}"))?;
                    if !pointer(&path) {
                        return Err(format!(
                            "field {name:?}: item path {path:?} must start with /"
                        ));
                    }
                    item.insert(k, Item { path, time, round });
                }
                FieldKind::List(item)
            }
            (RawKind::List, _) => return Err(format!("field {name:?}: a list needs \"item\"")),
            (_, Some(_)) => return Err(format!("field {name:?}: only a list takes \"item\"")),
            (RawKind::Text, None) => FieldKind::Text,
            (RawKind::Number, None) => FieldKind::Number,
            (RawKind::Bool, None) => FieldKind::Bool,
            (RawKind::Image, None) => FieldKind::Image,
            (RawKind::Time, None) => FieldKind::Time(
                time_format(f.format.as_deref()).map_err(|e| format!("field {name:?}: {e}"))?,
            ),
        };
        fields.insert(
            name,
            Field {
                from: f.from,
                path: f.path,
                kind,
            },
        );
    }

    let mut buttons = BTreeMap::new();
    for (name, b) in raw.buttons {
        if !valid_name(&name) {
            return Err(format!(
                "button name {name:?}: use lowercase letters, digits and dashes"
            ));
        }
        if b.speak.is_some() && (b.say.is_none() || b.chat.is_some()) {
            return Err(format!(
                "button {name:?}: only a say button without a chat takes \"speak\""
            ));
        }
        if let Some(chat) = &b.chat {
            if b.action.is_some() || b.open.is_some() || b.refresh.is_some() {
                return Err(format!("button {name:?}: a chat goes only with \"say\""));
            }
            let title = chat.pick(lang).trim().to_string();
            if title.is_empty() || title.chars().count() > MAX_TITLE {
                return Err(format!(
                    "button {name:?}: the chat's name must be 1..={MAX_TITLE} characters"
                ));
            }
            let say = b.say.as_ref().map(|s| s.pick(lang).trim().to_string());
            if say.as_deref() == Some("") {
                return Err(format!("button {name:?}: say is empty"));
            }
            buttons.insert(name, Button::Chat { title, say });
            continue;
        }
        let button = match (b.action, b.say, b.open, b.refresh) {
            (None, None, None, Some(true)) => Button::Refresh,
            (Some(a), None, None, None) => {
                if !BUTTON_ACTIONS.contains(&a.as_str()) {
                    return Err(format!(
                        "button {name:?}: {a:?} is not allowed; allowed: {}; for anything else use \"say\"",
                        BUTTON_ACTIONS.join(", ")
                    ));
                }
                Button::Action(a)
            }
            (None, Some(s), None, None) if !s.pick(lang).trim().is_empty() => Button::Say {
                text: s.pick(lang).trim().to_string(),
                speak: b.speak.unwrap_or(false),
            },
            (None, None, Some(o), None) => match o.strip_prefix("plugin/") {
                Some(slug) if valid_id(slug) => Button::OpenPlugin(slug.to_string()),
                _ => Button::Open(Screen::parse(&o).ok_or_else(|| {
                    format!(
                        "button {name:?}: no screen {o:?}; there are {}",
                        screens().join(", ")
                    )
                })?),
            },
            _ => {
                return Err(format!(
                    "button {name:?}: give exactly one of action, say (not empty), chat, open or \"refresh\": true"
                ))
            }
        };
        buttons.insert(name, button);
    }

    if raw.texts.len() > MAX_TEXTS {
        return Err(format!("at most {MAX_TEXTS} texts per block"));
    }
    let mut texts = BTreeMap::new();
    for (name, words) in raw.texts {
        if !valid_name(&name) || BUILTINS.contains(&name.as_str()) || name == "press" {
            return Err(format!("text name {name:?} is not a valid name"));
        }
        if fields.contains_key(&name) || raw.images.contains_key(&name) {
            return Err(format!("{name:?} is both a text and a field or an image"));
        }
        texts.insert(name, words.pick(lang).to_string());
    }

    if raw.images.len() > MAX_IMAGES {
        return Err(format!("at most {MAX_IMAGES} images per block"));
    }
    for (name, file) in &raw.images {
        if !valid_name(name) || BUILTINS.contains(&name.as_str()) || name == "press" {
            return Err(format!(
                "image name {name:?}: use lowercase letters, digits and dashes, not a built-in"
            ));
        }
        if fields.contains_key(name) {
            return Err(format!("image name {name:?} is also a field; pick another"));
        }
        if !valid_image_file(file) {
            return Err(format!(
                "image {name:?}: file {file:?} must be like \"cat.png\" ({})",
                IMAGE_TYPES.join(", ")
            ));
        }
    }

    Ok(BlockSpec {
        texts,
        title,
        card,
        sources,
        fields,
        buttons,
        images: raw.images,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const EXAMPLE: &str = r#"{
      "title": "Weather and tomorrow",
      "sources": {
        "w": { "action": "weather_now", "every": "15m" },
        "e": { "action": "event_upcoming", "params": { "days": 1 }, "every": "5m" }
      },
      "fields": {
        "temp":   { "from": "w", "path": "/current/temperature_2m", "type": "number" },
        "events": { "from": "e", "path": "/events", "type": "list",
                    "item": { "title": "/summary", "when": "/start" } }
      },
      "buttons": {
        "pause":  { "action": "media_play_pause" },
        "plan":   { "say": "What do I have tomorrow?" },
        "chats":  { "open": "chats" }
      }
    }"#;

    fn with_source(action: &str, every: &str) -> String {
        format!(r#"{{"title":"t","sources":{{"s":{{"action":"{action}","every":"{every}"}}}}}}"#)
    }

    #[test]
    fn parses_the_spec_example() {
        let s = parse_spec(EXAMPLE).unwrap();
        assert_eq!(s.title, "Weather and tomorrow");
        assert_eq!(s.sources["w"].every, Duration::from_secs(15 * 60));
        assert_eq!(s.sources["e"].params, serde_json::json!({"days": 1}));
        assert_eq!(s.sources["w"].params, serde_json::json!({}));
        assert_eq!(s.fields["temp"].kind, FieldKind::Number);
        let item: BTreeMap<String, Item> = [("title", "/summary"), ("when", "/start")]
            .into_iter()
            .map(|(a, b)| {
                (
                    a.to_string(),
                    Item {
                        path: b.to_string(),
                        time: None,
                        round: false,
                    },
                )
            })
            .collect();
        assert_eq!(s.fields["events"].kind, FieldKind::List(item));
        assert_eq!(
            s.buttons["pause"],
            Button::Action("media_play_pause".into())
        );
        assert_eq!(
            s.buttons["plan"],
            Button::Say {
                text: "What do I have tomorrow?".into(),
                speak: false
            }
        );
        assert_eq!(s.buttons["chats"], Button::Open(Screen::Chats));
    }

    #[test]
    fn rejects_unknown_source() {
        let e = parse_spec(&with_source("email_list", "5m")).unwrap_err();
        assert!(e.contains("email_list"), "{e}");
    }

    #[test]
    fn rejects_button_that_writes() {
        let j = r#"{"title":"t","buttons":{"x":{"action":"task_delete"}}}"#;
        let e = parse_spec(j).unwrap_err();
        assert!(e.contains("task_delete"), "{e}");
    }

    #[test]
    fn weather_every_at_least_10m() {
        assert!(parse_spec(&with_source("weather_now", "5m")).is_err());
        assert!(parse_spec(&with_source("weather_forecast", "10m")).is_ok());
        assert!(parse_spec(&with_source("event_list", "1m")).is_ok());
        assert!(parse_spec(&with_source("event_list", "30s")).is_err());
        assert!(parse_spec(&with_source("event_list", "0m")).is_err());
        assert_eq!(
            parse_spec(&with_source("event_list", "2h"))
                .unwrap()
                .sources["s"]
                .every,
            Duration::from_secs(7200)
        );
    }

    #[test]
    fn field_must_name_a_source() {
        let j = r#"{"title":"t","fields":{"a":{"from":"x","path":"/a","type":"text"}}}"#;
        let e = parse_spec(j).unwrap_err();
        assert!(e.contains('x'), "{e}");
    }

    #[test]
    fn field_name_cannot_shadow_builtin() {
        let j = r#"{"title":"t","sources":{"s":{"action":"sys_info","every":"1m"}},
            "fields":{"status":{"from":"s","path":"/a","type":"text"}}}"#;
        let e = parse_spec(j).unwrap_err();
        assert!(e.contains("status"), "{e}");
    }

    #[test]
    fn field_and_button_names_are_slint_names() {
        let j = r#"{"title":"t","sources":{"s":{"action":"sys_info","every":"1m"}},
            "fields":{"Bad Name":{"from":"s","path":"/a","type":"text"}}}"#;
        assert!(parse_spec(j).is_err());
        let j = r#"{"title":"t","sources":{"s":{"action":"sys_info","every":"1m"}},
            "fields":{"cpu-load":{"from":"s","path":"/a","type":"number"}}}"#;
        assert!(parse_spec(j).is_ok());
    }

    #[test]
    fn rejects_big_spec() {
        let big = format!(r#"{{"title":"{}"}}"#, "a".repeat(9 * 1024));
        assert!(parse_spec(&big).is_err());
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(parse_spec(r#"{"title":"t","colour":"red"}"#).is_err());
        assert!(parse_spec(
            r#"{"title":"t","fields":{"a":{"from":"s","path":"/a","type":"date"}}}"#
        )
        .is_err());
    }

    #[test]
    fn ids() {
        assert!(valid_id("weather-1"));
        assert!(valid_id("a"));
        assert!(!valid_id("Weather"));
        assert!(!valid_id("-a"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
        assert!(!valid_id(&"a".repeat(33)));
        assert!(valid_id(&"a".repeat(32)));
    }

    #[test]
    fn exactly_one_button_kind() {
        let two = r#"{"title":"t","buttons":{"x":{"say":"hi","open":"chats"}}}"#;
        assert!(parse_spec(two).is_err());
        let none = r#"{"title":"t","buttons":{"x":{}}}"#;
        assert!(parse_spec(none).is_err());
        let bad_screen = r#"{"title":"t","buttons":{"x":{"open":"kitchen"}}}"#;
        assert!(parse_spec(bad_screen).is_err());
        let empty_say = r#"{"title":"t","buttons":{"x":{"say":"  "}}}"#;
        assert!(parse_spec(empty_say).is_err());
    }

    fn src(extra: &str) -> String {
        format!(
            r#"{{"title":"t","sources":{{"s":{{"action":"event_list","every":"5m"}}}},{extra}}}"#
        )
    }

    #[test]
    fn card_style_defaults_to_plain() {
        assert_eq!(
            parse_spec(r#"{"title":"t"}"#).unwrap().card,
            CardStyle::Plain
        );
        for (name, c) in [
            ("tonal", CardStyle::Tonal),
            ("accent", CardStyle::Accent),
            ("outline", CardStyle::Outline),
            ("none", CardStyle::None),
        ] {
            let j = format!(r#"{{"title":"t","card":"{name}"}}"#);
            assert_eq!(parse_spec(&j).unwrap().card, c);
        }
        let e = parse_spec(r#"{"title":"t","card":"glass"}"#).unwrap_err();
        assert!(e.contains("glass") && e.contains("tonal"), "{e}");
    }

    #[test]
    fn time_fields_and_list_items() {
        let s = parse_spec(&src(
            r#""fields":{"at":{"from":"s","path":"/0/start_ms","type":"time"},
              "rel":{"from":"s","path":"/0/start_ms","type":"time","format":"relative"},
              "day":{"from":"s","path":"/0/start_ms","type":"time","format":"%a %d"},
              "ev":{"from":"s","path":"","type":"list",
                    "item":{"title":"/summary","when":{"path":"/start_ms","time":"%H:%M"}}}}"#,
        ))
        .unwrap();
        assert_eq!(
            s.fields["at"].kind,
            FieldKind::Time(TimeFormat::Pattern("%H:%M".into()))
        );
        assert_eq!(s.fields["rel"].kind, FieldKind::Time(TimeFormat::Relative));
        let FieldKind::List(item) = &s.fields["ev"].kind else {
            panic!()
        };
        assert_eq!(
            item["title"],
            Item {
                path: "/summary".into(),
                time: None,
                round: false,
            }
        );
        assert_eq!(item["when"].time, Some(TimeFormat::Pattern("%H:%M".into())));
        let bad = src(r#""fields":{"at":{"from":"s","path":"/a","type":"time","format":"%Q"}}"#);
        assert!(parse_spec(&bad).unwrap_err().contains("format"));
        let only_time =
            src(r#""fields":{"a":{"from":"s","path":"/a","type":"text","format":"%H"}}"#);
        assert!(parse_spec(&only_time).is_err());
    }

    #[test]
    fn image_field_kind() {
        let s = parse_spec(&src(
            r#""fields":{"cover":{"from":"s","path":"/art","type":"image"}}"#,
        ))
        .unwrap();
        assert_eq!(s.fields["cover"].kind, FieldKind::Image);
    }

    #[test]
    fn images_map_names_to_files() {
        let s =
            parse_spec(r#"{"title":"t","images":{"cat":"cat.png","logo":"a1b2.svg"}}"#).unwrap();
        assert_eq!(s.images["cat"], "cat.png");
        for bad in [
            r#"{"title":"t","images":{"cat":"cat.gif"}}"#,
            r#"{"title":"t","images":{"cat":"../x.png"}}"#,
            r#"{"title":"t","images":{"Cat":"cat.png"}}"#,
            r#"{"title":"t","images":{"status":"cat.png"}}"#,
        ] {
            assert!(parse_spec(bad).is_err(), "{bad}");
        }
        let many: String = (0..7)
            .map(|i| format!(r#""i{i}":"{i}.png""#))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_spec(&format!(r#"{{"title":"t","images":{{{many}}}}}"#)).is_err());
        let clash = src(
            r#""fields":{"cat":{"from":"s","path":"/a","type":"text"}},"images":{"cat":"c.png"}"#,
        );
        assert!(parse_spec(&clash).unwrap_err().contains("cat"));
    }

    #[test]
    fn say_is_quiet_unless_speak_and_refresh_button() {
        let s = parse_spec(
            r#"{"title":"t","buttons":{"a":{"say":"hi"},"b":{"say":"yo","speak":true},"r":{"refresh":true}}}"#,
        )
        .unwrap();
        assert_eq!(
            s.buttons["a"],
            Button::Say {
                text: "hi".into(),
                speak: false
            }
        );
        assert_eq!(
            s.buttons["b"],
            Button::Say {
                text: "yo".into(),
                speak: true
            }
        );
        assert_eq!(s.buttons["r"], Button::Refresh);
        assert!(
            parse_spec(r#"{"title":"t","buttons":{"x":{"open":"chats","speak":true}}}"#).is_err()
        );
        assert!(parse_spec(r#"{"title":"t","buttons":{"x":{"refresh":false}}}"#).is_err());
    }

    #[test]
    fn title_required_and_short() {
        assert!(parse_spec(r#"{"title":""}"#).is_err());
        assert!(parse_spec(&format!(r#"{{"title":"{}"}}"#, "a".repeat(61))).is_err());
    }
}
