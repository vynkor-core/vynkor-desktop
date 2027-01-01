//! what the Settings screen shows, as plain data: no Slint in here.
//!
//! Role, voice and hotkey are saved by app-core (`SettingsSet`); voice and hotkey apply
//! at once, the role after a restart. The theme is `theme.json`, which the window watches, so it
//! applies at once.

use std::path::Path;

use ipc_local::{Event, Request, Response};
use serde_json::{json, Value};

use crate::i18n::{tr, trf};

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
    /// the wizard: the language was chosen
    ChooseLanguage,
    /// the wizard: the basic settings are done
    PrefsDone,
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
    /// what the assistant may do
    Access,
    /// what it asked for lately
    AccessLog,
    /// what it remembers, and about the person (answers go to the memory model only)
    Memory,
    /// the rules (answers go to their own model only)
    Automations,
    /// what the models cost
    Spending,
    /// Reflex: get the plugin and its model
    ReflexFetch,
    /// the Account card (its answers go to the account model only)
    Account(crate::account::AccountOp),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    /// comma separated
    pub heard: String,
    pub character: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NamesNote {
    pub text: String,
    pub alert: bool,
    /// the Store has what is missing
    pub need_plugin: bool,
}

/// what of Reflex is on this computer
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReflexFiles {
    /// `missing`, `fetching`, `ready` or `unsupported`
    pub state: String,
    pub percent: i32,
    /// megabytes
    pub done: i32,
    pub total: i32,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reflex {
    /// 0 off, 1 only watches, 2 on
    pub mode: i32,
    pub sure: f64,
    pub idle: i32,
    pub status: String,
    pub counts: String,
    pub error: String,
}

#[derive(Debug, Default)]
pub struct SettingsModel {
    /// the last `Settings` reply
    data: Option<Value>,
    /// the role the running app was started with
    running_role: String,
    /// how the voice is doing, as in `Event::State`
    voice: String,
    /// the last `Update` reply
    update: Value,
    /// the plugin is being installed, so nothing else tells about it yet
    reflex_asked: bool,
    pub error: String,
}

impl SettingsModel {
    pub fn apply_event(&mut self, ev: &Event) {
        if let Event::State { role, voice, .. } = ev {
            self.running_role.clone_from(role);
            self.voice.clone_from(voice);
        }
    }

    pub fn apply_response(&mut self, op: &Op, resp: &Response) {
        match (op, resp) {
            (Op::Update, Response::Update { data }) => self.update = data.clone(),
            (Op::SettingsGet, Response::Settings { data }) => {
                self.data = Some(data.clone());
                self.error.clear();
            }
            (Op::SettingsSet, Response::Ok { .. }) => self.error.clear(),
            (Op::ReflexFetch, Response::Ok { .. }) => {
                self.reflex_asked = false;
                self.error.clear();
            }
            (op, Response::Error { message }) => {
                if *op == Op::ReflexFetch {
                    self.reflex_asked = false;
                }
                self.error.clone_from(message);
            }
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

    /// the banner: what is saved differs from what runs. The app says so itself, so the
    /// banner goes away when a setting is put back
    pub fn restart_banner(&self) -> bool {
        let role = self.role();
        self.flag(&["restart_needed"])
            || (!role.is_empty() && !self.running_role.is_empty() && role != self.running_role)
    }

    /// megabytes still to download for a language, and whether it has a voice; None
    /// before the settings came
    pub fn models(&self, language: &str) -> Option<(u64, bool)> {
        let m = self.value(&["voice", "models", language])?;
        let tts = m["tts"].as_u64();
        Some((m["stt"].as_u64()? + tts.unwrap_or(0), tts.is_some()))
    }

    /// what the free models can do for a language; for the wizard, before it is saved
    pub fn language_note(&self, language: &str) -> String {
        let Some((mb, speaks)) = self.models(language) else {
            return String::new();
        };
        let download = if mb > 0 {
            trf(
                "The free speech models are downloaded in the background: {} MB.",
                &[&mb],
            )
        } else {
            tr("The free speech models are already here.")
        };
        if speaks {
            download
        } else {
            format!("{download} {}", no_voice())
        }
    }

    /// the voice being prepared, or why it does not work: the line and whether it is bad
    pub fn voice_progress(&self) -> Option<(String, bool)> {
        let v = self.voice.as_str();
        if let Some(p) = v.strip_prefix("downloading ") {
            return Some((trf("Downloading the speech models: {}", &[&p]), false));
        }
        if let Some(why) = v.strip_prefix("unavailable: ") {
            return Some((trf("Speech does not work now: {}", &[&why]), true));
        }
        match v {
            "unpacking" => Some((tr("Unpacking the speech models…"), false)),
            "preparing" => Some((tr("Preparing voice…"), false)),
            _ => None,
        }
    }

    /// the line under the language of speech
    pub fn voice_note(&self) -> (String, bool) {
        if let Some(p) = self.voice_progress() {
            return p;
        }
        let local = |k| self.text(&["voice", k]) == "sherpa";
        let language = self.text(&["voice", "language"]);
        let builtin = local("stt_provider") && self.flag(&["voice", "stt_builtin"]);
        let note = if local("tts_provider") && self.models(&language).is_some_and(|m| !m.1) {
            no_voice()
        } else if language.is_empty() && builtin {
            tr("Belarusian, English, French, German, Italian, Polish, Russian, Spanish and Ukrainian are told apart. Choose a language to have it read out in its own voice.")
        } else {
            tr("Another language downloads its own speech models")
        };
        (note, false)
    }

    pub fn agents(&self) -> Vec<Agent> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        self.value(&["assistants", "list"])
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|a| Agent {
                id: text(&a["id"]),
                name: text(&a["name"]),
                heard: a["heard"]
                    .as_array()
                    .map(|h| h.iter().map(text).collect::<Vec<_>>().join(", "))
                    .unwrap_or_default(),
                character: text(&a["character"]),
            })
            .collect()
    }

    /// the saved agents with `change` made to their list; what this screen does not show
    /// stays as it is
    fn agents_patch(&self, change: impl FnOnce(&mut Vec<Value>)) -> Value {
        let mut list = self
            .value(&["assistants", "list"])
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        change(&mut list);
        let listen = self.flag(&["assistants", "listen"]) && !list.is_empty();
        json!({"assistants": {"listen": listen, "list": list}})
    }

    /// `id` is a new one or a saved agent's
    pub fn save_agent(&self, id: &str, name: &str, heard: &str, character: &str) -> Value {
        let heard: Vec<&str> = heard
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .collect();
        self.agents_patch(|list| {
            let at = list.iter().position(|a| a["id"] == id).unwrap_or_else(|| {
                list.push(json!({ "id": id }));
                list.len() - 1
            });
            list[at]["name"] = name.trim().into();
            list[at]["heard"] = json!(heard);
            list[at]["character"] = character.trim().into();
        })
    }

    pub fn remove_agent(&self, id: &str) -> Value {
        self.agents_patch(|list| list.retain(|a| a["id"] != id))
    }

    /// somebody's first agent: made and listened for in one step
    pub fn first_agent(&self, id: &str, name: &str) -> Value {
        let mut p = self.save_agent(id, name, "", "");
        p["assistants"]["listen"] = true.into();
        p
    }

    /// a name to offer, written the way the person speaks
    pub fn first_name(&self) -> &'static str {
        match self.text(&["voice", "language"]).as_str() {
            "ru" | "uk" | "be" | "kk" => "Джарвис",
            _ => "Jarvis",
        }
    }

    /// the name the microphone waits for now, if it does
    pub fn waits_for(&self) -> Option<String> {
        let waits = self.text(&["assistants", "state", "state"]) == "waiting";
        let first = self.agents().into_iter().next()?;
        waits.then_some(first.name)
    }

    pub fn listen_for_names(&self, on: bool) -> Value {
        let mut p = self.agents_patch(|_| {});
        p["assistants"]["listen"] = on.into();
        p
    }

    /// how waiting for a name goes
    pub fn names_note(&self) -> NamesNote {
        let at = |k| self.text(&["assistants", "state", k]);
        let (state, detail) = (at("state"), at("detail"));
        let note = |text: String, alert, need_plugin| NamesNote {
            text,
            alert,
            need_plugin,
        };
        match state.as_str() {
            "waiting" => note(
                match self.waits_for() {
                    Some(n) => trf(
                        "Ready. Say “{}”, wait for the sound and ask. Or in one go: “{}, what time is it?”",
                        &[&n, &n],
                    ),
                    None => String::new(),
                },
                false,
                false,
            ),
            "preparing" if detail.is_empty() => note(tr("Getting ready to listen…"), false, false),
            "preparing" => note(
                trf("Downloading the model that hears names: {}%", &[&detail]),
                false,
                false,
            ),
            "no_plugin" => note(
                tr("Names are heard by the speech plugin, and it is not installed."),
                true,
                true,
            ),
            "old_plugin" => note(
                tr("The speech plugin is too old to hear names. Update it."),
                true,
                true,
            ),
            "failed" => note(trf("Not listening now: {}", &[&detail]), true, false),
            _ => NamesNote::default(),
        }
    }

    /// None: its plugin is not installed
    pub fn reflex(&self) -> Option<Reflex> {
        let r = self.value(&["reflex"]).filter(|r| r.is_object())?;
        let live = &r["live"];
        let count = |k: &str| live["counters"][k].as_u64().unwrap_or(0);
        Some(Reflex {
            mode: match r["mode"].as_str() {
                Some("shadow") => 1,
                Some("on") => 2,
                _ => 0,
            },
            sure: r["sure"].as_f64().unwrap_or(0.95),
            idle: r["idle_min"].as_u64().unwrap_or(10) as i32,
            status: match live["model"].as_str() {
                Some("loaded") => tr("The model is in memory and ready."),
                Some("busy") => tr("The model is working on a command."),
                Some(_) => tr("The model is not in memory. It loads with the next command."),
                None => tr("Reflex does not answer now."),
            },
            counts: match (count("act"), count("pass")) {
                (0, 0) => String::new(),
                (act, pass) => trf(
                    "Since the start: took {} commands, passed {} on.",
                    &[&act, &pass],
                ),
            },
            error: live["last_error"].as_str().unwrap_or_default().to_string(),
        })
    }

    pub fn reflex_fetch(&mut self) -> Request {
        self.reflex_asked = true;
        self.error.clear();
        Request::ReflexFetch
    }

    /// the page of Reflex is there without the plugin too: that is where one gets it
    pub fn reflex_files(&self) -> ReflexFiles {
        let live = self.value(&["reflex", "live"]);
        let files = live.and_then(|l| l.get("files"));
        let state = files.and_then(|f| f["state"].as_str());
        let state = match (state, self.reflex()) {
            (Some("missing"), _) | (None, None) if self.reflex_asked => "fetching",
            (Some(s), _) => s,
            (None, None) => "missing",
            // it is starting, or a build of one's own
            (None, Some(_)) => "ready",
        };
        let count = |k: &str| files.and_then(|f| f[k].as_u64()).unwrap_or(0);
        ReflexFiles {
            state: state.into(),
            percent: (count("done") * 100 / count("total").max(1)).min(100) as i32,
            done: (count("done") / 1_000_000) as i32,
            total: (count("total") / 1_000_000) as i32,
            error: files
                .and_then(|f| f["error"].as_str())
                .unwrap_or_default()
                .into(),
        }
    }

    pub fn set_request(patch: Value) -> Request {
        Request::SettingsSet { patch }
    }
}

fn no_voice() -> String {
    tr("There is no free voice for this language yet, so answers are shown, not spoken.")
}

/// the language of the system, if it is one on offer
pub fn system_language(env: impl Fn(&str) -> Option<String>) -> String {
    let locale = crate::i18n::system_locale(env);
    let code = locale.split(['_', '.', '-']).next().unwrap_or_default();
    let known = speech_languages("")
        .into_iter()
        .any(|l| !l.0.is_empty() && l.0 == code);
    if known { code } else { "en" }.to_string()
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
    let mut all = vec![(String::new(), tr("Detect the language"))];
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

/// what keeps an agent from being saved, said next to its Save button; the app checks the
/// rest (a name already taken, too much text)
pub fn agent_problem(name: &str, heard: &str) -> Option<String> {
    let short = |n: &str| n.chars().filter(|c| c.is_alphabetic()).count() < 4;
    if name.trim().is_empty() {
        return Some(tr("Type a name first."));
    }
    std::iter::once(name)
        .chain(heard.split(',').filter(|h| !h.trim().is_empty()))
        .map(str::trim)
        .find(|n| short(n))
        .map(|n| {
            trf(
                "“{}” is too short: a name needs 4 letters or more, or it is heard in other words.",
                &[&n],
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // put back: nothing to restart for
        m.apply_response(&Op::SettingsGet, &settings("host"));
        assert!(!m.restart_banner());
        // the app knows of other reasons
        let mut m = SettingsModel::default();
        m.apply_response(
            &Op::SettingsGet,
            &Response::Settings {
                data: json!({"role": "host", "restart_needed": true}),
            },
        );
        assert!(m.restart_banner());
        m.apply_response(&Op::SettingsGet, &settings("host"));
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
    fn an_agent_without_a_usable_name_is_told_so() {
        assert!(agent_problem("Jarvis", "jarves, джарвис").is_none());
        assert!(agent_problem(" Джарвис ", " ,").is_none());
        for (name, heard) in [("", ""), ("Eva", ""), ("R2D2", ""), ("Jarvis", "jar")] {
            assert!(agent_problem(name, heard).is_some(), "{name} / {heard}");
        }
    }

    #[test]
    fn agents_are_changed_without_losing_what_is_not_shown() {
        let mut m = SettingsModel::default();
        let with = |assistants: Value| Response::Settings {
            data: json!({ "assistants": assistants }),
        };
        let p = m.save_agent("a", " Джарвис ", "", "");
        assert_eq!(p["assistants"]["list"][0]["name"], "Джарвис");
        assert_eq!(p["assistants"]["listen"], false);
        let saved = json!({"listen": true, "state": {"state": "waiting"}, "list": [
            {"id": "a", "name": "Джарвис", "heard": ["джарвес", "жарвис"], "ai": "fast"},
        ]});
        m.apply_response(&Op::SettingsGet, &with(saved));
        assert_eq!(m.agents()[0].heard, "джарвес, жарвис");
        assert!(!m.names_note().alert);
        let p = m.save_agent("a", "Пятница", "пятница,, ", "суше");
        let a = &p["assistants"]["list"][0];
        assert_eq!((&a["name"], &a["ai"]), (&json!("Пятница"), &json!("fast")));
        assert_eq!(a["heard"], json!(["пятница"]));
        assert_eq!(p["assistants"]["listen"], true);
        assert!(m.names_note().text.contains("Джарвис"));
        assert_eq!(m.waits_for().as_deref(), Some("Джарвис"));
        // nobody is left to wait for
        let p = m.remove_agent("a");
        assert_eq!(p, json!({"assistants": {"listen": false, "list": []}}));
        assert_eq!(m.listen_for_names(false)["assistants"]["listen"], false);
    }

    #[test]
    fn the_first_agent_is_listened_for_at_once() {
        let mut m = SettingsModel::default();
        assert_eq!((m.first_name(), m.waits_for()), ("Jarvis", None));
        let data = json!({"voice": {"language": "ru"}});
        m.apply_response(&Op::SettingsGet, &Response::Settings { data });
        assert_eq!(m.first_name(), "Джарвис");
        let p = m.first_agent("a", " Джарвис ");
        assert_eq!(p["assistants"]["listen"], true);
        assert_eq!(p["assistants"]["list"][0]["name"], "Джарвис");
    }

    #[test]
    fn reflex_shows_only_with_its_plugin() {
        let mut m = SettingsModel::default();
        let mut with = |reflex: Value| {
            let data = json!({ "reflex": reflex });
            m.apply_response(&Op::SettingsGet, &Response::Settings { data });
            m.reflex()
        };
        assert_eq!(with(Value::Null), None);
        let off = with(json!({"mode": "off", "sure": 0.95, "idle_min": 10})).unwrap();
        assert_eq!((off.mode, off.counts.as_str()), (0, ""));
        let live =
            json!({"model": "loaded", "last_error": null, "counters": {"act": 5, "pass": 1}});
        let on = with(json!({"mode": "shadow", "sure": 0.9, "idle_min": 0, "live": live}));
        let on = on.unwrap();
        assert_eq!((on.mode, on.idle), (1, 0));
        assert!(on.counts.contains('5') && on.error.is_empty());
    }

    #[test]
    fn reflex_says_how_far_its_download_is() {
        let mut m = SettingsModel::default();
        let show = |m: &mut SettingsModel, reflex: Value| {
            let data = json!({ "reflex": reflex });
            m.apply_response(&Op::SettingsGet, &Response::Settings { data });
            m.reflex_files()
        };
        assert_eq!(show(&mut m, Value::Null).state, "missing");
        assert_eq!(m.reflex_fetch(), Request::ReflexFetch);
        assert_eq!(show(&mut m, Value::Null).state, "fetching", "installing");
        let message = "no net".to_string();
        m.apply_response(&Op::ReflexFetch, &Response::Error { message });
        assert_eq!(show(&mut m, Value::Null).state, "missing");
        let live =
            |files: Value| json!({"mode": "off", "live": {"model": "unloaded", "files": files}});
        let half = live(
            json!({"state": "fetching", "done": 50_000_000, "total": 200_000_000, "error": null}),
        );
        let half = show(&mut m, half);
        assert_eq!((half.state.as_str(), half.percent), ("fetching", 25));
        assert_eq!((half.done, half.total), (50, 200));
        let broken = live(json!({"state": "missing", "done": 5, "total": 200, "error": "x"}));
        assert_eq!(show(&mut m, broken).error, "x");
        // the plugin is there and silent: nothing to download is known
        assert_eq!(show(&mut m, json!({"mode": "off"})).state, "ready");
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
    fn the_language_line_says_what_happens() {
        let mut m = SettingsModel::default();
        let mut set = |voice: &str, language: &str| {
            let mut ev = state("host");
            if let Event::State { voice: v, .. } = &mut ev {
                *v = voice.into();
            }
            m.apply_event(&ev);
            m.apply_response(
                &Op::SettingsGet,
                &Response::Settings {
                    data: json!({"voice": {
                        "language": language, "stt_provider": "sherpa", "tts_provider": "sherpa",
                        "stt_builtin": true,
                        "models": {"ru": {"stt": 57, "tts": 64}, "uz": {"stt": 278, "tts": null},
                            "": {"stt": 0, "tts": 0}},
                    }}),
                },
            );
            (m.voice_note(), m.language_note(language))
        };
        let (line, wizard) = set("downloading 40%", "ru");
        assert!(line.0.contains("40%") && !line.1);
        assert!(wizard.contains("121 MB"), "{wizard}");
        let (line, wizard) = set("idle", "uz");
        assert!(line.0.contains("no free voice"), "{}", line.0);
        assert!(wizard.contains("278 MB") && wizard.contains("not spoken"));
        assert!(set("idle", "").1.contains("already here"));
        assert!(set("unavailable: no network", "ru").0 .1);
    }

    #[test]
    fn the_first_language_is_the_systems() {
        let sys = |l: &str| system_language(|k| (k == "LANG").then(|| l.to_string()));
        assert_eq!(sys("uz_UZ.UTF-8"), "uz");
        assert_eq!(sys("ru_RU.UTF-8"), "ru");
        assert_eq!(sys("nl_NL.UTF-8"), "en");
        assert_eq!(sys("C"), "en");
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
