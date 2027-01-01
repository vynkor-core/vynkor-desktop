//! What the assistant may change in the settings of the plugins, each time with a yes of the
//! person. Only the assistant may ask for it: a question stands between it and the change,
//! and nothing stands between another plugin and the change.

use serde_json::{json, Value};
use vynkor_sdk::proto::ActionSpec;

use crate::setup::Setup;

pub const EVENT_ALLOW: &str = "automation_event_allow";
pub const ACTIONS: [&str; 1] = [EVENT_ALLOW];

/// `ActionRisk::ACTION_RISK_HIGH`
const RISK_HIGH: i32 = 3;
/// the plugin that asks the person before it does such an action
const ASSISTANT: &str = "agent";

/// no «always» and no «for this request» for these
pub fn asks_each_time(action: &str) -> bool {
    ACTIONS.contains(&action)
}

pub fn specs() -> Vec<ActionSpec> {
    vec![ActionSpec {
        name: EVENT_ALLOW.into(),
        description: "Let automation rules react to an event. Call it when rule_set returns a warning that the trigger is not among the subscribed event types: without it the rule is saved and never fires. The user is asked each time; the automations plugin then restarts, which takes a few seconds".into(),
        params_schema: json!({
            "type": "object",
            "properties": {
                "event_type": {
                    "type": "string",
                    "description": "The rule's trigger, e.g. plugin.presence.arrived; plugin.presence.* for every event of that plugin. Ask for no more than the rule needs"
                }
            },
            "required": ["event_type"]
        })
        .to_string(),
        risk: RISK_HIGH,
        requires_confirmation: true,
    }]
}

pub fn handle(setup: &Setup, caller: &str, action: &str, params: &[u8]) -> Result<Value, String> {
    if caller != ASSISTANT {
        return Err(format!("{action} is for the assistant only"));
    }
    let p: Value = serde_json::from_slice(params).map_err(|e| format!("bad params: {e}"))?;
    match action {
        EVENT_ALLOW => setup.event_allow(p["event_type"].as_str().unwrap_or_default().trim()),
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
        handle(s, caller, EVENT_ALLOW, p.as_bytes())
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
            assert!(s.requires_confirmation && asks_each_time(&s.name));
        }
        assert_eq!(specs().len(), ACTIONS.len());
    }
}
