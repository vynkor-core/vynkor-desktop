//! Reflex: the small model on this computer that carries out short commands without the big
//! one. Its settings live in two plugin files: how much the agent trusts it, and how it runs.

use serde::Deserialize;
use serde_json::{json, Value};

use crate::ai_setup::{env_get, env_set, load_def, write_atomic};
use crate::config::LoadedConfig;

pub const PLUGIN: &str = "reflex";
const MODE: &str = "AGENT_PLUGIN_REFLEX";
const SURE: &str = "REFLEX_PLUGIN_SURE";
const IDLE: &str = "REFLEX_PLUGIN_IDLE_MIN";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// `off`, `shadow` (only write down what it would do) or `on`
    mode: Option<String>,
    /// how sure it must be to act, 0.5 to 1
    sure: Option<f64>,
    /// minutes without a command before the model leaves memory; 0: never
    idle_min: Option<u32>,
}

pub fn installed(cfg: &LoadedConfig) -> bool {
    cfg.kernel.plugins.iter().any(|p| p.id == PLUGIN)
}

/// null when the plugin is not installed
pub fn view(cfg: &LoadedConfig) -> Value {
    if !installed(cfg) {
        return Value::Null;
    }
    let env = |id: &str| load_def(cfg, id).and_then(|d| d.env()).unwrap_or_default();
    let (agent, own) = (env("agent"), env(PLUGIN));
    let mode = env_get(&agent, MODE).unwrap_or("off");
    json!({
        "mode": if ["shadow", "on"].contains(&mode) { mode } else { "off" },
        "sure": env_get(&own, SURE).and_then(|v| v.parse().ok()).unwrap_or(0.95),
        "idle_min": env_get(&own, IDLE).and_then(|v| v.parse().ok()).unwrap_or(10u32),
    })
}

pub fn change(cfg: &LoadedConfig, c: &Change) -> Result<(), String> {
    if !installed(cfg) {
        return Err("the `reflex` plugin is not installed".into());
    }
    let mut agent = Vec::new();
    let mut own = Vec::new();
    if let Some(m) = &c.mode {
        if !["off", "shadow", "on"].contains(&m.as_str()) {
            return Err(format!("unknown mode `{m}`"));
        }
        agent.push((MODE, m.clone()));
    }
    if let Some(s) = c.sure {
        if !(0.5..=1.0).contains(&s) {
            return Err("`sure` is from 0.5 to 1".into());
        }
        own.push((SURE, s.to_string()));
    }
    if let Some(m) = c.idle_min {
        own.push((IDLE, m.to_string()));
    }
    for (id, vars) in [("agent", agent), (PLUGIN, own)] {
        if vars.is_empty() {
            continue;
        }
        let mut def = load_def(cfg, id)?;
        def.edit(|env| {
            for (k, v) in &vars {
                env_set(env, k, v);
            }
        })?;
        let body = serde_yaml::to_string(&def.doc).map_err(|e| e.to_string())?;
        write_atomic(&def.path, &body, def.mode)
            .map_err(|e| format!("cannot write {}: {e}", def.path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_settings_go_to_the_two_plugins() {
        let d = tempfile::tempdir().unwrap();
        let (main, plugins) = (d.path().join("config.yaml"), d.path().join("plugins.d"));
        std::fs::create_dir(&plugins).unwrap();
        std::fs::write(&main, format!("data_dir: {}\n", d.path().display())).unwrap();
        let load = || crate::config::load(&main).unwrap();
        let put = |id: &str| {
            let text = format!("id: {id}\nbinary: /bin/true\nenv:\n  - KEEP={id}\n");
            std::fs::write(plugins.join(format!("{id}.yaml")), text).unwrap();
        };
        put("agent");
        assert_eq!(view(&load()), Value::Null);
        assert!(change(&load(), &Change::default()).is_err());
        put("reflex");
        assert_eq!(
            view(&load()),
            json!({"mode": "off", "sure": 0.95, "idle_min": 10})
        );
        let c = |v: Value| change(&load(), &serde_json::from_value(v).unwrap());
        c(json!({"mode": "shadow", "sure": 0.9, "idle_min": 0})).unwrap();
        assert_eq!(
            view(&load()),
            json!({"mode": "shadow", "sure": 0.9, "idle_min": 0})
        );
        assert!(c(json!({"mode": "always"})).is_err());
        assert!(c(json!({"sure": 0.1})).is_err());
        for id in ["agent", "reflex"] {
            let text = std::fs::read_to_string(plugins.join(format!("{id}.yaml"))).unwrap();
            assert!(text.contains(&format!("KEEP={id}")), "{text}");
        }
    }
}
