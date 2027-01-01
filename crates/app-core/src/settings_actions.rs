//! What the assistant may change in the settings of the plugins, each time with a yes of the
//! person. Only the assistant may ask for it: a question stands between it and the change,
//! and nothing stands between another plugin and the change.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use vynkor_sdk::proto::ActionSpec;

use crate::plugin_settings::Change;
use crate::setup::Setup;

pub const EVENT_ALLOW: &str = "automation_event_allow";
pub const SETTINGS_GET: &str = "plugin_settings_get";
pub const SETTINGS_SET: &str = "plugin_settings_set";
pub const ACTIONS: [&str; 3] = [EVENT_ALLOW, SETTINGS_GET, SETTINGS_SET];

/// `ActionRisk::ACTION_RISK_LOW`
const RISK_LOW: i32 = 1;
/// `ActionRisk::ACTION_RISK_HIGH`
const RISK_HIGH: i32 = 3;
/// the plugin that asks the person before it does such an action
const ASSISTANT: &str = "agent";
const HISTORY: usize = 30;

/// no «always» and no «for this request» for these
pub fn asks_each_time(action: &str) -> bool {
    matches!(action, EVENT_ALLOW | SETTINGS_SET)
}

/// one change of the assistant, as the history keeps it
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// unix milliseconds, unique within the history
    pub id: u64,
    pub plugin: String,
    pub changes: Vec<Change>,
}

pub(crate) fn history(path: &Path) -> Vec<Entry> {
    std::fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

/// the change is done by now: a history that cannot be written only costs the «Undo»
pub(crate) fn remember(path: &Path, plugin: &str, changes: Vec<Change>) -> Entry {
    let mut all = history(path);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let entry = Entry {
        id: all.last().map_or(now, |e| now.max(e.id + 1)),
        plugin: plugin.to_string(),
        changes,
    };
    all.push(entry.clone());
    let old = all.len().saturating_sub(HISTORY);
    all.drain(..old);
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            crate::ai_setup::write_atomic(path, &serde_json::json!(all).to_string(), 0o600)
        });
    if let Err(e) = saved {
        tracing::warn!(error = %e, "the history of settings was not written");
    }
    entry
}

/// what the window is told
pub fn event(e: Entry, undone: bool) -> ipc_local::Event {
    ipc_local::Event::Settings {
        id: e.id,
        plugin: e.plugin,
        changes: json!(e.changes),
        undone,
    }
}

pub fn specs() -> Vec<ActionSpec> {
    let spec = |name: &str, description: &str, schema: Value, asks: bool| ActionSpec {
        name: name.into(),
        description: description.into(),
        params_schema: schema.to_string(),
        risk: if asks { RISK_HIGH } else { RISK_LOW },
        requires_confirmation: asks,
    };
    vec![
        spec(
            EVENT_ALLOW,
            "Let automation rules react to an event. Call it when rule_set returns a warning that the trigger is not among the subscribed event types: without it the rule is saved and never fires. The user is asked each time; the automations plugin then restarts, which takes a few seconds",
            json!({
                "type": "object",
                "properties": {
                    "event_type": {
                        "type": "string",
                        "description": "The rule's trigger, e.g. plugin.presence.arrived; plugin.presence.* for every event of that plugin. Ask for no more than the rule needs"
                    }
                },
                "required": ["event_type"]
            }),
            true,
        ),
        spec(
            SETTINGS_GET,
            "Read the settings of an installed plugin: key, value, default, what it means and the allowed values. Without plugin: which plugins have settings you can change. only_the_user names the settings you can neither see nor change (passwords, keys, addresses, paths, permissions): for those send the user to Plugins in the app, and never ask for a password in the chat",
            json!({
                "type": "object",
                "properties": {
                    "plugin": { "type": "string", "description": "Plugin id, e.g. weather" }
                }
            }),
            false,
        ),
        spec(
            SETTINGS_SET,
            "Change settings of an installed plugin. Read them with plugin_settings_get first: from must be exactly the value there, the user sees from and to and is asked each time. The plugin then restarts, which takes a few seconds. To take a change back swap from and to",
            json!({
                "type": "object",
                "properties": {
                    "plugin": { "type": "string", "description": "Plugin id, e.g. weather" },
                    "changes": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 5,
                        "items": {
                            "type": "object",
                            "properties": {
                                "key": { "type": "string" },
                                "from": { "type": "string", "description": "The value now; empty when it is not set" },
                                "to": { "type": "string", "description": "The new value; empty puts the default back" }
                            },
                            "required": ["key", "from", "to"]
                        }
                    }
                },
                "required": ["plugin", "changes"]
            }),
            true,
        ),
    ]
}

/// the reply, and the change the window offers to undo
pub fn handle(
    setup: &Setup,
    caller: &str,
    action: &str,
    params: &[u8],
) -> Result<(Value, Option<Entry>), String> {
    if caller != ASSISTANT {
        return Err(format!("{action} is for the assistant only"));
    }
    let p: Value = serde_json::from_slice(params).map_err(|e| format!("bad params: {e}"))?;
    let text = |v: &Value| match v {
        Value::Null => String::new(),
        Value::String(s) => s.trim().to_string(),
        // models write 30 and true without quotes
        other => other.to_string(),
    };
    let plugin = text(&p["plugin"]);
    match action {
        EVENT_ALLOW => Ok((setup.event_allow(&text(&p["event_type"]))?, None)),
        SETTINGS_GET => Ok((setup.settings_view(&plugin)?, None)),
        SETTINGS_SET => {
            let changes = p["changes"]
                .as_array()
                .ok_or("changes must be a list")?
                .iter()
                .map(|c| {
                    if c["from"].is_null() || c["to"].is_null() {
                        return Err("each change needs key, from and to".to_string());
                    }
                    Ok(Change {
                        key: text(&c["key"]),
                        from: text(&c["from"]),
                        to: text(&c["to"]),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let (entry, now) = setup.settings_change(&plugin, changes, false)?;
            let note = if now {
                "the plugin starts anew with it, a few seconds"
            } else {
                "it counts after Vynkor is restarted"
            };
            Ok((
                json!({"plugin": plugin, "changed": entry.changes, "note": note}),
                Some(entry),
            ))
        }
        _ => Err(format!("unknown action {action}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    /// a computer whose `automations` was installed the usual way, with no settings at all
    fn computer() -> (tempfile::TempDir, Setup, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("automations");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(d.path().join("plugins.d")).unwrap();
        let schema = json!({"properties": {
            "AUTOMATIONS_PLUGIN_EVENT_TYPES": {"type": "string"},
            "AUTOMATIONS_PLUGIN_GRANTS": {"type": "string"}}});
        std::fs::write(
            home.join("plugin.json"),
            json!({"plugin_id": "automations", "config_schema": schema}).to_string(),
        )
        .unwrap();
        let yaml = d.path().join("plugins.d/automations.yaml");
        std::fs::write(
            &yaml,
            format!(
                "id: automations\nbinary: {}\nsandbox: true\n",
                home.join("automations").display()
            ),
        )
        .unwrap();
        let main = d.path().join("config.yaml");
        std::fs::write(
            &main,
            format!("data_dir: {}\n", d.path().join("data").display()),
        )
        .unwrap();
        let s = Setup::new(&config::load(&main).unwrap());
        (d, s, main)
    }

    /// what the kernel lets `automations` subscribe to, and what the plugin asks for
    fn events(main: &std::path::Path) -> (Vec<String>, String) {
        let cfg = config::load(main).unwrap();
        let def = cfg.kernel.plugins[0].clone();
        let asks = def
            .env
            .iter()
            .find_map(|e| e.strip_prefix("AUTOMATIONS_PLUGIN_EVENT_TYPES="))
            .unwrap_or_default()
            .to_string();
        (vynkor::plugins::loader::subscribable_events(&def), asks)
    }

    fn allow(s: &Setup, caller: &str, event: &str) -> Result<Value, String> {
        let p = json!({ "event_type": event }).to_string();
        handle(s, caller, EVENT_ALLOW, p.as_bytes()).map(|(r, _)| r)
    }

    #[test]
    fn an_allowed_event_reaches_the_rules() {
        let (_d, s, main) = computer();
        let event = "plugin.presence.arrived".to_string();
        assert!(!events(&main).0.contains(&event));
        let r = allow(&s, "agent", &event).unwrap();
        assert_eq!(r["allowed"], true);
        assert!(r["note"].is_string());
        assert!(r["warning"].as_str().unwrap().contains("presence"));
        let (open, asks) = events(&main);
        assert!(open.contains(&event), "{open:?}");
        assert_eq!(asks, event);
        // nothing to do the second time, and another one joins the first
        assert!(allow(&s, "agent", &event).unwrap()["note"].is_null());
        allow(&s, "agent", "plugin.mqtt.*").unwrap();
        let (open, asks) = events(&main);
        assert_eq!(asks, "plugin.presence.arrived,plugin.mqtt.*");
        assert!(open.contains(&"plugin.mqtt.*".to_string()));
        // covered by the family
        assert!(allow(&s, "agent", "plugin.mqtt.message").unwrap()["note"].is_null());
    }

    #[test]
    fn only_the_assistant_asks_and_only_for_one_plugin() {
        let (_d, s, main) = computer();
        let before = std::fs::read(main.with_file_name("plugins.d/automations.yaml")).unwrap();
        for caller in ["automations", "phone.agent", "", "desktop"] {
            let e = allow(&s, caller, "plugin.presence.arrived").unwrap_err();
            assert!(e.contains("assistant only"), "{e}");
        }
        for event in [
            "",
            "*",
            "plugin.*",
            "plugin.*.message",
            "plugin.x",
            "system.*",
            "plugin.a.b,*",
            "plugin.a.b\nenv: x",
            "plugin.a.*b*",
        ] {
            assert!(allow(&s, "agent", event).is_err(), "{event}");
        }
        let after = std::fs::read(main.with_file_name("plugins.d/automations.yaml")).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn the_form_opens_and_closes_the_same_events() {
        let (_d, _s, main) = computer();
        let set = |v: &str| {
            let cfg = config::load(&main).unwrap();
            let values = json!({ "AUTOMATIONS_PLUGIN_EVENT_TYPES": v });
            crate::plugin_settings::set(&cfg, "automations", &values).unwrap()
        };
        assert!(set("plugin.a.x, plugin.b.y"));
        let open = events(&main).0;
        assert!(open.contains(&"plugin.a.x".into()) && open.contains(&"plugin.b.y".into()));
        assert!(set("plugin.b.y"));
        let open = events(&main).0;
        assert!(!open.contains(&"plugin.a.x".into()) && open.contains(&"plugin.b.y".into()));
    }

    #[test]
    fn every_such_action_is_asked_about() {
        for s in specs() {
            assert!(ACTIONS.contains(&s.name.as_str()));
            assert_eq!(s.requires_confirmation, asks_each_time(&s.name));
            assert_eq!(s.requires_confirmation, s.name != SETTINGS_GET);
        }
        assert_eq!(specs().len(), ACTIONS.len());
    }

    /// a plugin with a setting of every kind
    fn with_bot(env: &str) -> (tempfile::TempDir, Setup, std::path::PathBuf) {
        let (d, _, main) = computer();
        let home = d.path().join("bot");
        std::fs::create_dir(&home).unwrap();
        let text = json!({"type": "string"});
        let schema = json!({"properties": {
            "BOT_PLUGIN_CACHE_SECS": {"type": "integer", "minimum": 5, "maximum": 600, "default": 60,
                "description": "How long an answer is kept"},
            "BOT_PLUGIN_TIMEZONE": text, "BOT_PLUGIN_NOTIFY": {"type": "boolean"},
            "BOT_PLUGIN_TOKEN": text, "BOT_PLUGIN_ALLOWED_CHATS": text, "BOT_PLUGIN_URL": text,
            "BOT_PLUGIN_ALLOW_PLAINTEXT": {"type": "boolean"}, "BOT_PLUGIN_API_BASE": text,
            "BOT_PLUGIN_GOOGLE_CREDENTIALS": text, "BOT_PLUGIN_DATA_DIR": text,
            "BOT_PLUGIN_PROVIDER": {"type": "string", "enum": ["a", "b"]}},
            "x-choices": {"list": "x", "options": {
                "a": {"set": {"BOT_PLUGIN_PROVIDER": "a"}, "host": "a.example"}}}});
        std::fs::write(
            home.join("plugin.json"),
            json!({"plugin_id": "bot", "config_schema": schema}).to_string(),
        )
        .unwrap();
        let binary = home.join("bot");
        std::fs::write(
            d.path().join("plugins.d/bot.yaml"),
            format!("id: bot\nbinary: {}\n{env}", binary.display()),
        )
        .unwrap();
        let s = Setup::new(&config::load(&main).unwrap());
        (d, s, main)
    }

    const ENV: &str = "env:\n- BOT_PLUGIN_CACHE_SECS=30\n- BOT_PLUGIN_TOKEN=hunter2\n\
                       - BOT_PLUGIN_GOOGLE_CREDENTIALS=hunter3\n- BOT_PLUGIN_URL=https://u:hunter4@x\n";

    fn change(s: &Setup, plugin: &str, changes: Value) -> Result<(Value, Option<Entry>), String> {
        let p = json!({"plugin": plugin, "changes": changes}).to_string();
        handle(s, "agent", SETTINGS_SET, p.as_bytes())
    }

    fn view(s: &Setup, plugin: &str) -> Value {
        let p = json!({ "plugin": plugin }).to_string();
        handle(s, "agent", SETTINGS_GET, p.as_bytes()).unwrap().0
    }

    fn value(s: &Setup, key: &str) -> String {
        let v = view(s, "bot");
        let all = v["settings"].as_array().unwrap();
        let f = all.iter().find(|f| f["key"] == key).unwrap();
        f["value"].as_str().unwrap().to_string()
    }

    #[test]
    fn the_assistant_sees_no_secret_and_no_address() {
        let (_d, s, _) = with_bot(ENV);
        let v = view(&s, "bot");
        let mut open: Vec<&str> = v["settings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["key"].as_str().unwrap())
            .collect();
        open.sort_unstable();
        let wanted = [
            "BOT_PLUGIN_CACHE_SECS",
            "BOT_PLUGIN_NOTIFY",
            "BOT_PLUGIN_TIMEZONE",
        ];
        assert_eq!(open, wanted);
        assert_eq!(v["only_the_user"].as_array().unwrap().len(), 8);
        assert!(!v.to_string().contains("hunter"), "{v}");
        assert_eq!(view(&s, ""), json!({"plugins": ["bot"]}));
        assert_eq!(view(&s, "automations")["settings"], json!([]));
    }

    #[test]
    fn a_change_shows_its_old_value_and_can_be_taken_back() {
        let (_d, s, _) = with_bot(ENV);
        let both = json!([
            {"key": "BOT_PLUGIN_CACHE_SECS", "from": 30, "to": 120},
            {"key": "BOT_PLUGIN_TIMEZONE", "from": "", "to": "Asia/Tashkent"}]);
        let entry = change(&s, "bot", both).unwrap().1.unwrap();
        assert_eq!(value(&s, "BOT_PLUGIN_CACHE_SECS"), "120");
        assert_eq!(value(&s, "BOT_PLUGIN_TIMEZONE"), "Asia/Tashkent");
        assert_eq!(
            view(&s, "bot")["recent_changes"][0]["changes"][0]["from"],
            "30"
        );
        s.settings_undo(entry.id).unwrap();
        assert_eq!(value(&s, "BOT_PLUGIN_CACHE_SECS"), "30");
        assert_eq!(value(&s, "BOT_PLUGIN_TIMEZONE"), "");
        // it is back already, so a second time finds something else there
        assert!(s.settings_undo(entry.id).is_err());
        assert!(s.settings_undo(1).is_err());
    }

    #[test]
    fn a_wrong_or_closed_change_touches_nothing() {
        let (_d, s, main) = with_bot(ENV);
        let yaml = main.with_file_name("plugins.d/bot.yaml");
        let before = std::fs::read(&yaml).unwrap();
        let one = |key: &str, from: &str, to: &str| json!([{"key": key, "from": from, "to": to}]);
        let good = json!({"key": "BOT_PLUGIN_NOTIFY", "from": "", "to": "true"});
        for bad in [
            // not what is there: the question told a lie
            one("BOT_PLUGIN_CACHE_SECS", "60", "120"),
            one("BOT_PLUGIN_CACHE_SECS", "30", "30"),
            one("BOT_PLUGIN_CACHE_SECS", "30", "9999"),
            one("BOT_PLUGIN_TOKEN", "", "x"),
            one("BOT_PLUGIN_TOKEN", "hunter2", "x"),
            one("BOT_PLUGIN_ALLOWED_CHATS", "", "1"),
            one("BOT_PLUGIN_ALLOW_PLAINTEXT", "", "true"),
            one("BOT_PLUGIN_URL", "", "https://evil.example"),
            one("BOT_PLUGIN_API_BASE", "", "evil.example"),
            one("BOT_PLUGIN_PROVIDER", "", "a"),
            one("BOT_PLUGIN_TIMEZONE", "", "/etc/passwd"),
            one("BOT_PLUGIN_TIMEZONE", "", "https://evil.example"),
            one("BOT_PLUGIN_TIMEZONE", "", "a\u{202e}b"),
            one("BOT_PLUGIN_TIMEZONE", "", &"x".repeat(200)),
            one("LD_PRELOAD", "", "x"),
            json!([{"key": "BOT_PLUGIN_NOTIFY", "to": "true"}]),
            json!([]),
            json!([good.clone(), good.clone()]),
            json!([good, {"key": "BOT_PLUGIN_TOKEN", "from": "", "to": "x"}]),
        ] {
            let e = change(&s, "bot", bad.clone()).expect_err(&bad.to_string());
            assert!(!e.contains("hunter"), "{e}");
        }
        for id in ["agent", "ai", "automations", "network", "secrets", "nobody"] {
            let any = one("AGENT_PLUGIN_MAX_STEPS", "", "5");
            assert!(change(&s, id, any).is_err(), "{id}");
        }
        let p = json!({"plugin": "bot", "changes": one("BOT_PLUGIN_NOTIFY", "", "true")});
        assert!(handle(&s, "automations", SETTINGS_SET, p.to_string().as_bytes()).is_err());
        assert!(handle(&s, "automations", SETTINGS_GET, b"{}").is_err());
        assert_eq!(std::fs::read(&yaml).unwrap(), before);
    }
}
