//! What the assistant may do on this computer: every action of every plugin here is
//! allowed, asked about each time, or off. The person's choices are in
//! `assistant-access.json` next to the main config; `sync` turns them into what the `agent`
//! plugin reads (its allowlist and its tools file), so nobody edits either by hand.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ai_setup::{env_get, env_set, load_def, write_atomic};
use crate::config::{AppRole, LoadedConfig};

const ALLOWED: &str = "AGENT_PLUGIN_ALLOWED_ACTIONS";
const TOOLS_FILE: &str = "AGENT_PLUGIN_TOOLS_FILE";
const MAX_TOKENS: &str = "AGENT_PLUGIN_AI_MAX_TOKENS";
const MAX_STEPS: &str = "AGENT_PLUGIN_MAX_STEPS";
/// `block_put` carries a whole Slint file, and a smaller cap cuts it in half. Only what
/// is written is paid for
const BLOCK_TOKENS: u32 = 4096;
/// guide, sources, presets, two or three blocks and a few fixes to each
const BLOCK_STEPS: u32 = 20;

/// plumbing for other plugins or for the app, not tools for the assistant
const INTERNAL: [&str; 18] = [
    "agent",
    "ai",
    "secrets",
    "database",
    "vector-db",
    "sync",
    "sync-client",
    "cloud-sync",
    "daemon",
    "indexer",
    "presence",
    "reflex",
    "hotkey",
    "mic",
    "stt",
    "tts",
    "speech",
    "telegram-bot",
];

/// the agent drops these whatever its allowlist says
const NEVER: [&str; 7] = [
    "chat_turn_append",
    "chat_session_resolve",
    "chat_sync",
    "chat_session_update",
    "chat_delete",
    "chat_recall",
    "chat_review_apply",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Allow,
    Ask,
    Off,
}

#[derive(Debug, Clone, PartialEq)]
struct Action {
    name: String,
    description: String,
    risk: String,
    /// its plugin wants a yes before each call
    confirm: bool,
}

impl Action {
    fn default_mode(&self) -> Mode {
        match self.risk.as_str() {
            "critical" => Mode::Off,
            "low" | "medium" if !self.confirm => Mode::Allow,
            _ => Mode::Ask,
        }
    }

    /// never done without a question: the critical ones, and those that change what the
    /// plugins may do
    fn guarded(&self) -> bool {
        self.risk == "critical" || crate::settings_actions::asks_each_time(&self.name)
    }

    fn fit(&self, mode: Mode) -> Mode {
        if mode == Mode::Allow && self.guarded() {
            Mode::Ask
        } else {
            mode
        }
    }
}

struct Group {
    id: String,
    name: String,
    actions: Vec<Action>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Choices {
    #[serde(default)]
    actions: BTreeMap<String, Mode>,
}

/// actions done without the question their plugin asks for: the person said «always»
pub type Always = Arc<Mutex<BTreeSet<String>>>;

fn path(cfg: &LoadedConfig) -> PathBuf {
    cfg.path.with_file_name("assistant-access.json")
}

fn risk_name(risk: i32) -> &'static str {
    match risk {
        1 => "low",
        2 => "medium",
        3 => "high",
        4 => "critical",
        _ => "",
    }
}

fn groups(cfg: &LoadedConfig) -> Vec<Group> {
    let own = crate::look_actions::specs()
        .into_iter()
        .chain(crate::block_actions::specs())
        .chain(crate::settings_actions::specs())
        .map(|s| Action {
            name: s.name,
            description: s.description,
            risk: risk_name(s.risk).into(),
            confirm: s.requires_confirmation,
        })
        .collect();
    let mut all = vec![Group {
        id: crate::agent_link::PLUGIN_ID.into(),
        name: "Vynkor".into(),
        actions: own,
    }];
    for p in &cfg.kernel.plugins {
        if INTERNAL.contains(&p.id.as_str()) || p.id == crate::device::ID {
            continue;
        }
        let Some(manifest) = Path::new(&p.binary)
            .parent()
            .and_then(|d| std::fs::read(d.join("plugin.json")).ok())
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        else {
            continue;
        };
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let actions: Vec<Action> = manifest["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| Action {
                name: text(&a["name"]),
                description: text(&a["description"]),
                risk: text(&a["risk"]),
                confirm: a["requires_confirmation"].as_bool().unwrap_or(false),
            })
            // the names go into a comma list
            .filter(|a| {
                !a.name.is_empty()
                    && !a.name.contains([',', ' ', '\n'])
                    && !NEVER.contains(&a.name.as_str())
            })
            .collect();
        if !actions.is_empty() {
            let name = text(&manifest["name"]);
            all.push(Group {
                id: p.id.clone(),
                name: if name.is_empty() { p.id.clone() } else { name },
                actions,
            });
        }
    }
    all
}

fn read_choices(cfg: &LoadedConfig) -> Result<Option<Choices>, String> {
    let p = path(cfg);
    match std::fs::read(&p) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| format!("{} is invalid: {e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", p.display())),
    }
}

fn save_choices(cfg: &LoadedConfig, c: &Choices) -> Result<(), String> {
    let body = serde_json::to_string_pretty(c).map_err(|e| e.to_string())?;
    let p = path(cfg);
    write_atomic(&p, &format!("{body}\n"), 0o600)
        .map_err(|e| format!("cannot save {}: {e}", p.display()))
}

fn listed(env: &[String]) -> Vec<String> {
    env_get(env, ALLOWED)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// the agent's tools file: `[..]` or `{"tools": [..]}`
struct Tools {
    path: PathBuf,
    doc: Value,
}

impl Tools {
    fn read(cfg: &LoadedConfig, env: &[String]) -> Result<Tools, String> {
        let path = env_get(env, TOOLS_FILE)
            .filter(|p| !p.is_empty())
            .map_or_else(
                || cfg.path.with_file_name("agent-tools.json"),
                PathBuf::from,
            );
        let doc = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw)
                .map_err(|e| format!("{} is invalid: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({ "tools": [] }),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut t = Tools { path, doc };
        if t.list().is_none() {
            return Err(format!("{} is not a list of tools", t.path.display()));
        }
        Ok(t)
    }

    fn list(&mut self) -> Option<&mut Vec<Value>> {
        match &mut self.doc {
            Value::Array(a) => Some(a),
            doc => doc.get_mut("tools")?.as_array_mut(),
        }
    }

    fn asks(&mut self, name: &str) -> bool {
        self.list().is_some_and(|l| {
            l.iter()
                .any(|t| t["name"] == name && t["requires_confirmation"] == true)
        })
    }

    fn set_ask(&mut self, name: &str, ask: bool) {
        let Some(list) = self.list() else { return };
        match list.iter_mut().find(|t| t["name"] == name) {
            Some(t) if t["requires_confirmation"] == ask => {}
            Some(t) => t["requires_confirmation"] = ask.into(),
            None if ask => list.push(json!({"name": name, "requires_confirmation": true})),
            None => {}
        }
        // an entry that says nothing any more was ours
        list.retain(|t| {
            t["name"] != name
                || t["requires_confirmation"] == true
                || t.as_object().is_none_or(|o| o.len() > 2)
        });
    }
}

/// the choices, taken over from a hand-written allowlist the first time
fn choices(
    cfg: &LoadedConfig,
    groups: &[Group],
    allowed: &[String],
    tools: &mut Tools,
) -> Result<Choices, String> {
    if let Some(c) = read_choices(cfg)? {
        return Ok(c);
    }
    let mut c = Choices::default();
    if !allowed.is_empty() {
        for g in groups
            .iter()
            .filter(|g| g.id != crate::agent_link::PLUGIN_ID)
        {
            for a in &g.actions {
                let mode = if !allowed.contains(&a.name) {
                    Mode::Off
                } else if a.confirm || tools.asks(&a.name) {
                    Mode::Ask
                } else {
                    a.fit(Mode::Allow)
                };
                if mode != a.default_mode() {
                    c.actions.insert(a.name.clone(), mode);
                }
            }
        }
    }
    save_choices(cfg, &c)?;
    Ok(c)
}

fn mode_of(a: &Action, c: &Choices) -> Mode {
    a.fit(c.actions.get(&a.name).copied().unwrap_or(a.default_mode()))
}

pub fn is_critical(cfg: &LoadedConfig, tool: &str) -> bool {
    groups(cfg)
        .iter()
        .flat_map(|g| &g.actions)
        .any(|a| a.name == tool && a.guarded())
}

/// where the assistant is managed: on the host, once its plugin is there
fn here(cfg: &LoadedConfig) -> bool {
    cfg.desktop.role == AppRole::Host && cfg.kernel.plugins.iter().any(|p| p.id == "agent")
}

/// brings the agent's files in line with the choices. True: its drop-in changed, so the
/// kernel has to start it anew
pub fn sync(cfg: &LoadedConfig, always: &Always) -> Result<bool, String> {
    if !here(cfg) {
        return Ok(false);
    }
    let mut def = load_def(cfg, "agent")?;
    let before = def.env()?;
    let groups = groups(cfg);
    let old = listed(&before);
    let mut tools = Tools::read(cfg, &before)?;
    let had = tools.doc.clone();
    let c = choices(cfg, &groups, &old, &mut tools)?;

    let known: Vec<&Action> = groups.iter().flat_map(|g| &g.actions).collect();
    let mut allowed: Vec<String> = Vec::new();
    let mut unasked = BTreeSet::new();
    for a in &known {
        let mode = mode_of(a, &c);
        if mode != Mode::Off {
            allowed.push(a.name.clone());
        }
        tools.set_ask(&a.name, mode == Mode::Ask && !a.confirm);
        if mode == Mode::Allow && a.confirm {
            unasked.insert(a.name.clone());
        }
    }
    // paired phones and hand-made tools: no manifest here knows them
    for name in old.iter().filter(|n| !known.iter().any(|a| a.name == **n)) {
        match c.actions.get(name) {
            Some(Mode::Off) => {}
            m => {
                allowed.push(name.clone());
                if let Some(m) = m {
                    tools.set_ask(name, *m == Mode::Ask);
                }
            }
        }
    }
    *always.lock().unwrap_or_else(|e| e.into_inner()) = unasked;

    if tools.doc != had {
        let body = serde_json::to_string_pretty(&tools.doc).map_err(|e| e.to_string())?;
        write_atomic(&tools.path, &format!("{body}\n"), 0o600)
            .map_err(|e| format!("cannot save {}: {e}", tools.path.display()))?;
    }
    let same = old.iter().collect::<BTreeSet<_>>() == allowed.iter().collect::<BTreeSet<_>>();
    let blocks = allowed.iter().any(|a| a == crate::block_actions::BLOCK_PUT);
    let tools_file = tools.path.exists().then(|| tools.path.clone());
    def.edit(|env| {
        if !same {
            env_set(env, ALLOWED, &allowed.join(","));
        }
        if let Some(p) = tools_file {
            if env_get(env, TOOLS_FILE).is_none_or(str::is_empty) {
                env_set(env, TOOLS_FILE, &p.to_string_lossy());
            }
        }
        for (key, least) in [(MAX_TOKENS, BLOCK_TOKENS), (MAX_STEPS, BLOCK_STEPS)] {
            let now = env_get(env, key).and_then(|v| v.trim().parse::<u32>().ok());
            if blocks && now.is_none_or(|n| n < least) {
                env_set(env, key, &least.to_string());
            }
        }
    })?;
    if def.env()? == before {
        return Ok(false);
    }
    let body = serde_yaml::to_string(&def.doc).map_err(|e| e.to_string())?;
    write_atomic(&def.path, &body, def.mode)
        .map_err(|e| format!("cannot save {}: {e}", def.path.display()))?;
    Ok(true)
}

/// `{here, groups: [{id, name, actions: [{name, description, mode, critical}]}]}`
pub fn view(cfg: &LoadedConfig) -> Result<Value, String> {
    if !here(cfg) {
        return Ok(json!({"here": false, "groups": []}));
    }
    let env = load_def(cfg, "agent")?.env()?;
    let mut tools = Tools::read(cfg, &env)?;
    let c = read_choices(cfg)?.unwrap_or_default();
    let mut all = groups(cfg);
    let mut names: BTreeSet<String> = all
        .iter()
        .flat_map(|g| g.actions.iter().map(|a| a.name.clone()))
        .collect();
    let mut rows: Vec<Value> = all
        .drain(..)
        .map(|g| {
            let actions: Vec<Value> = g
                .actions
                .iter()
                .map(|a| {
                    json!({"name": a.name, "description": a.description,
                        "mode": mode_of(a, &c), "critical": a.guarded()})
                })
                .collect();
            json!({"id": g.id, "name": g.name, "actions": actions})
        })
        .collect();
    // `<phone>.<capability>`, one group a phone; those turned off are only in the choices
    let mut phones: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for name in listed(&env).into_iter().chain(c.actions.keys().cloned()) {
        let Some((phone, _)) = name.split_once('.') else {
            continue;
        };
        if !names.insert(name.clone()) {
            continue;
        }
        let mode = c.actions.get(&name).copied().unwrap_or_else(|| {
            if tools.asks(&name) {
                Mode::Ask
            } else {
                Mode::Allow
            }
        });
        let description = tools
            .list()
            .and_then(|l| l.iter().find(|t| t["name"] == name.as_str()))
            .and_then(|t| t["description"].as_str())
            .unwrap_or_default()
            .to_string();
        phones.entry(phone.to_string()).or_default().push(
            json!({"name": name, "description": description, "mode": mode, "critical": false}),
        );
    }
    rows.extend(
        phones
            .into_iter()
            .map(|(id, actions)| json!({"id": id, "name": id, "actions": actions})),
    );
    Ok(json!({"here": true, "groups": rows}))
}

/// saves the modes of some actions; `None` goes back to the defaults
pub fn change(cfg: &LoadedConfig, modes: Option<BTreeMap<String, Mode>>) -> Result<(), String> {
    if !here(cfg) {
        return Err("The assistant's permissions are set on the computer it runs on".into());
    }
    let mut c = read_choices(cfg)?.unwrap_or_default();
    if modes.is_none() {
        // a phone's actions have no default to go back to, and one turned off is known
        // only from here
        c.actions.retain(|name, _| name.contains('.'));
    }
    if let Some(name) = modes
        .iter()
        .flat_map(|m| m.keys())
        .find(|n| n.is_empty() || n.contains([',', ' ', '\n']))
    {
        return Err(format!("no such action: {name:?}"));
    }
    c.actions.extend(modes.into_iter().flatten());
    save_choices(cfg, &c)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES: &str = r#"{"name": "Notes", "actions": [
        {"name": "note_create", "description": "Create a note.", "risk": "medium"},
        {"name": "note_list", "risk": "low"},
        {"name": "note_delete", "risk": "high", "requires_confirmation": true},
        {"name": "note_wipe", "risk": "critical"}]}"#;

    /// a host with the agent and the notes plugin
    fn host(agent_env: &str) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let plugins = d.path().join("plugins.d");
        std::fs::create_dir_all(&plugins).unwrap();
        for (id, manifest) in [("agent", "{}"), ("notes", NOTES)] {
            let dir = d.path().join("bin").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("plugin.json"), manifest).unwrap();
            std::fs::write(dir.join(id), "").unwrap();
            let env = if id == "agent" { agent_env } else { "" };
            std::fs::write(
                plugins.join(format!("{id}.yaml")),
                format!("id: {id}\nbinary: {}\n{env}", dir.join(id).display()),
            )
            .unwrap();
        }
        let main = d.path().join("config.yaml");
        std::fs::write(&main, "port: 9999\n").unwrap();
        (d, main)
    }

    fn run(main: &Path) -> (bool, Vec<String>, BTreeSet<String>) {
        let cfg = crate::config::load(main).unwrap();
        let always = Always::default();
        let changed = sync(&cfg, &always).unwrap();
        let env = load_def(&cfg, "agent").unwrap().env().unwrap();
        let set = always.lock().unwrap().clone();
        (changed, listed(&env), set)
    }

    fn set(main: &Path, name: &str, mode: Mode) {
        let cfg = crate::config::load(main).unwrap();
        change(&cfg, Some([(name.to_string(), mode)].into())).unwrap();
    }

    fn mode(main: &Path, name: &str) -> String {
        let v = view(&crate::config::load(main).unwrap()).unwrap();
        let mut all = v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["actions"].as_array().unwrap());
        let a = all.find(|a| a["name"] == name).unwrap();
        a["mode"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_new_install_gets_tools_by_their_risk() {
        let (_d, main) = host("");
        let (changed, allowed, always) = run(&main);
        assert!(changed);
        for a in ["look_change", "block_add", "note_create", "note_delete"] {
            assert!(allowed.iter().any(|x| x == a), "{a}: {allowed:?}");
        }
        assert!(!allowed.iter().any(|x| x == "note_wipe"));
        assert!(always.is_empty());
        assert_eq!(mode(&main, "note_create"), "allow");
        assert_eq!(mode(&main, "note_delete"), "ask");
        // nothing more to do the next time
        assert!(!run(&main).0);
    }

    #[test]
    fn a_hand_written_list_is_kept_and_gets_the_apps_own_actions() {
        let (d, main) = host(
            "env:\n  - AGENT_PLUGIN_ALLOWED_ACTIONS=note_list,note_delete,phone.battery\n  - AGENT_PLUGIN_AI_MAX_TOKENS=384\n  - OTHER=1\n",
        );
        let (changed, allowed, _) = run(&main);
        assert!(changed);
        assert!(allowed.iter().any(|x| x == "block_add"));
        assert!(allowed.iter().any(|x| x == "phone.battery"));
        assert!(!allowed.iter().any(|x| x == "note_create"), "{allowed:?}");
        assert_eq!(mode(&main, "note_create"), "off");
        assert_eq!(mode(&main, "phone.battery"), "allow");
        let yaml = std::fs::read_to_string(d.path().join("plugins.d/agent.yaml")).unwrap();
        assert!(yaml.contains("MAX_TOKENS=4096") && yaml.contains("OTHER=1"));
        // a phone's action can be turned off and on again
        set(&main, "phone.battery", Mode::Off);
        assert!(!run(&main).1.iter().any(|x| x == "phone.battery"));
        assert_eq!(mode(&main, "phone.battery"), "off");
        // the defaults come back for what has them
        change(&crate::config::load(&main).unwrap(), None).unwrap();
        run(&main);
        assert_eq!(mode(&main, "note_create"), "allow");
        assert_eq!(mode(&main, "phone.battery"), "off");
    }

    #[test]
    fn ask_goes_to_the_tools_file_and_always_to_the_app() {
        let (d, main) = host("");
        run(&main);
        set(&main, "note_create", Mode::Ask);
        set(&main, "note_delete", Mode::Allow);
        set(&main, "note_wipe", Mode::Allow);
        let (_, allowed, always) = run(&main);
        let file = d.path().join("agent-tools.json");
        let read = || std::fs::read_to_string(&file).unwrap();
        assert!(read().contains("note_create"));
        assert_eq!(always, ["note_delete".to_string()].into());
        // critical: allowed, but never without a question
        assert!(allowed.iter().any(|x| x == "note_wipe"));
        assert!(read().contains("note_wipe"));
        assert_eq!(mode(&main, "note_wipe"), "ask");
        set(&main, "note_create", Mode::Allow);
        // only the tools file changed: the agent reads it by itself
        assert!(!run(&main).0);
        assert!(!read().contains("note_create"));
    }

    #[test]
    fn what_changes_settings_is_asked_about_every_time() {
        let (_d, main) = host("");
        let name = crate::settings_actions::EVENT_ALLOW;
        let (_, allowed, always) = run(&main);
        assert!(allowed.iter().any(|x| x == name));
        assert!(always.is_empty());
        assert_eq!(mode(&main, name), "ask");
        set(&main, name, Mode::Allow);
        assert!(run(&main).2.is_empty(), "«always» does not stick");
        assert_eq!(mode(&main, name), "ask");
        assert!(is_critical(&crate::config::load(&main).unwrap(), name));
        set(&main, name, Mode::Off);
        assert!(!run(&main).1.iter().any(|x| x == name));
    }

    #[test]
    fn the_operators_tool_entries_stay() {
        let (d, main) = host("");
        let file = d.path().join("agent-tools.json");
        std::fs::write(
            &file,
            r#"{"tools": [{"name": "note_list", "description": "Мои заметки", "requires_confirmation": false}]}"#,
        )
        .unwrap();
        set(&main, "note_list", Mode::Ask);
        run(&main);
        set(&main, "note_list", Mode::Allow);
        run(&main);
        let v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(v["tools"][0]["description"], "Мои заметки");
        assert_eq!(v["tools"][0]["requires_confirmation"], false);
    }
}
