//! what the Settings screen shows, as plain data: no Slint in here.
//!
//! Role, voice and hotkey are saved by app-core (`SettingsSet`); the hotkey applies
//! at once, the others after a restart. The theme is `theme.json`, which the window watches, so it
//! applies at once.

use std::path::Path;

use ipc_local::{Event, Request, Response};
use serde_json::Value;

/// the swatches the seed picker offers
pub const SWATCHES: [&str; 8] = [
    "#8A4A68", "#0B57D0", "#00796B", "#2E7D32", "#F9A825", "#E65100", "#C2185B", "#37474F",
];

/// which request an answer belongs to
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    SettingsGet,
    SettingsSet,
    /// the key of the speech recognition server went into the secrets vault
    SttKey,
    /// the wizard: the role was chosen
    ChooseRole(String),
    Join,
    ProbeOllama,
    /// the wizard: install the base plugins
    Basics,
    /// the wizard saved `onboarding: ai` after the basics; `true` = restart next
    BasicsSaved(bool),
    ApplyAi,
    TestAi,
    Finish,
    Restart,
    /// the app's own update
    Update,
    /// the Account card (its answers go to the account model only)
    Account(crate::account::AccountOp),
}

#[derive(Debug, Default)]
pub struct SettingsModel {
    /// the last `Settings` reply
    data: Option<Value>,
    /// the role the running app was started with
    running_role: String,
    restart_needed: bool,
    /// the last `Update` reply
    update: Value,
    pub error: String,
}

impl SettingsModel {
    pub fn apply_event(&mut self, ev: &Event) {
        if let Event::State { role, .. } = ev {
            self.running_role.clone_from(role);
        }
    }

    pub fn apply_response(&mut self, op: &Op, resp: &Response) {
        match (op, resp) {
            (Op::Update, Response::Update { data }) => self.update = data.clone(),
            (Op::SettingsGet, Response::Settings { data }) => {
                self.data = Some(data.clone());
                self.error.clear();
            }
            (Op::SettingsSet, Response::Ok { message }) => {
                self.error.clear();
                if message == "restart required" {
                    self.restart_needed = true;
                }
            }
            (_, Response::Error { message }) => self.error.clone_from(message),
            _ => {}
        }
    }

    fn value(&self, path: &[&str]) -> Option<&Value> {
        path.iter().try_fold(self.data.as_ref()?, |v, k| v.get(*k))
    }

    /// `host|client`, as saved
    pub fn role(&self) -> String {
        self.text(&["role"])
    }

    pub fn text(&self, path: &[&str]) -> String {
        self.value(path)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    pub fn flag(&self, path: &[&str]) -> bool {
        self.value(path).and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn update(&self) -> &Value {
        &self.update
    }

    /// the banner: something saved needs a restart, or the saved role is not
    /// the one this app runs as
    pub fn restart_banner(&self) -> bool {
        let role = self.role();
        self.restart_needed
            || (!role.is_empty() && !self.running_role.is_empty() && role != self.running_role)
    }

    pub fn set_request(patch: Value) -> Request {
        Request::SettingsSet { patch }
    }
}

/// the languages speech can be in, `(code, name)`; an empty code: detect it. A code from
/// a hand-edited config that is not in the list is added to it
pub fn speech_languages(saved: &str) -> Vec<(String, String)> {
    const NAMES: [(&str, &str); 16] = [
        ("ru", "Русский"),
        ("en", "English"),
        ("uz", "Oʻzbekcha"),
        ("kk", "Қазақша"),
        ("uk", "Українська"),
        ("be", "Беларуская"),
        ("tr", "Türkçe"),
        ("de", "Deutsch"),
        ("fr", "Français"),
        ("es", "Español"),
        ("it", "Italiano"),
        ("pt", "Português"),
        ("pl", "Polski"),
        ("zh", "中文"),
        ("ja", "日本語"),
        ("ko", "한국어"),
    ];
    let mut all = vec![(String::new(), crate::i18n::tr("Detect the language"))];
    all.extend(NAMES.map(|(c, n)| (c.to_string(), n.to_string())));
    if !all.iter().any(|l| l.0 == saved) {
        all.push((saved.to_string(), saved.to_string()));
    }
    all
}

/// `#RRGGBB` (the `#` may be left out), normalised to upper case
pub fn validate_seed(input: &str) -> Result<String, String> {
    let t = input.trim();
    let hex = t.strip_prefix('#').unwrap_or(t);
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(format!("#{}", hex.to_ascii_uppercase()))
    } else {
        Err("Enter a color as #RRGGBB, for example #6750A4".into())
    }
}

/// what `theme.json` says that the screen shows
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeView {
    pub seed: String,
    /// `light|dark|system`
    pub mode: String,
}

fn read_doc(path: &Path) -> serde_json::Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

pub fn read_theme(path: &Path) -> ThemeView {
    let doc = read_doc(path);
    let get = |k: &str| doc.get(k).and_then(Value::as_str).map(str::to_string);
    ThemeView {
        seed: get("seed").unwrap_or_default(),
        mode: get("mode")
            .filter(|m| ["light", "dark", "system"].contains(&m.as_str()))
            .unwrap_or_else(|| "system".into()),
    }
}

/// changes the seed and/or the mode, keeping every other key; atomic
pub fn write_theme(path: &Path, seed: Option<&str>, mode: Option<&str>) -> std::io::Result<()> {
    let bad = |m: String| std::io::Error::new(std::io::ErrorKind::InvalidInput, m);
    let mut doc = read_doc(path);
    if let Some(s) = seed {
        let s = validate_seed(s).map_err(bad)?;
        doc.insert("seed".into(), s.into());
    }
    if let Some(m) = mode {
        if !["light", "dark", "system"].contains(&m) {
            return Err(bad(format!("unknown mode `{m}`")));
        }
        doc.insert("mode".into(), m.into());
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| bad("the theme file has no directory".into()))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".theme.json.{}.tmp", std::process::id()));
    let body = serde_json::to_string_pretty(&Value::Object(doc))?;
    std::fs::write(&tmp, format!("{body}\n"))?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// removes `theme.json`: the system accent or the built-in color applies
pub fn reset_theme(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state(role: &str) -> Event {
        Event::State {
            role: role.into(),
            health: "ok".into(),
            title: String::new(),
            body: String::new(),
            listening: false,
            voice: String::new(),
            last_reply: String::new(),
            host: String::new(),
            diagnosis: String::new(),
            first_run: false,
            onboarding: "done".into(),
        }
    }

    fn settings(role: &str) -> Response {
        Response::Settings {
            data: json!({"role": role, "voice": {"language": "ru", "vad": true}, "hotkey": "F1"}),
        }
    }

    #[test]
    fn restart_banner_after_role_change() {
        let mut m = SettingsModel::default();
        m.apply_event(&state("host"));
        m.apply_response(&Op::SettingsGet, &settings("host"));
        assert!(!m.restart_banner());
        // the role was saved as client while the app still runs as host
        m.apply_response(&Op::SettingsGet, &settings("client"));
        assert!(m.restart_banner());
        assert_eq!(m.role(), "client");
        // a saved voice change asks for one too
        let mut m = SettingsModel::default();
        m.apply_event(&state("host"));
        m.apply_response(&Op::SettingsGet, &settings("host"));
        m.apply_response(
            &Op::SettingsSet,
            &Response::Ok {
                message: "restart required".into(),
            },
        );
        assert!(m.restart_banner());
        // an applied change does not
        let mut m = SettingsModel::default();
        m.apply_response(
            &Op::SettingsSet,
            &Response::Ok {
                message: "applied".into(),
            },
        );
        assert!(!m.restart_banner());
        // a refusal shows its reason
        m.apply_response(
            &Op::SettingsSet,
            &Response::Error {
                message: "invalid settings".into(),
            },
        );
        assert_eq!(m.error, "invalid settings");
    }

    #[test]
    fn values_come_from_the_saved_data() {
        let mut m = SettingsModel::default();
        m.apply_response(&Op::SettingsGet, &settings("host"));
        assert_eq!(m.text(&["voice", "language"]), "ru");
        assert!(m.flag(&["voice", "vad"]));
        assert_eq!(m.text(&["hotkey"]), "F1");
        assert_eq!(m.text(&["nope", "x"]), "");
    }

    #[test]
    fn a_language_from_a_hand_edited_config_stays_in_the_list() {
        assert_eq!(speech_languages("ru")[1].0, "ru");
        assert_eq!(speech_languages("")[0].0, "");
        let n = speech_languages("ru").len();
        assert_eq!(speech_languages("eo").len(), n + 1);
        assert_eq!(speech_languages("eo").last().unwrap().0, "eo");
    }

    #[test]
    fn seed_input_validation() {
        assert_eq!(validate_seed("#6750a4").unwrap(), "#6750A4");
        assert_eq!(validate_seed("  6750A4 ").unwrap(), "#6750A4");
        for bad in ["", "#", "#12345", "#1234567", "#GGGGGG", "red", "#67 50A4"] {
            assert!(validate_seed(bad).is_err(), "{bad}");
        }
        assert!(validate_seed("zzz").unwrap_err().contains("#RRGGBB"));
        for s in SWATCHES {
            assert_eq!(validate_seed(s).unwrap(), s);
        }
    }

    #[test]
    fn theme_file_keeps_other_keys_and_resets() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        assert_eq!(
            read_theme(&p),
            ThemeView {
                seed: String::new(),
                mode: "system".into()
            }
        );
        std::fs::write(&p, r##"{"light":{"primary":"#123456"},"mode":"dark"}"##).unwrap();
        write_theme(&p, Some("#0B57D0"), None).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["seed"], "#0B57D0");
        assert_eq!(v["mode"], "dark");
        assert_eq!(v["light"]["primary"], "#123456");
        write_theme(&p, None, Some("light")).unwrap();
        assert_eq!(
            read_theme(&p),
            ThemeView {
                seed: "#0B57D0".into(),
                mode: "light".into()
            }
        );
        // no tmp file is left, the file parses with the theme crate
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        assert!(theme::parse_theme(&std::fs::read_to_string(&p).unwrap()).is_ok());
        // a mode that does not exist is refused, nothing changes
        assert!(write_theme(&p, None, Some("sepia")).is_err());
        reset_theme(&p).unwrap();
        assert!(!p.exists());
        // resetting twice is fine
        reset_theme(&p).unwrap();
    }
}
