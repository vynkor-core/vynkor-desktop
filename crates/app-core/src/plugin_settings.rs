//! the settings of one plugin as a form: what its manifest's `config_schema` lists,
//! read from and written to the `env` of `plugins.d/<id>.yaml`.
//!
//! A secret goes one way: the window learns that it is set, never what it is.

use serde_json::{json, Value};

use crate::ai_setup::{env_get, env_set, load_def, write_atomic, Def, Env};
use crate::choices::{Choice, Wiring};
use crate::config::LoadedConfig;

const MAX_VALUE: usize = 16 * 1024;

/// written by other screens, or losing the old value would lose data
const NOT_HERE: [&str; 4] = [
    crate::rule_approvals::APPROVED,
    "AGENT_PLUGIN_ALLOWED_ACTIONS",
    "AI_PLUGIN_ALLOWED_KEY_ENVS",
    "SECRETS_PLUGIN_MASTER_KEY",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Integer,
    Number,
    Bool,
    Choice,
    Secret,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Integer => "integer",
            Kind::Number => "number",
            Kind::Bool => "bool",
            Kind::Choice => "choice",
            Kind::Secret => "secret",
        }
    }
}

struct Field {
    key: String,
    kind: Kind,
    required: bool,
    schema: Value,
}

/// A plugin that reads its passwords by name has two settings for it: the names it may
/// read and the one it reads by default. The form shows the password itself instead.
struct Handles {
    /// `EMAIL_PLUGIN_ALLOWED_CRED_ENVS`
    list: String,
    /// `EMAIL_PLUGIN_DEFAULT_CREDENTIALS_ENV`
    default: String,
    /// the name in use when neither says one
    fallback: String,
    /// the plugin itself falls back to that name
    built_in: bool,
}

impl Handles {
    fn find(id: &str, schema: &Value) -> Option<Handles> {
        let props = schema["properties"].as_object()?;
        let list = props
            .keys()
            .find(|k| k.contains("_ALLOWED_") && k.ends_with("_ENVS"))?;
        let default = props
            .keys()
            .find(|k| k.ends_with("_ENV") && !k.contains("_ALLOWED_"))?;
        let built_in = props[default]["default"].as_str().filter(|n| is_name(n));
        Some(Handles {
            list: list.clone(),
            default: default.clone(),
            fallback: built_in.map_or_else(
                || format!("{}_SECRET", id.to_uppercase().replace(['-', '.'], "_")),
                str::to_string,
            ),
            built_in: built_in.is_some(),
        })
    }

    /// the one in use first, then the others the plugin may read
    fn names(&self, env: &[String]) -> Vec<String> {
        let listed = items(env_get(env, &self.list).unwrap_or_default());
        let main = env_get(env, &self.default)
            .map(str::trim)
            .filter(|n| is_name(n))
            .map(str::to_string)
            .or_else(|| (!self.built_in).then(|| listed.first().cloned()).flatten())
            .unwrap_or_else(|| self.fallback.clone());
        let mut names = vec![main];
        for n in listed {
            if is_name(&n) && !names.contains(&n) {
                names.push(n);
            }
        }
        names
    }

    fn allow(&self, env: &mut Env, name: &str) {
        let mut listed = items(env_get(env, &self.list).unwrap_or_default());
        if !listed.iter().any(|n| n == name) {
            listed.push(name.to_string());
            env_set(env, &self.list, &listed.join(","));
        }
        if !self.built_in && env_get(env, &self.default).unwrap_or_default().is_empty() {
            env_set(env, &self.default, name);
        }
    }
}

fn items(list: &str) -> Vec<String> {
    list.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn kind_of(key: &str, s: &Value) -> Kind {
    if s["enum"].as_array().is_some_and(|a| !a.is_empty()) {
        return Kind::Choice;
    }
    match s["type"].as_str() {
        Some("integer") => return Kind::Integer,
        Some("number") => return Kind::Number,
        Some("boolean") => return Kind::Bool,
        _ => {}
    }
    let marked = s["writeOnly"] == true || s["format"] == "password";
    let named = [
        "_TOKEN",
        "_PASSWORD",
        "_API_HASH",
        "_API_KEY",
        "_ACCESS_KEY",
        "_ACCESS_KEY_ID",
        "_ENCRYPTION_KEY",
        "_MASTER_KEY",
    ]
    .iter()
    .any(|end| key.ends_with(end));
    if marked || named {
        Kind::Secret
    } else {
        Kind::Text
    }
}

/// what the form shows, in its order: what must be filled in, passwords, the rest
fn fields(id: &str, schema: &Value, env: &[String]) -> Vec<Field> {
    let handles = Handles::find(id, schema);
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut out: Vec<Field> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| is_name(k) && !NOT_HERE.contains(&k.as_str()))
        // they switch a plugin to made-up answers, for its own tests
        .filter(|(k, _)| !k.ends_with("_STUB"))
        .filter(|(k, _)| {
            handles
                .as_ref()
                .is_none_or(|h| **k != h.list && **k != h.default)
        })
        .map(|(k, s)| Field {
            key: k.clone(),
            kind: kind_of(k, s),
            required: required.contains(&k.as_str()),
            schema: s.clone(),
        })
        .collect();
    if let Some(h) = &handles {
        for (i, name) in h.names(env).into_iter().enumerate() {
            out.push(Field {
                key: name,
                kind: Kind::Secret,
                required: i == 0 && required.contains(&h.list.as_str()),
                schema: json!({}),
            });
        }
    }
    out.sort_by_key(|f| (!f.required, f.kind != Kind::Secret));
    out
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn describe(id: &str, schema: &Value, env: &[String]) -> Vec<Value> {
    fields(id, schema, env)
        .iter()
        .map(|f| {
            let set = env_get(env, &f.key).is_some_and(|v| !v.is_empty());
            let value = if f.kind == Kind::Secret {
                ""
            } else {
                env_get(env, &f.key).unwrap_or_default()
            };
            json!({
                "key": f.key,
                "kind": f.kind.as_str(),
                "title": f.schema["title"].as_str().unwrap_or_default(),
                "description": f.schema["description"].as_str().unwrap_or_default(),
                "words": f.schema["x-words"],
                "required": f.required,
                "set": set,
                "value": value,
                "default": text(&f.schema["default"]),
                "options": f.schema["enum"].as_array().into_iter().flatten()
                    .map(text).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// the value as the plugin will read it, or why it is not one
fn checked(f: &Field, raw: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("{}: {why}", f.key));
    if raw.len() > MAX_VALUE {
        return bad("too long");
    }
    // one line of `env`; a NUL would keep the plugin from starting at all
    if raw.chars().any(|c| matches!(c, '\n' | '\r' | '\0')) {
        return bad("must be one line");
    }
    let value = raw.trim();
    let range = |n: f64| {
        let (min, max) = (f.schema["minimum"].as_f64(), f.schema["maximum"].as_f64());
        if min.is_some_and(|m| n < m) {
            Err(format!("{}: at least {}", f.key, f.schema["minimum"]))
        } else if max.is_some_and(|m| n > m) {
            Err(format!("{}: at most {}", f.key, f.schema["maximum"]))
        } else {
            Ok(value.to_string())
        }
    };
    match f.kind {
        Kind::Integer => match value.parse::<i64>() {
            Ok(n) => range(n as f64),
            Err(_) => bad("must be a whole number"),
        },
        Kind::Number => match value.parse::<f64>() {
            Ok(n) if n.is_finite() => range(n),
            _ => bad("must be a number"),
        },
        Kind::Bool if !matches!(value, "true" | "false") => bad("must be true or false"),
        Kind::Choice
            if !f.schema["enum"]
                .as_array()
                .is_some_and(|a| a.iter().any(|o| text(o) == value)) =>
        {
            bad("is not one of the choices")
        }
        Kind::Text if f.schema["pattern"] == "^https://" && !value.starts_with("https://") => {
            bad("must start with https://")
        }
        _ => Ok(value.to_string()),
    }
}

/// puts `values` in `env`; an empty one removes the line
fn put(
    id: &str,
    schema: &Value,
    env: &mut Env,
    values: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    let fields = fields(id, schema, env);
    let handles = Handles::find(id, schema);
    for (key, value) in values {
        let field = fields
            .iter()
            .find(|f| f.key == *key)
            .ok_or_else(|| format!("{key} is not a setting of this plugin"))?;
        let raw = value
            .as_str()
            .ok_or_else(|| format!("{key}: must be text"))?;
        if raw.trim().is_empty() {
            env.retain(|e| e.split('=').next() != Some(key.as_str()));
            continue;
        }
        env_set(env, key, &checked(field, raw)?);
        if let Some(h) = &handles {
            if h.names(env).contains(key) {
                h.allow(env, key);
            }
        }
    }
    Ok(())
}

fn schema(cfg: &LoadedConfig, id: &str) -> Result<Value, String> {
    let def = cfg
        .kernel
        .plugins
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| format!("the `{id}` plugin is not set up on this computer"))?;
    let path = std::path::Path::new(&def.binary).with_file_name("plugin.json");
    let manifest: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    Ok(manifest["config_schema"].clone())
}

/// `words`: `{en: {title, hint}, ru: …}` of a setting most people touch
/// `{fields: [{key, kind, title, description, words, required, set, value, default, options}]}`
pub(crate) fn get(cfg: &LoadedConfig, id: &str) -> Result<Value, String> {
    let schema = schema(cfg, id)?;
    if fields(id, &schema, &[]).is_empty() {
        return Ok(json!({"fields": []}));
    }
    let env = load_def(cfg, id)?.env()?;
    Ok(json!({"fields": describe(id, &schema, &env)}))
}

/// false when nothing changed
pub(crate) fn set(cfg: &LoadedConfig, id: &str, values: &Value) -> Result<bool, String> {
    let values = values.as_object().ok_or("the settings must be an object")?;
    let schema = schema(cfg, id)?;
    let mut def = load_def(cfg, id)?;
    let before = def.env()?;
    let mut env = before.clone();
    put(id, &schema, &mut env, values)?;
    if env == before {
        return Ok(false);
    }
    if describe(id, &schema, &env)
        .iter()
        .any(|f| f["kind"] == "secret" && f["set"] == true)
    {
        def.mode = 0o600;
    }
    def.edit(|e| *e = env)?;
    if id == AUTOMATIONS {
        open_events(&mut def, &before)?;
    }
    save(&def)?;
    Ok(true)
}

pub(crate) const AUTOMATIONS: &str = "automations";
const EVENT_TYPES: &str = "AUTOMATIONS_PLUGIN_EVENT_TYPES";

/// The kernel hands a plugin only the events its drop-in lists in `allowed_events`, so the
/// list the plugin reads means nothing without the same names there. What was taken off the
/// plugin's list goes, what somebody wrote only there stays
fn open_events(def: &mut Def, before: &Env) -> Result<(), String> {
    let list = |env: &Env| items(env_get(env, EVENT_TYPES).unwrap_or_default());
    let (old, now) = (list(before), list(&def.env()?));
    let mut open: Vec<String> = match def.doc.get("allowed_events") {
        None | Some(serde_yaml::Value::Null) => vec![],
        Some(v) => serde_yaml::from_value(v.clone())
            .map_err(|_| format!("{}: `allowed_events` is not a list", def.path.display()))?,
    };
    let was = open.clone();
    open.retain(|e| now.contains(e) || !old.contains(e));
    for e in now {
        if !open.contains(&e) {
            open.push(e);
        }
    }
    if open == was {
        return Ok(());
    }
    let path = def.path.display().to_string();
    def.doc
        .as_mapping_mut()
        .ok_or_else(|| format!("{path} is not a plugin definition"))?
        .insert(
            "allowed_events".into(),
            serde_yaml::Value::Sequence(open.into_iter().map(Into::into).collect()),
        );
    Ok(())
}

/// The assistant does not set these up, not even with a yes: what it may do itself, which
/// model and keys it uses, where plugins may go and what they start. Automations get an
/// event with an action of its own
const CLOSED: [&str; 7] = [
    "agent",
    "ai",
    AUTOMATIONS,
    "database",
    "mcp",
    "network",
    "secrets",
];

/// One setting of a plugin is closed to the assistant: a secret, whatever decides who may do
/// what, and every address, path or program. A plugin that takes its password to another
/// address gives it away, and one tap on «Allow» is not enough for that
fn closed(f: &Field, services: &[&str]) -> bool {
    const ACCESS: [&str; 10] = [
        "ALLOW",
        "ALLOWED",
        "ALLOWLIST",
        "GRANTS",
        "PERMISSION",
        "PERMISSIONS",
        "SANDBOX",
        "SENSITIVE",
        "TARGETS",
        "CALLERS",
    ];
    const PLACES: [&str; 29] = [
        "BINARY",
        "CERT",
        "COMMAND",
        "CREDENTIALS",
        "DIR",
        "DIRS",
        "ENDPOINT",
        "ENV",
        "ENVS",
        "FILE",
        "HASH",
        "HOST",
        "HOSTS",
        "KEY",
        "PASSWORD",
        "PATH",
        "PLAYER",
        "PROXY",
        "ROOTS",
        "SECRET",
        "SERVER",
        "SERVERS",
        "SOCKET",
        "SOURCES",
        "TARGET",
        "TOKEN",
        "URL",
        "URLS",
        "USERNAME",
    ];
    let has = |list: &[&str]| f.key.split('_').any(|w| list.contains(&w));
    f.kind == Kind::Secret
        || has(&ACCESS)
        || services.contains(&f.key.as_str())
        || f.kind == Kind::Text && (has(&PLACES) || f.key.ends_with("_API_BASE"))
}

/// the settings that pick an online service: with one goes its address in the list of
/// allowed hosts
fn services(schema: &Value) -> Vec<&str> {
    let options = schema["x-choices"]["options"].as_object();
    options
        .into_iter()
        .flat_map(|o| o.values())
        .flat_map(|c| {
            let set = c["set"].as_object().into_iter().flat_map(|s| s.keys());
            set.map(String::as_str)
                .chain(c["address"].as_str())
                .chain(c["secret"].as_str())
        })
        .collect()
}

/// the settings of `id` as the assistant sees them: a closed one is only named
pub(crate) fn for_assistant(cfg: &LoadedConfig, id: &str) -> Result<Value, String> {
    let schema = schema(cfg, id)?;
    let all = fields(id, &schema, &[]);
    let (open, shut): (Vec<Field>, Vec<Field>) = if CLOSED.contains(&id) {
        (vec![], all)
    } else {
        let services = services(&schema);
        all.into_iter().partition(|f| !closed(f, &services))
    };
    let env = if open.is_empty() {
        vec![]
    } else {
        load_def(cfg, id)?.env()?
    };
    let some = |v: &Value| (!v.is_null()).then(|| v.clone());
    let rows: Vec<Value> = open
        .iter()
        .map(|f| {
            let mut row = json!({
                "key": f.key,
                "kind": f.kind.as_str(),
                "value": env_get(&env, &f.key).unwrap_or_default(),
            });
            for (name, from) in [
                ("description", "description"),
                ("default", "default"),
                ("options", "enum"),
                ("min", "minimum"),
                ("max", "maximum"),
            ] {
                if let Some(v) = some(&f.schema[from]) {
                    row[name] = v;
                }
            }
            row
        })
        .collect();
    Ok(json!({
        "plugin": id,
        "settings": rows,
        "only_the_user": shut.iter().map(|f| &f.key).collect::<Vec<_>>(),
    }))
}

/// one setting before and after; empty: not set
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Change {
    pub key: String,
    pub from: String,
    pub to: String,
}

/// what fits in the question without being cut
const SHOWN: usize = 160;
const CHANGES: usize = 5;

/// The changes the person said yes to, all or none. `from` was in the question, so it has
/// to be true: a setting that holds something else is not touched. `back`: an old value
/// returns, whoever wrote it
pub(crate) fn change(
    cfg: &LoadedConfig,
    id: &str,
    changes: &[Change],
    back: bool,
) -> Result<(), String> {
    if CLOSED.contains(&id) {
        return Err(format!("only the user changes the settings of `{id}`"));
    }
    if changes.is_empty() || changes.len() > CHANGES {
        return Err(format!("give 1 to {CHANGES} changes"));
    }
    let schema = schema(cfg, id)?;
    let fields = fields(id, &schema, &[]);
    let services = services(&schema);
    let env = load_def(cfg, id)?.env()?;
    let mut values = serde_json::Map::new();
    for c in changes {
        let f = fields
            .iter()
            .find(|f| f.key == c.key)
            .ok_or_else(|| format!("{} is not a setting of `{id}`", c.key))?;
        if closed(f, &services) {
            return Err(format!("{}: only the user changes this one", c.key));
        }
        let now = env_get(&env, &c.key).unwrap_or_default();
        if now.trim() != c.from.trim() {
            return Err(format!(
                "{} is \"{now}\" now, not \"{}\"; nothing was changed",
                c.key, c.from
            ));
        }
        let to = c.to.trim();
        if to == now.trim() {
            return Err(format!("{} is \"{now}\" already", c.key));
        }
        if !back && (to.chars().count() > SHOWN || to.chars().any(hides)) {
            return Err(format!(
                "{}: too long or unreadable to show in the question",
                c.key
            ));
        }
        // a path or an address in a setting whose name does not say so
        if !back
            && f.kind == Kind::Text
            && (to.starts_with(['/', '~', '.', '$']) || to.contains("://"))
        {
            return Err(format!(
                "{}: only the user sets a path or an address",
                c.key
            ));
        }
        if values.insert(c.key.clone(), to.into()).is_some() {
            return Err(format!("{} is there twice", c.key));
        }
    }
    set(cfg, id, &Value::Object(values)).map(|_| ())
}

/// a character that is not seen, or that turns the text around it
fn hides(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// `plugin.<id>.<event>`, or every event of that one plugin with a `*` at the end
fn event_source(event: &str) -> Option<&str> {
    let (id, name) = event.strip_prefix("plugin.")?.split_once('.')?;
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    let name = name.strip_suffix('*').map_or(name, |rest| {
        // `plugin.x.*` and `plugin.x.door_*`
        if rest.is_empty() {
            "any"
        } else {
            rest
        }
    });
    (event.len() <= 128 && plain(id) && plain(name)).then_some(id)
}

/// automations may react to `event` from now on; false when they already could
pub(crate) fn allow_event(cfg: &LoadedConfig, event: &str) -> Result<bool, String> {
    if event_source(event).is_none() {
        return Err(format!(
            "`{event}` is not an event of one plugin; write it as plugin.<id>.<event>"
        ));
    }
    let mut def = load_def(cfg, AUTOMATIONS)?;
    let had = def.doc.clone();
    let before = def.env()?;
    let mut list = items(env_get(&before, EVENT_TYPES).unwrap_or_default());
    if !list
        .iter()
        .any(|e| vynkor::events::pattern::covers(e, event))
    {
        list.push(event.to_string());
        def.edit(|env| env_set(env, EVENT_TYPES, &list.join(",")))?;
    }
    open_events(&mut def, &before)?;
    if def.doc == had {
        return Ok(false);
    }
    save(&def)?;
    Ok(true)
}

/// the events `automations` listens to, if it is installed here
pub(crate) fn automation_events(cfg: &LoadedConfig) -> Option<Vec<String>> {
    let env = load_def(cfg, AUTOMATIONS).ok()?.env().ok()?;
    Some(items(env_get(&env, EVENT_TYPES).unwrap_or_default()))
}

/// the plugin an event comes from, unless it is set up on this computer
pub(crate) fn missing_source(cfg: &LoadedConfig, event: &str) -> Option<String> {
    event_source(event)
        .filter(|id| !cfg.kernel.plugins.iter().any(|p| p.id == *id))
        .map(str::to_string)
}

/// the `env` of the plugin, for the app only: it has the keys in it
pub(crate) fn values(cfg: &LoadedConfig, id: &str) -> std::collections::BTreeMap<String, String> {
    load_def(cfg, id)
        .and_then(|d| d.env())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| e.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// the services the plugin can work with; an option that names something other than
/// the plugin's own settings is left out
pub(crate) fn wiring(cfg: &LoadedConfig, id: &str) -> Result<Wiring, String> {
    let schema = schema(cfg, id)?;
    let mut w: Wiring = serde_json::from_value(schema["x-choices"].clone()).unwrap_or_default();
    let own = |k: &str| !schema["properties"][k].is_null() && !NOT_HERE.contains(&k);
    w.options.retain(|_, c| {
        c.set.keys().all(|k| own(k))
            && c.address.as_deref().is_none_or(own)
            && c.secret
                .as_deref()
                .is_none_or(|k| is_name(k) && !NOT_HERE.contains(&k))
    });
    Ok(w)
}

/// may plugins reach `host`; false when nothing changed. Without a list of allowed
/// hosts the `network` plugin lets the whole internet through: there is nothing to add
pub(crate) fn let_through(cfg: &LoadedConfig, host: &str, open: bool) -> Result<bool, String> {
    const LIST: &str = "NETWORK_PLUGIN_ALLOWED_HOSTS";
    if !cfg.kernel.plugins.iter().any(|p| p.id == "network") {
        return Ok(false);
    }
    let mut def = load_def(cfg, "network")?;
    let before = def.env()?;
    let mut hosts = items(env_get(&before, LIST).unwrap_or_default());
    if hosts.is_empty() || hosts.iter().any(|h| h == host) == open {
        return Ok(false);
    }
    if open {
        hosts.push(host.into());
    } else {
        hosts.retain(|h| h != host);
        // an empty list would let everything through
        if hosts.is_empty() {
            return Ok(false);
        }
    }
    let mut env = before;
    env_set(&mut env, LIST, &hosts.join(","));
    def.edit(|e| *e = env)?;
    save(&def)?;
    Ok(true)
}

/// may the plugin read public pages, although there is a list of allowed hosts; the
/// `network` plugin (0.1.3) keeps private addresses closed. False when nothing changed
pub(crate) fn let_read(cfg: &LoadedConfig, id: &str) -> Result<bool, String> {
    const READERS: &str = "NETWORK_PLUGIN_PUBLIC_CALLERS";
    if !cfg.kernel.plugins.iter().any(|p| p.id == "network") {
        return Ok(false);
    }
    let mut def = load_def(cfg, "network")?;
    let mut env = def.env()?;
    let mut readers = items(env_get(&env, READERS).unwrap_or_default());
    if env_get(&env, "NETWORK_PLUGIN_ALLOWED_HOSTS").is_none_or(str::is_empty)
        || readers.iter().any(|r| r == id)
    {
        return Ok(false);
    }
    readers.push(id.into());
    env_set(&mut env, READERS, &readers.join(","));
    def.edit(|e| *e = env)?;
    save(&def)?;
    Ok(true)
}

/// the settings of `choice`, and `value` as its key or address unless it is empty;
/// false when nothing changed
pub(crate) fn choose(
    cfg: &LoadedConfig,
    id: &str,
    choice: &Choice,
    value: &str,
) -> Result<bool, String> {
    // one line of `env`
    if value.len() > MAX_VALUE || value.chars().any(char::is_control) {
        return Err("must be one line".into());
    }
    let schema = schema(cfg, id)?;
    let mut def = load_def(cfg, id)?;
    let before = def.env()?;
    let mut env = before.clone();
    for (k, v) in &choice.set {
        env_set(&mut env, k, v);
    }
    if let Some(input) = choice.input() {
        if !value.is_empty() {
            env_set(&mut env, input, value);
        } else if env_get(&env, input).is_none_or(str::is_empty) {
            return Err("a key or an address is needed".into());
        }
    }
    if let Some(name) = &choice.secret {
        if let Some(h) = Handles::find(id, &schema) {
            h.allow(&mut env, name);
        }
        def.mode = 0o600;
    }
    if env == before {
        return Ok(false);
    }
    def.edit(|e| *e = env)?;
    save(&def)?;
    Ok(true)
}

pub(crate) fn remove(cfg: &LoadedConfig, id: &str, key: &str) -> Result<bool, String> {
    let mut def = load_def(cfg, id)?;
    let before = def.env()?;
    let mut env = before.clone();
    env.retain(|e| e.split('=').next() != Some(key));
    if env == before {
        return Ok(false);
    }
    def.edit(|e| *e = env)?;
    save(&def)?;
    Ok(true)
}

pub(crate) fn save(def: &Def) -> Result<(), String> {
    let body = serde_yaml::to_string(&def.doc).map_err(|e| e.to_string())?;
    write_atomic(&def.path, &body, def.mode)
        .map_err(|e| format!("cannot write {}: {e}", def.path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn email() -> Value {
        json!({
            "properties": {
                "EMAIL_PLUGIN_ALLOWED_CRED_ENVS": {"type": "string"},
                "EMAIL_PLUGIN_DEFAULT_ACCOUNT": {"type": "string", "description": "Mailbox"},
                "EMAIL_PLUGIN_DEFAULT_CREDENTIALS_ENV": {"type": "string"},
                "EMAIL_PLUGIN_DEFAULT_IMAP_PORT": {"type": "integer", "minimum": 1, "maximum": 65535},
                "EMAIL_PLUGIN_SMTP_STUB": {"type": "string"},
                "EMAIL_PLUGIN_SECURITY": {"type": "string", "enum": ["tls", "starttls"], "default": "tls"}
            },
            "required": ["EMAIL_PLUGIN_ALLOWED_CRED_ENVS"]
        })
    }

    /// a computer with the plugin `email` and this `env`
    fn computer(schema: &Value, env: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("email");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(d.path().join("plugins.d")).unwrap();
        std::fs::write(
            home.join("plugin.json"),
            json!({"plugin_id": "email", "config_schema": schema}).to_string(),
        )
        .unwrap();
        let yaml = d.path().join("plugins.d/email.yaml");
        std::fs::write(
            &yaml,
            format!(
                "id: email\nbinary: {}\nrestart: on-failure\n{env}",
                home.join("email").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&yaml, std::fs::Permissions::from_mode(0o644)).unwrap();
        let main = d.path().join("config.yaml");
        std::fs::write(
            &main,
            format!("data_dir: {}\n", d.path().join("data").display()),
        )
        .unwrap();
        (d, main)
    }

    fn cfg(main: &std::path::Path) -> LoadedConfig {
        crate::config::load(main).unwrap()
    }

    fn field<'a>(form: &'a Value, key: &str) -> &'a Value {
        form["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == key)
            .unwrap_or_else(|| panic!("no {key} in {form}"))
    }

    #[test]
    fn a_password_is_asked_for_instead_of_the_names_of_variables() {
        let (d, main) = computer(&email(), "");
        let form = get(&cfg(&main), "email").unwrap();
        let keys: Vec<_> = form["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "EMAIL_SECRET",
                "EMAIL_PLUGIN_DEFAULT_ACCOUNT",
                "EMAIL_PLUGIN_DEFAULT_IMAP_PORT",
                "EMAIL_PLUGIN_SECURITY"
            ]
        );
        assert_eq!(field(&form, "EMAIL_SECRET")["required"], true);
        assert_eq!(field(&form, "EMAIL_SECRET")["set"], false);

        let values =
            json!({"EMAIL_SECRET": "hunter2=x", "EMAIL_PLUGIN_DEFAULT_ACCOUNT": " a@b.c "});
        assert!(set(&cfg(&main), "email", &values).unwrap());
        let yaml = d.path().join("plugins.d/email.yaml");
        let saved = std::fs::read_to_string(&yaml).unwrap();
        for line in [
            "EMAIL_SECRET=hunter2=x",
            "EMAIL_PLUGIN_ALLOWED_CRED_ENVS=EMAIL_SECRET",
            "EMAIL_PLUGIN_DEFAULT_CREDENTIALS_ENV=EMAIL_SECRET",
            "EMAIL_PLUGIN_DEFAULT_ACCOUNT=a@b.c",
            "restart: on-failure",
        ] {
            assert!(saved.contains(line), "{line} is not in {saved}");
        }
        assert_eq!(
            std::fs::metadata(&yaml).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // the kernel's own reader takes the file, and the window never sees the password
        let form = get(&cfg(&main), "email").unwrap();
        assert_eq!(field(&form, "EMAIL_SECRET")["set"], true);
        assert!(!form.to_string().contains("hunter2"));
        assert!(!set(&cfg(&main), "email", &values).unwrap(), "same again");
    }

    #[test]
    fn a_name_somebody_chose_before_is_kept() {
        let (d, main) = computer(
            &email(),
            "env:\n- EMAIL_PLUGIN_ALLOWED_CRED_ENVS=WORK_PASS,HOME_PASS\n- WORK_PASS=one\n- OTHER=kept\n",
        );
        let form = get(&cfg(&main), "email").unwrap();
        assert_eq!(field(&form, "WORK_PASS")["set"], true);
        assert_eq!(field(&form, "HOME_PASS")["set"], false);
        set(&cfg(&main), "email", &json!({"HOME_PASS": "two"})).unwrap();
        let saved = std::fs::read_to_string(d.path().join("plugins.d/email.yaml")).unwrap();
        assert!(saved.contains("ALLOWED_CRED_ENVS=WORK_PASS,HOME_PASS"));
        assert!(saved.contains("WORK_PASS=one") && saved.contains("OTHER=kept"));
        // cleared: the line goes, the rest stays
        set(&cfg(&main), "email", &json!({"WORK_PASS": ""})).unwrap();
        let saved = std::fs::read_to_string(d.path().join("plugins.d/email.yaml")).unwrap();
        assert!(!saved.contains("WORK_PASS=one") && saved.contains("HOME_PASS=two"));
    }

    #[test]
    fn a_bad_value_changes_nothing() {
        let (d, main) = computer(&email(), "");
        let yaml = d.path().join("plugins.d/email.yaml");
        let before = std::fs::read_to_string(&yaml).unwrap();
        for bad in [
            json!({"EMAIL_PLUGIN_DEFAULT_IMAP_PORT": "many"}),
            json!({"EMAIL_PLUGIN_DEFAULT_IMAP_PORT": "70000"}),
            json!({"EMAIL_PLUGIN_SECURITY": "none"}),
            json!({"EMAIL_PLUGIN_DEFAULT_ACCOUNT": "a\nLD_PRELOAD=x"}),
            json!({"LD_PRELOAD": "/tmp/x.so"}),
            json!({"EMAIL_PLUGIN_DEFAULT_ACCOUNT": 5}),
            // the good one before it is not saved either
            json!({"EMAIL_PLUGIN_DEFAULT_ACCOUNT": "a@b.c", "EMAIL_PLUGIN_SECURITY": "none"}),
        ] {
            assert!(set(&cfg(&main), "email", &bad).is_err(), "{bad}");
        }
        assert_eq!(std::fs::read_to_string(&yaml).unwrap(), before);
    }

    #[test]
    fn a_plugin_with_its_own_name_for_the_key_keeps_it() {
        let schema = json!({"properties": {
            "GITHUB_PLUGIN_ALLOWED_PAT_ENVS": {"type": "string"},
            "GITHUB_PLUGIN_PAT_ENV": {"type": "string", "default": "GITHUB_TOKEN"}
        }});
        let mut env = vec![];
        let values = json!({"GITHUB_TOKEN": "t"});
        put("github", &schema, &mut env, values.as_object().unwrap()).unwrap();
        assert_eq!(
            env,
            [
                "GITHUB_TOKEN=t",
                "GITHUB_PLUGIN_ALLOWED_PAT_ENVS=GITHUB_TOKEN"
            ]
        );
    }

    #[test]
    fn secrets_are_told_from_other_settings() {
        let text = json!({"type": "string"});
        for (key, kind) in [
            ("MQTT_PLUGIN_PASSWORD", Kind::Secret),
            ("CLOUD_SYNC_PLUGIN_S3_SECRET_ACCESS_KEY", Kind::Secret),
            ("CLOUD_SYNC_PLUGIN_S3_KEY", Kind::Text),
            ("HOTKEY_PLUGIN_BINDINGS", Kind::Text),
        ] {
            assert_eq!(kind_of(key, &text), kind, "{key}");
        }
        assert_eq!(
            kind_of("AGENT_PLUGIN_AI_MAX_TOKENS", &json!({"type": "integer"})),
            Kind::Integer
        );
        assert_eq!(
            kind_of("X", &json!({"type": "string", "writeOnly": true})),
            Kind::Secret
        );
    }

    #[test]
    fn the_vault_key_and_the_assistants_tools_are_not_here() {
        let schema = json!({"properties": {
            "SECRETS_PLUGIN_MASTER_KEY": {"type": "string"},
            "AGENT_PLUGIN_ALLOWED_ACTIONS": {"type": "string"}
        }});
        assert!(fields("secrets", &schema, &[]).is_empty());
    }

    #[test]
    fn a_service_is_chosen_switched_and_forgotten() {
        use crate::choices::{choose, forget, open_host, view, List};
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("find");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(d.path().join("plugins.d")).unwrap();
        let schema = json!({
            "properties": {
                "FIND_ALLOWED_KEY_ENVS": {"type": "string"},
                "FIND_DEFAULT_KEY_ENV": {"type": "string"},
                "FIND_PROVIDER": {"type": "string", "enum": ["one", "own"]},
                "FIND_URL": {"type": "string"}
            },
            "x-choices": {"list": "find", "reads_pages": true, "options": {
                "one": {"set": {"FIND_PROVIDER": "one", "FIND_DEFAULT_KEY_ENV": "FIND_ONE_KEY"},
                        "secret": "FIND_ONE_KEY", "host": "api.one.com"},
                "own": {"set": {"FIND_PROVIDER": "own"}, "address": "FIND_URL"},
                "bad": {"set": {"LD_PRELOAD": "x"}},
                "bad2": {"secret": "A=B"}
            }}
        });
        let manifest = json!({"plugin_id": "find", "config_schema": schema});
        std::fs::write(home.join("plugin.json"), manifest.to_string()).unwrap();
        let yaml = d.path().join("plugins.d/find.yaml");
        let bin = home.join("find");
        std::fs::write(&yaml, format!("id: find\nbinary: {}\n", bin.display())).unwrap();
        let net = d.path().join("plugins.d/network.yaml");
        let hosts = "env:\n- NETWORK_PLUGIN_ALLOWED_HOSTS=127.0.0.1,a.b\n";
        let net_def = format!("id: network\nbinary: {}\n{hosts}", bin.display());
        std::fs::write(&net, net_def).unwrap();
        let open = |hosts: &str| std::fs::read_to_string(&net).unwrap().contains(hosts);
        let main = d.path().join("config.yaml");
        let data = d.path().join("data");
        std::fs::write(&main, format!("data_dir: {}\n", data.display())).unwrap();
        let item = |id: &str| json!({"id": id, "name": id, "link": "https://x.y/"});
        let list: List = serde_json::from_value(
            json!({"plugin": "find", "items": [item("one"), item("own"), item("new")]}),
        )
        .unwrap();

        let w = wiring(&cfg(&main), "find").unwrap();
        assert_eq!(w.options.keys().collect::<Vec<_>>(), ["one", "own"]);
        let see = || view(&cfg(&main), "find", &w, &list);
        let set = |c: &str, v: &str| choose(&cfg(&main), "find", &w, c, v);
        let v = see();
        assert_eq!(v["current"], "");
        assert_eq!(v["items"][2]["known"], false);
        let covers = [
            "FIND_DEFAULT_KEY_ENV",
            "FIND_ONE_KEY",
            "FIND_PROVIDER",
            "FIND_SECRET",
            "FIND_URL",
        ];
        assert_eq!(v["covers"], json!(covers));
        // without a list the plain form shows everything
        let none = view(&cfg(&main), "find", &w, &List::default());
        assert_eq!(none["covers"], json!([]));

        assert!(set("one", "").is_err() && set("one", "a\nB=c").is_err());
        assert_eq!(set("new", "k").unwrap_err(), "plugin_too_old");
        assert!(set("own", "ftp://x").is_err());
        assert!(set("one", " secret-1 ").unwrap());
        let mode = std::fs::metadata(&yaml).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(open("127.0.0.1,a.b,api.one.com"));
        assert!(open("NETWORK_PLUGIN_PUBLIC_CALLERS=find\n"));
        let text = std::fs::read_to_string(&yaml).unwrap();
        assert!(text.contains("FIND_ALLOWED_KEY_ENVS=FIND_ONE_KEY"));
        assert_eq!(see()["current"], "one");
        assert!(!see().to_string().contains("secret-1"));
        assert!(set("own", "http://localhost:8080").unwrap());
        assert_eq!(see()["current"], "own");
        // back to the first one: its key is still there
        assert!(set("one", "").unwrap() && !set("one", "").unwrap());
        assert!(forget(&cfg(&main), "find", &w, "one").unwrap());
        assert_eq!(
            (&see()["current"], &see()["items"][0]["set"]),
            (&json!(""), &json!(false))
        );
        assert!(!std::fs::read_to_string(&yaml).unwrap().contains("secret-1"));
        assert!(!open("api.one.com") && open("127.0.0.1,a.b,localhost"));
        // the same from the plain form
        let plain = json!({"FIND_PROVIDER": "one", "FIND_ONE_KEY": "k"});
        super::set(&cfg(&main), "find", &plain).unwrap();
        assert!(open_host(&cfg(&main), "find", &w).unwrap() && open("api.one.com"));
    }
}
