//! Actions the `desktop` plugin offers the assistant for free blocks: list,
//! read, write and remove blocks on the home «Today» column, and see what
//! data a block may read. Writes go through `blocks::store`, so each one is in
//! the look history and the window offers «Undo».

use serde::Deserialize;
use serde_json::{json, Value};
use theme::look_change::Files;
use vynkor_sdk::proto::ActionSpec;

pub use crate::look_actions::Notice;

pub const BLOCK_LIST: &str = "block_list";
pub const BLOCK_GET: &str = "block_get";
pub const BLOCK_PUT: &str = "block_put";
pub const BLOCK_REMOVE: &str = "block_remove";
pub const BLOCK_SOURCES: &str = "block_sources";
pub const BLOCK_GUIDE: &str = "block_guide";
pub const BLOCK_PRESETS: &str = "block_presets";
pub const BLOCK_UPDATE: &str = "block_update";
pub const BLOCK_ADD: &str = "block_add";
pub const BLOCK_REFRESH: &str = "block_refresh";
pub const ACTIONS: [&str; 10] = [
    BLOCK_LIST,
    BLOCK_GET,
    BLOCK_PUT,
    BLOCK_REMOVE,
    BLOCK_GUIDE,
    BLOCK_PRESETS,
    BLOCK_ADD,
    BLOCK_UPDATE,
    BLOCK_REFRESH,
    BLOCK_SOURCES,
];

/// `ActionRisk::ACTION_RISK_LOW`: every change can be undone from the window
const RISK_LOW: i32 = 1;
/// a sample answer longer than this is cut and given as text
const SAMPLE_MAX: usize = 4 * 1024;

const PUT_HELP: &str = r#"Create or replace a widget (block): a small Slint component shown as a card in the «Today» column of the desktop app's home screen. Applies at once; the user can undo it. Read block_guide once before your first block (components, theme colors, card styles, pictures, time formats, examples), and call block_sources to see the data. A preset (block_presets, block_add) is often the better start.
slint: `export component Block inherits Rectangle {` exactly, no background on its root, only `import { ... } from "vynkor";`. Inputs are `in property` named like the spec's fields (text/time→string, number→float, bool→bool, image→image, list→[{...: string}]) or built-ins (now-time, now-date, weekday, minute, status, last-reply, last-chat-title, error, loading). Buttons: `callback press(string);` and root.press("<name>"). Slint has no else: `if a: Label { }` `if !a: Label { }` `for x in list: Tile { }`, always with a colon and one element. Colors from Card (ink, ink-soft, tile, line, accent) and Theme, sizes from Look; never hard-code them.
spec: {"title", "card": plain|tonal|accent|outline|none, "sources": {name: {action, params, every}}, "fields": {name: {from, path, type: text|number|bool|time|image|list, format?, item?}}, "images": {name: "file.png"}, "buttons": {name: {action}|{say, speak?}|{chat, say?}|{open}|{refresh: true}}}. {chat: "Tasks"} opens the chat of that name (it appears by itself); {open} takes a screen, a settings page or plugin/<name>.
files: the pictures `images` names, {"file.png": {"path": "/abs"} | {"base64": "..."}}.
On a mistake nothing changes and the error says line:column: what is wrong; fix it and call again."#;

pub fn specs() -> Vec<ActionSpec> {
    let id = json!({"type": "string", "description": "Block id: lowercase letters, digits and dashes, e.g. \"weather\""});
    let summary = json!({"type": "string", "description": "What changes, in a few words in the user's language, shown with an Undo button"});
    let en = blocks::lang::Lang::En;
    let ready: Vec<String> = blocks::Catalog::load(&Files::config())
        .0
        .iter()
        .map(|p| format!("{} ({})", p.name, p.about.pick(en)))
        .collect();
    let spec = |name: &str, description: &str, schema: Value| ActionSpec {
        name: name.into(),
        description: description.into(),
        params_schema: schema.to_string(),
        risk: RISK_LOW,
        requires_confirmation: false,
    };
    vec![
        spec(
            BLOCK_LIST,
            "List the widgets (blocks) on the desktop app's home screen: id, title, place in «Today», whether it works and what is wrong, and the ready-made one it was copied from",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            BLOCK_GET,
            "Read a widget's Slint code and spec, to change it",
            json!({"type": "object", "properties": {"id": id}, "required": ["id"]}),
        ),
        spec(
            BLOCK_PUT,
            PUT_HELP,
            json!({"type": "object", "properties": {
                "id": id,
                "slint": {"type": "string", "description": "The block's Slint code"},
                "spec": {"type": "object", "description": "What the block reads and what its buttons do"},
                "summary": summary,
                "position": {"type": "integer", "minimum": 0, "description": "Place in «Today», 0 = top (new blocks only)"},
                "files": {"type": "object", "description": "Pictures the spec's images name: {\"cat.png\": {\"path\": \"/abs/cat.png\"}} or {\"cat.png\": {\"base64\": \"...\"}}"}
            }, "required": ["id", "slint", "spec", "summary"]}),
        ),
        spec(
            BLOCK_REMOVE,
            "Remove a widget from the desktop app's home screen; the user can undo it",
            json!({"type": "object", "properties": {"id": id, "summary": summary}, "required": ["id", "summary"]}),
        ),
        spec(
            BLOCK_GUIDE,
            "How to write widgets (blocks) for the desktop app's home screen: the Slint library, theme and card colors, card styles, pictures, time formats, buttons and examples. Read it before writing a block",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            BLOCK_PRESETS,
            "The ready-made blocks of block_add and whether the plugin each one needs is installed",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            BLOCK_ADD,
            &format!(
                "Put a ready-made widget (block) on the desktop app's home screen. Try this first: one call for each thing the user wants to see (tasks and weather: two calls), nothing to read before it. The user can undo it; change it later with block_get and block_put. Presets: {}",
                ready.join("; ")
            ),
            json!({"type": "object", "properties": {
                "preset": {"type": "string", "description": "The preset's name"},
                "id": {"type": "string", "description": "Block id; the preset's name when absent"},
                "position": {"type": "integer", "minimum": 0, "description": "Place in «Today», 0 = top"},
                "image": {"type": "string", "description": "Absolute path of the user's picture, for presets that need one (photo)"},
                "summary": summary
            }, "required": ["preset"]}),
        ),
        spec(
            BLOCK_UPDATE,
            "Put the original, in its newest version, back in place of a widget on home that was copied from a ready-made one: when block_list shows original.new_version, or when the user wants the official one back after changes (original.changed). A widget the user changed loses the changes: to keep them, move them into the new version block_get gives, save that with block_put, then call this with keep: true. The user can undo it",
            json!({"type": "object", "properties": {
                "id": id,
                "keep": {"type": "boolean", "description": "Leave the widget as it is and stop offering this version"}
            }, "required": ["id"]}),
        ),
        spec(
            BLOCK_REFRESH,
            "Fetch a widget's data now instead of waiting for its schedule (all blocks when id is absent)",
            json!({"type": "object", "properties": {"id": id}}),
        ),
        spec(
            BLOCK_SOURCES,
            "What data a widget may read (plugin actions, how often, a sample answer to write paths against) and what its buttons may do",
            json!({"type": "object", "properties": {}}),
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdParams {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutParams {
    id: String,
    slint: String,
    spec: Value,
    summary: String,
    #[serde(default)]
    position: Option<usize>,
    #[serde(default)]
    files: std::collections::BTreeMap<String, FileParam>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileParam {
    #[serde(default)]
    path: Option<std::path::PathBuf>,
    #[serde(default)]
    base64: Option<String>,
}

impl FileParam {
    fn data(self, name: &str) -> Result<blocks::ImageData, String> {
        use base64::Engine;
        match (self.path, self.base64) {
            (Some(p), None) if p.is_absolute() => Ok(blocks::ImageData::Path(p)),
            (Some(p), None) => Err(format!(
                "files {name:?}: path {} must be absolute",
                p.display()
            )),
            (None, Some(b)) => base64::engine::general_purpose::STANDARD
                .decode(b.trim())
                .map(blocks::ImageData::Bytes)
                .map_err(|e| format!("files {name:?}: not base64: {e}")),
            _ => Err(format!(
                "files {name:?}: give exactly one of path or base64"
            )),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddParams {
    preset: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    position: Option<usize>,
    #[serde(default)]
    image: Option<std::path::PathBuf>,
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshParams {
    #[serde(default)]
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateParams {
    id: String,
    #[serde(default)]
    keep: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveParams {
    id: String,
    summary: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoParams {}

fn parse<T: for<'de> Deserialize<'de>>(params: &Value) -> Result<T, String> {
    serde_json::from_value(params.clone()).map_err(|e| format!("params: {e}"))
}

fn look(files: &Files) -> theme::Look {
    let file = match theme::read_look(&files.look) {
        theme::LookState::Valid(f) => Some(f),
        _ => None,
    };
    theme::Look::resolve(file.as_ref())
}

/// blocks live in the «Today» column; `None` when it is on screen, else what
/// the assistant has to change so the user sees them
fn hidden_note(files: &Files) -> Option<&'static str> {
    let l = look(files);
    if l.home_layout == theme::HomeLayout::Center {
        Some("home.layout is center, so the Today column with the blocks is not shown; set home.layout to split with look_change if the user wants to see them")
    } else if l.home_layout == theme::HomeLayout::Free {
        let full = !theme::grid::arranged(&l).no_room.is_empty();
        full.then_some("there is no free room on the home screen for one of the widgets; see home_get and make room with home_arrange")
    } else if l.today == theme::TodaySide::Hidden {
        Some("home.today is hidden, so the Today column with the blocks is not shown; set home.today to right or left with look_change if the user wants to see them")
    } else {
        None
    }
}

fn place(files: &Files, id: &str) -> Option<usize> {
    let card = theme::Card::Block(id.to_string());
    look(files).cards.iter().position(|c| *c == card)
}

fn list(files: &Files) -> Value {
    let rows: Vec<Value> = blocks::store::list(files)
        .into_iter()
        .map(|b| match b {
            Ok(b) => {
                let problem = blocks::compile(&b.slint, &b.spec).err();
                json!({"id": b.id, "title": b.spec.title, "place": place(files, &b.id),
                    "works": problem.is_none(), "problem": problem, "original": origin(files, &b.id)})
            }
            Err((id, why)) => json!({"id": id, "title": null, "place": place(files, &id),
                "works": false, "problem": why}),
        })
        .collect();
    let mut v = json!({ "blocks": rows, "max": blocks::MAX_BLOCKS, "visible": hidden_note(files).is_none() });
    if let Some(n) = hidden_note(files) {
        v["note"] = n.into();
    }
    v
}

fn sample_of(v: Option<Value>) -> Value {
    match v {
        None => Value::Null,
        Some(v) => {
            let text = v.to_string();
            if text.len() <= SAMPLE_MAX {
                v
            } else {
                let mut cut = SAMPLE_MAX;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                Value::String(format!("{}…", &text[..cut]))
            }
        }
    }
}

fn sources(sample: &dyn Fn(&str) -> Option<Value>) -> Value {
    let rows: Vec<Value> = blocks::SOURCES
        .iter()
        .map(|a| {
            let min = if a.starts_with("weather_") {
                "10m"
            } else {
                "1m"
            };
            json!({"action": a, "min_every": min, "sample": sample_of(sample(a))})
        })
        .collect();
    json!({
        "sources": rows,
        "buttons": {
            "action": blocks::BUTTON_ACTIONS,
            "say": "any phrase, sent to the assistant as if the user said it",
            "chat": "the name of a chat to open, made on the first message; with \"say\" the phrase goes into it",
            "open": blocks::screens()
        },
        "builtins": blocks::BUILTINS,
    })
}

/// the last answer seen from each source action, for `block_sources`
pub type Samples = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Value>>>;

fn presets(files: &Files) -> Value {
    let rows: Vec<Value> = blocks::Catalog::load(files)
        .0
        .iter()
        .map(|p| {
            json!({"name": p.name, "title": p.title(), "about": p.about(),
                "plugins": p.plugins(), "needs_image": p.needs_image})
        })
        .collect();
    json!({ "presets": rows })
}

/// what is known of the original of widget `id`, for the assistant
fn origin(files: &Files, id: &str) -> Value {
    let catalog = blocks::Catalog::load(files);
    match blocks::origin::status(files, &catalog, id) {
        None => Value::Null,
        Some(s) => json!({"preset": s.origin.name, "changed": s.changed,
            "new_version": s.newer.is_some()}),
    }
}

/// adds to a reply of `block_add` or `block_presets` what only the app knows: which
/// plugins are here. A block without its plugin is an empty card
pub fn note_plugins(
    files: &Files,
    action: &str,
    params: &[u8],
    reply: &mut Value,
    here: &dyn Fn(&str) -> bool,
) {
    match action {
        BLOCK_PRESETS => {
            for row in reply["presets"].as_array_mut().into_iter().flatten() {
                let all = row["plugins"].as_array().cloned().unwrap_or_default();
                row["installed"] =
                    (all.is_empty() || all.iter().any(|p| p.as_str().is_some_and(here))).into();
            }
        }
        BLOCK_ADD | BLOCK_PUT if reply["error"].is_null() => {
            let params: Value = serde_json::from_slice(params).unwrap_or_default();
            let needs: Vec<&str> = match params["preset"].as_str() {
                Some(name) => blocks::Catalog::load(files)
                    .get(name)
                    .map(|p| p.plugins())
                    .unwrap_or_default(),
                None => params["spec"]["sources"]
                    .as_object()
                    .into_iter()
                    .flat_map(|s| s.values())
                    .filter_map(|s| blocks::source_plugin(s["action"].as_str()?))
                    .collect(),
            };
            if let Some(p) = needs.first().filter(|_| !needs.iter().any(|p| here(p))) {
                reply["missing_plugin"] = (*p).into();
                reply["note"] = format!("the widget is on home but stays empty: the `{p}` plugin is not installed. Tell the user so; the widget itself has a button that opens it in the Store").into();
            } else if params["id"]
                .as_str()
                .and_then(|id| blocks::store::get(files, id).ok())
                .is_some_and(|b| blocks::access::waits(files, &blocks::Catalog::load(files), &b))
            {
                reply["needs_permission"] = true.into();
                reply["note"] = "the widget is on home but shows no data yet: it asks for data from the internet, and only the user can allow that, with the button on the widget. Tell the user so".into();
            }
        }
        _ => {}
    }
}

/// put a copy of the ready-made widget `name` on home as `id`; `image` is the user's
/// picture for one that shows it
pub fn add(
    files: &Files,
    name: &str,
    id: &str,
    position: Option<usize>,
    image: Option<&std::path::Path>,
    by: &str,
    summary: Option<&str>,
) -> Result<theme::look_change::Entry, String> {
    let catalog = blocks::Catalog::load(files);
    let p = catalog.get(name).ok_or_else(|| {
        let names: Vec<&str> = catalog.0.iter().map(|p| p.name.as_str()).collect();
        format!("no preset {name:?}; there are {}", names.join(", "))
    })?;
    if files.blocks.join(id).is_dir() {
        return Err(format!(
            "a block {id:?} is already there; block_update puts its original back, block_put changes it, another \"id\" adds one more"
        ));
    }
    let summary = summary.map(str::to_string).unwrap_or_else(|| {
        blocks::lang::current()
            .pick("Added the widget “{}”", "Добавлен виджет «{}»")
            .replace("{}", &p.title())
    });
    blocks::origin::install(files, p, id, position, image, by, &summary)
}

/// the undo line for taking widget `id` off home
pub fn removed_text(files: &Files, id: &str) -> String {
    let title = blocks::store::get(files, id).map_or_else(|_| id.to_string(), |b| b.spec.title);
    blocks::lang::current()
        .pick("Removed the widget “{}”", "Убран виджет «{}»")
        .replace("{}", &title)
}

/// `name`, or `name-2`, `name-3`, ... when a block has it already
pub fn free_id(files: &Files, name: &str) -> String {
    (1..)
        .map(|n| {
            if n == 1 {
                name.to_string()
            } else {
                format!("{name}-{n}")
            }
        })
        .find(|id| !files.blocks.join(id).exists())
        .expect("some id is free")
}

/// `vynkor-desktop block presets`
pub fn presets_text(files: &Files) -> String {
    let mut out = String::new();
    for p in blocks::Catalog::load(files).0 {
        let needs = match (p.plugins(), p.needs_image) {
            (_, true) => " (needs --image)".to_string(),
            (pl, false) if !pl.is_empty() => format!(" (plugins: {})", pl.join(", ")),
            _ => String::new(),
        };
        out.push_str(&format!("{:<12} {}{needs}\n", p.name, p.about()));
    }
    out
}

/// `vynkor-desktop block list`
pub fn list_text(files: &Files) -> String {
    let v = list(files);
    let rows = v["blocks"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        return "no widgets\n".into();
    }
    let mut out = String::new();
    for r in rows {
        let place = match r["place"].as_u64() {
            Some(p) => format!("on home, place {}", p + 1),
            None => "not on home".into(),
        };
        let state = match r["problem"].as_str() {
            Some(p) => format!("broken: {}", p.lines().next().unwrap_or(p)),
            None => "works".into(),
        };
        let title = r["title"].as_str().unwrap_or("?");
        out.push_str(&format!(
            "{}  {title}  {place}  {state}\n",
            r["id"].as_str().unwrap_or("?")
        ));
    }
    out
}

/// `vynkor-desktop block show <id>`
pub fn show_text(files: &Files, id: &str) -> Result<String, String> {
    let (v, _) = handle(
        files,
        BLOCK_GET,
        json!({ "id": id }).to_string().as_bytes(),
        &|_| None,
    )?;
    Ok(format!(
        "# {}/block.json\n{}\n\n# {}/block.slint\n{}\n",
        id,
        serde_json::to_string_pretty(&v["spec"]).unwrap_or_default(),
        id,
        v["slint"].as_str().unwrap_or_default()
    ))
}

/// run one action; the reply is JSON for the assistant, the notice is for the
/// window. `sample` gives the last answer seen from a source action, if any.
pub fn handle(
    files: &Files,
    action: &str,
    params: &[u8],
    sample: &dyn Fn(&str) -> Option<Value>,
) -> Result<(Value, Option<Notice>), String> {
    let params: Value = if params.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(params).map_err(|e| format!("params are not JSON: {e}"))?
    };
    match action {
        BLOCK_LIST => {
            parse::<NoParams>(&params)?;
            Ok((list(files), None))
        }
        BLOCK_SOURCES => {
            parse::<NoParams>(&params)?;
            Ok((sources(sample), None))
        }
        BLOCK_GET => {
            let p: IdParams = parse(&params)?;
            let b = blocks::store::get(files, &p.id)?;
            let spec_text = std::fs::read_to_string(
                files
                    .blocks
                    .join(&p.id)
                    .join(theme::look_change::BLOCK_SPEC),
            )
            .map_err(|e| e.to_string())?;
            let spec: Value = serde_json::from_str(&spec_text).map_err(|e| e.to_string())?;
            let mut reply = json!({"id": b.id, "slint": b.slint, "spec": spec,
                "original": origin(files, &p.id)});
            if reply["original"]["new_version"] == true {
                // for moving the user's changes into it
                let name = reply["original"]["preset"].as_str().unwrap_or_default();
                if let Some(new) = blocks::Catalog::load(files).get(name) {
                    reply["new_version"] = json!({"slint": new.slint,
                        "spec": serde_json::from_str::<Value>(&new.spec).unwrap_or_default()});
                }
            }
            Ok((reply, None))
        }
        BLOCK_PUT => {
            let p: PutParams = parse(&params)?;
            let spec = match p.spec {
                Value::String(s) => s,
                other => serde_json::to_string_pretty(&other).map_err(|e| e.to_string())?,
            };
            let mut uploads = blocks::Uploads::new();
            for (name, f) in p.files {
                let data = f.data(&name)?;
                uploads.insert(name, data);
            }
            let entry = blocks::store::put_with(
                files,
                &p.id,
                &p.slint,
                &spec,
                &uploads,
                p.position,
                "assistant",
                &p.summary,
            )?;
            let mut reply = json!({"changed": entry.summary, "id": p.id, "place": place(files, &p.id),
                "visible": hidden_note(files).is_none(), "undo": crate::look_actions::LOOK_UNDO});
            if let Some(n) = hidden_note(files) {
                reply["note"] = n.into();
            }
            Ok((reply, Some(Notice::Changed(entry))))
        }
        BLOCK_GUIDE => {
            parse::<NoParams>(&params)?;
            Ok((json!({ "guide": blocks::GUIDE }), None))
        }
        BLOCK_PRESETS => {
            parse::<NoParams>(&params)?;
            Ok((presets(files), None))
        }
        BLOCK_ADD => {
            let p: AddParams = parse(&params)?;
            let summary = p.summary.clone();
            let id = p.id.clone().unwrap_or_else(|| p.preset.clone());
            let entry = add(
                files,
                &p.preset,
                &id,
                p.position,
                p.image.as_deref(),
                "assistant",
                summary.as_deref(),
            )?;
            let mut reply = json!({"changed": entry.summary, "id": id, "place": place(files, &id),
                "visible": hidden_note(files).is_none(), "undo": crate::look_actions::LOOK_UNDO});
            if let Some(n) = hidden_note(files) {
                reply["note"] = n.into();
            }
            Ok((reply, Some(Notice::Changed(entry))))
        }
        BLOCK_UPDATE => {
            let p: UpdateParams = parse(&params)?;
            let catalog = blocks::Catalog::load(files);
            if p.keep {
                blocks::origin::keep(files, &catalog, &p.id)?;
                return Ok((json!({"id": p.id, "kept": true}), None));
            }
            let e = blocks::origin::update(files, &catalog, &p.id, "assistant")?;
            Ok((
                json!({"changed": e.summary, "id": p.id, "undo": crate::look_actions::LOOK_UNDO}),
                Some(Notice::Changed(e)),
            ))
        }
        BLOCK_REFRESH => {
            let p: RefreshParams = parse(&params)?;
            if let Some(id) = &p.id {
                blocks::store::get(files, id)?;
            }
            Ok((json!({ "id": p.id }), None))
        }
        BLOCK_REMOVE => {
            let p: RemoveParams = parse(&params)?;
            let entry = blocks::store::remove(files, &p.id, "assistant", &p.summary)?;
            Ok((
                json!({"changed": entry.summary, "undo": crate::look_actions::LOOK_UNDO}),
                Some(Notice::Changed(entry)),
            ))
        }
        other => Err(format!("unknown action: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use theme::look_change::Files;

    const CODE: &str = r#"import { Big, Label } from "vynkor";
export component Block inherits Rectangle {
    in property <float> temp;
    callback press(string);
    Big { text: round(temp) + "°"; }
}"#;

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("vynkor");
        (
            d,
            Files::new(base.join("look.json"), base.join("theme.json")),
        )
    }

    fn spec() -> Value {
        json!({"title": "Weather",
            "sources": {"w": {"action": "weather_now", "every": "15m"}},
            "fields": {"temp": {"from": "w", "path": "/current/temperature_2m", "type": "number"}},
            "buttons": {"chats": {"open": "chats"}}})
    }

    fn none(_: &str) -> Option<Value> {
        None
    }

    fn call(f: &Files, action: &str, params: Value) -> Result<(Value, Option<Notice>), String> {
        handle(f, action, params.to_string().as_bytes(), &none)
    }

    fn put(f: &Files, id: &str, code: &str) -> Result<(Value, Option<Notice>), String> {
        call(
            f,
            BLOCK_PUT,
            json!({"id": id, "slint": code, "spec": spec(), "summary": "Weather block"}),
        )
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000IHDR-tiny";

    #[test]
    fn guide_explains_cards_pictures_and_times() {
        let (_d, f) = tmp();
        let (v, n) = call(&f, BLOCK_GUIDE, json!({})).unwrap();
        assert!(n.is_none());
        let g = v["guide"].as_str().unwrap();
        for word in [
            "Card.ink",
            "\"card\"",
            "Picture",
            "\"relative\"",
            "block_add",
            "files",
        ] {
            assert!(g.contains(word), "guide lacks {word}");
        }
    }

    #[test]
    fn a_block_without_its_plugin_says_so() {
        let (_d, f) = tmp();
        let here = |p: &str| p == "tasks";
        let note = |action: &str, params: Value| {
            let mut r = json!({"id": "x"});
            note_plugins(&f, action, params.to_string().as_bytes(), &mut r, &here);
            r["missing_plugin"].clone()
        };
        assert_eq!(note(BLOCK_ADD, json!({"preset": "weather"})), "weather");
        assert_eq!(note(BLOCK_ADD, json!({"preset": "tasks"})), Value::Null);
        assert_eq!(note(BLOCK_ADD, json!({"preset": "clock"})), Value::Null);
        let own = |a: &str| json!({"spec": {"sources": {"s": {"action": a}}}});
        assert_eq!(note(BLOCK_PUT, own("weather_now")), "weather");
        assert_eq!(note(BLOCK_PUT, own("task_list")), Value::Null);
        assert_eq!(note(BLOCK_ADD, json!({"preset": "briefing"})), Value::Null);
        for s in blocks::SOURCES {
            assert!(blocks::source_plugin(s).is_some(), "{s}");
        }
    }

    #[test]
    fn a_block_that_waits_for_permission_says_so() {
        let (_d, f) = tmp();
        let put_it = |id: &str| {
            let (mut r, _) = put(&f, id, CODE).unwrap();
            let params = json!({"id": id, "spec": spec()}).to_string();
            note_plugins(&f, BLOCK_PUT, params.as_bytes(), &mut r, &|_| true);
            r["needs_permission"].clone()
        };
        assert_eq!(put_it("mine"), true);
        blocks::access::allow(&f, "mine").unwrap();
        assert_eq!(put_it("mine"), Value::Null);
    }

    #[test]
    fn presets_are_listed() {
        let (_d, f) = tmp();
        let (v, _) = call(&f, BLOCK_PRESETS, json!({})).unwrap();
        let rows = v["presets"].as_array().unwrap();
        assert_eq!(rows.len(), blocks::builtin().len());
        let photo = rows.iter().find(|r| r["name"] == "photo").unwrap();
        assert_eq!(photo["needs_image"], true);
        assert!(rows
            .iter()
            .any(|r| r["name"] == "weather" && r["plugins"][0] == "weather"));
    }

    #[test]
    fn add_puts_a_preset_on_home() {
        let (_d, f) = tmp();
        let (v, n) = call(&f, BLOCK_ADD, json!({"preset": "clock"})).unwrap();
        assert_eq!(v["id"], "clock");
        assert_eq!(v["place"], 0);
        assert!(matches!(n, Some(Notice::Changed(_))));
        assert_eq!(blocks::store::get(&f, "clock").unwrap().spec.title, "Clock");
        let e = call(&f, BLOCK_ADD, json!({"preset": "clock"})).unwrap_err();
        assert!(e.contains("already") && e.contains("\"id\""), "{e}");
        call(
            &f,
            BLOCK_ADD,
            json!({"preset": "clock", "id": "clock-2", "position": 1}),
        )
        .unwrap();
        let e = call(&f, BLOCK_ADD, json!({"preset": "lava"})).unwrap_err();
        assert!(e.contains("lava") && e.contains("weather"), "{e}");
    }

    #[test]
    fn free_id_counts_up() {
        let (_d, f) = tmp();
        assert_eq!(free_id(&f, "clock"), "clock");
        call(&f, BLOCK_ADD, json!({"preset": "clock"})).unwrap();
        assert_eq!(free_id(&f, "clock"), "clock-2");
        call(&f, BLOCK_ADD, json!({"preset": "clock", "id": "clock-2"})).unwrap();
        assert_eq!(free_id(&f, "clock"), "clock-3");
    }

    #[test]
    fn add_photo_needs_a_picture() {
        let (d, f) = tmp();
        let e = call(&f, BLOCK_ADD, json!({"preset": "photo"})).unwrap_err();
        assert!(e.contains("image"), "{e}");
        let pic = d.path().join("Me.PNG");
        std::fs::write(&pic, PNG).unwrap();
        call(&f, BLOCK_ADD, json!({"preset": "photo", "image": pic})).unwrap();
        let b = blocks::store::get(&f, "photo").unwrap();
        assert!(blocks::store::image_path(&f, &b.spec.images["photo"]).is_file());
    }

    #[test]
    fn put_takes_pictures_as_base64() {
        use base64::Engine;
        let (_d, f) = tmp();
        let code = r#"import { Picture } from "vynkor";
export component Block inherits Rectangle {
    in property <image> cat;
    Picture { source: cat; }
}"#;
        let b64 = base64::engine::general_purpose::STANDARD.encode(PNG);
        call(
            &f,
            BLOCK_PUT,
            json!({"id": "c", "slint": code, "summary": "Cat",
            "spec": {"title": "Cat", "images": {"cat": "cat.png"}},
            "files": {"cat.png": {"base64": b64}}}),
        )
        .unwrap();
        let e = call(
            &f,
            BLOCK_PUT,
            json!({"id": "c", "slint": code, "summary": "Cat",
            "spec": {"title": "Cat", "images": {"cat": "cat.png"}},
            "files": {"cat.png": {"base64": "%%%"}}}),
        )
        .unwrap_err();
        assert!(e.contains("base64"), "{e}");
        let e = call(
            &f,
            BLOCK_PUT,
            json!({"id": "c", "slint": code, "summary": "Cat",
            "spec": {"title": "Cat", "images": {"cat": "cat.png"}},
            "files": {"cat.png": {}}}),
        )
        .unwrap_err();
        assert!(e.contains("path") && e.contains("base64"), "{e}");
    }

    #[test]
    fn refresh_names_a_real_block_or_all() {
        let (_d, f) = tmp();
        let (v, n) = call(&f, BLOCK_REFRESH, json!({})).unwrap();
        assert!(n.is_none());
        assert_eq!(v["id"], Value::Null);
        assert!(call(&f, BLOCK_REFRESH, json!({"id": "nope"})).is_err());
        put(&f, "w", CODE).unwrap();
        assert_eq!(
            call(&f, BLOCK_REFRESH, json!({"id": "w"})).unwrap().0["id"],
            "w"
        );
    }

    #[test]
    fn put_returns_compiler_errors_as_error() {
        let (_d, f) = tmp();
        let e = put(&f, "w", "export component Block inherits Rectangle {").unwrap_err();
        assert!(
            e.split(':')
                .nth(1)
                .is_some_and(|c| c.trim().parse::<usize>().is_ok()),
            "{e}"
        );
        assert!(!f.blocks.exists());
    }

    #[test]
    fn put_ok_gives_changed_notice() {
        let (_d, f) = tmp();
        let (reply, notice) = put(&f, "w", CODE).unwrap();
        assert_eq!(reply["changed"], "Weather block");
        assert_eq!(reply["undo"], "look_undo");
        assert!(matches!(notice, Some(Notice::Changed(e)) if e.summary == "Weather block"));
        assert!(f.blocks.join("w/block.json").exists());
    }

    #[test]
    fn spec_may_be_a_string() {
        let (_d, f) = tmp();
        let p = json!({"id": "w", "slint": CODE, "spec": spec().to_string(), "summary": "s"});
        call(&f, BLOCK_PUT, p).unwrap();
    }

    #[test]
    fn list_marks_broken() {
        let (_d, f) = tmp();
        put(&f, "w", CODE).unwrap();
        std::fs::create_dir_all(f.blocks.join("x")).unwrap();
        std::fs::write(
            f.blocks.join("x/block.slint"),
            "export component Block inherits Rectangle { in property <string> temp; }",
        )
        .unwrap();
        std::fs::write(f.blocks.join("x/block.json"), spec().to_string()).unwrap();
        let (reply, notice) = call(&f, BLOCK_LIST, json!({})).unwrap();
        assert!(notice.is_none());
        let rows = reply["blocks"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0]["id"].as_str(), rows[0]["works"].as_bool()),
            (Some("w"), Some(true))
        );
        assert_eq!(rows[0]["place"], 0);
        assert_eq!(rows[0]["title"], "Weather");
        assert_eq!(rows[1]["works"], false);
        assert!(rows[1]["problem"].as_str().unwrap().contains("temp"));
        assert_eq!(rows[1]["place"], Value::Null, "not on home");
    }

    #[test]
    fn get_returns_code_and_spec() {
        let (_d, f) = tmp();
        put(&f, "w", CODE).unwrap();
        let (reply, _) = call(&f, BLOCK_GET, json!({"id": "w"})).unwrap();
        assert_eq!(reply["slint"], CODE);
        assert_eq!(reply["spec"], spec());
        assert!(call(&f, BLOCK_GET, json!({"id": "nope"})).is_err());
    }

    #[test]
    fn remove_gives_notice_and_undo_brings_back() {
        let (_d, f) = tmp();
        put(&f, "w", CODE).unwrap();
        let (_, n) = call(
            &f,
            BLOCK_REMOVE,
            json!({"id": "w", "summary": "Removed weather"}),
        )
        .unwrap();
        assert!(matches!(n, Some(Notice::Changed(_))));
        assert!(!f.blocks.join("w").exists());
        theme::look_change::undo_last(&f).unwrap();
        assert!(f.blocks.join("w").exists());
    }

    #[test]
    fn sources_lists_all_allowed_with_samples() {
        let (_d, f) = tmp();
        let sample =
            |a: &str| (a == "weather_now").then(|| json!({"current": {"temperature_2m": 4}}));
        let (reply, _) = handle(&f, BLOCK_SOURCES, b"{}", &sample).unwrap();
        let sources = reply["sources"].as_array().unwrap();
        assert_eq!(sources.len(), blocks::SOURCES.len());
        let w = sources
            .iter()
            .find(|s| s["action"] == "weather_now")
            .unwrap();
        assert_eq!(w["min_every"], "10m");
        assert_eq!(w["sample"]["current"]["temperature_2m"], 4);
        let e = sources
            .iter()
            .find(|s| s["action"] == "event_list")
            .unwrap();
        assert_eq!(e["sample"], Value::Null);
        assert_eq!(
            reply["buttons"]["action"].as_array().unwrap().len(),
            blocks::BUTTON_ACTIONS.len()
        );
    }

    #[test]
    fn sample_is_cut() {
        let (_d, f) = tmp();
        let big = |_: &str| Some(json!({"x": "a".repeat(10_000)}));
        let (reply, _) = handle(&f, BLOCK_SOURCES, b"{}", &big).unwrap();
        let s = &reply["sources"][0]["sample"];
        assert!(s.is_string(), "a cut sample is text");
        assert!(s.as_str().unwrap().len() <= 4 * 1024 + 3);
    }

    #[test]
    fn unknown_param_rejected() {
        let (_d, f) = tmp();
        let e = call(
            &f,
            BLOCK_PUT,
            json!({"id": "w", "slint": CODE, "spec": spec(), "summary": "s", "colour": 1}),
        )
        .unwrap_err();
        assert!(e.contains("colour"), "{e}");
        assert!(call(
            &f,
            BLOCK_PUT,
            json!({"id": "w", "spec": spec(), "summary": "s"})
        )
        .is_err());
    }

    #[test]
    fn list_text_shows_works_and_problem() {
        let (_d, f) = tmp();
        assert_eq!(list_text(&f), "no widgets\n");
        put(&f, "w", CODE).unwrap();
        let t = list_text(&f);
        assert!(t.starts_with("w  Weather  on home, place 1  works"), "{t}");
    }

    #[test]
    fn put_says_when_today_is_not_shown() {
        let (_d, f) = tmp();
        let (reply, _) = put(&f, "w", CODE).unwrap();
        assert_eq!(reply["visible"], true);
        assert!(reply.get("note").is_none());
        theme::look_edit::set(&f.look, "home.layout", "center").unwrap();
        let (reply, _) = put(&f, "w", CODE).unwrap();
        assert_eq!(reply["visible"], false);
        assert!(
            reply["note"].as_str().unwrap().contains("home.layout"),
            "{reply}"
        );
        theme::look_edit::set(&f.look, "home.layout", "split").unwrap();
        theme::look_edit::set(&f.look, "home.today", "hidden").unwrap();
        let (reply, _) = put(&f, "w", CODE).unwrap();
        assert!(
            reply["note"].as_str().unwrap().contains("home.today"),
            "{reply}"
        );
    }

    #[test]
    fn specs_name_every_action_and_stay_short() {
        let s = specs();
        let names: Vec<_> = s.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ACTIONS);
        let put = s.iter().find(|a| a.name == BLOCK_PUT).unwrap();
        assert!(put.description.contains("export component Block"));
        assert!(
            put.description.len() < 3 * 1024,
            "{}",
            put.description.len()
        );
    }
}
