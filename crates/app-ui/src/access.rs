//! What the assistant may do, as the Settings page shows it: the app's answer
//! (`Response::Access`) in words. No Slint in here.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::i18n::{tr, trf};

/// in the order of the switch on screen
pub const MODES: [&str; 3] = ["allow", "ask", "off"];

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub label: String,
    /// an index of [`MODES`]
    pub mode: i32,
    /// never without a question
    pub critical: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub open: bool,
    /// what every action of it is set to, or -1
    pub mode: i32,
    pub rows: Vec<Row>,
}

#[derive(Debug, Default)]
pub struct AccessModel {
    data: Option<Value>,
    open: BTreeSet<String>,
}

impl AccessModel {
    pub fn apply(&mut self, data: Value) {
        self.data = Some(data);
    }

    pub fn loaded(&self) -> bool {
        self.data.is_some()
    }

    /// the assistant runs on this computer
    pub fn here(&self) -> bool {
        self.data.as_ref().is_none_or(|d| d["here"] != false)
    }

    pub fn toggle(&mut self, id: &str) {
        if !self.open.remove(id) {
            self.open.insert(id.to_string());
        }
    }

    pub fn groups(&self) -> Vec<Group> {
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let groups = self.data.as_ref().map(|d| list(&d["groups"]));
        groups
            .unwrap_or_default()
            .iter()
            .map(|g| {
                let rows: Vec<Row> = list(&g["actions"])
                    .iter()
                    .map(|a| {
                        let name = text(&a["name"]);
                        Row {
                            label: label(&name, a["description"].as_str().unwrap_or_default()),
                            mode: mode_index(a["mode"].as_str().unwrap_or_default()),
                            critical: a["critical"] == true,
                            name,
                        }
                    })
                    .collect();
                let id = text(&g["id"]);
                let first = rows.first().map_or(-1, |r| r.mode);
                let same = rows.iter().all(|r| r.mode == first);
                let name = match id.as_str() {
                    "desktop" => tr("This app: the look and the widgets"),
                    _ => crate::store::plugin_copy(&id, &text(&g["name"]), "").0,
                };
                Group {
                    open: self.open.contains(&id),
                    name,
                    summary: summary(&rows),
                    mode: if same { first } else { -1 },
                    id,
                    rows,
                }
            })
            .collect()
    }

    /// what to send to set one action, or a whole group
    pub fn modes(&self, group: Option<&str>, name: &str, mode: i32) -> Option<Value> {
        let mode = *MODES.get(usize::try_from(mode).ok()?)?;
        let Some(id) = group else {
            return Some(json!({ name: mode }));
        };
        let g = self.groups().into_iter().find(|g| g.id == id)?;
        Some(Value::Object(
            g.rows
                .into_iter()
                .map(|r| (r.name, Value::from(mode)))
                .collect(),
        ))
    }
}

fn mode_index(mode: &str) -> i32 {
    MODES.iter().position(|m| *m == mode).unwrap_or(2) as i32
}

fn summary(rows: &[Row]) -> String {
    let count = |mode| rows.iter().filter(|r| r.mode == mode).count();
    let mut parts = Vec::new();
    for (mode, words) in [(0, "allowed: {}"), (1, "asks first: {}"), (2, "off: {}")] {
        let n = count(mode);
        if n > 0 {
            parts.push(trf(words, &[&n]));
        }
    }
    parts.join(", ")
}

/// an action in the words of the person, if it is a common one
pub fn known_label(name: &str) -> Option<String> {
    Some(tr(match name {
        "note_create" => "Create a note",
        "note_update" => "Edit a note",
        "note_delete" => "Delete a note",
        "note_list" | "note_search" => "Find notes",
        "note_get" => "Read a note",
        "note_tags" => "List the tags of notes",
        "task_create" => "Create a task",
        "task_update" => "Edit a task",
        "task_done" => "Complete a task",
        "task_delete" => "Delete a task",
        "task_list" => "Find tasks",
        "task_get" => "Read a task",
        "schedule_set" => "Set a reminder or a schedule",
        "schedule_delete" => "Delete a schedule",
        "schedule_list" => "List the schedules",
        "schedule_get" => "Read a schedule",
        "rule_set" => "Create an automation",
        "rule_delete" => "Delete an automation",
        "rule_enable" => "Turn an automation on or off",
        "rule_list" => "List the automations",
        "plugin_settings_get" => "See the settings of a plugin",
        "plugin_settings_set" => "Change the settings of a plugin",
        "automation_event_allow" => "Let automations react to an event",
        "look_get" => "See how the app looks",
        "look_change" => "Change the theme and the look",
        "home_get" => "See what stands where on Home",
        "home_arrange" => "Move things on Home",
        "look_undo" => "Undo a change of the look",
        "block_list" => "List the widgets on Home",
        "block_get" => "Read a widget",
        "block_put" => "Make a widget of its own",
        "block_add" => "Put a ready-made widget on Home",
        "block_remove" => "Remove a widget",
        "block_refresh" => "Refresh the widgets",
        "block_update" => "Update a widget to its new version",
        "block_presets" => "See the ready-made widgets",
        "block_sources" => "See what widgets can show",
        "block_guide" => "Read how widgets are made",
        "sys_info" => "See how the computer is doing",
        "sys_battery" => "See the battery",
        "sys_procs" => "See the running programs",
        "sys_volume" => "See the volume",
        "sys_volume_set" => "Change the volume",
        "sys_volume_mute" => "Mute the sound",
        "sys_brightness" => "See the brightness",
        "sys_brightness_set" => "Change the brightness",
        "sys_lock" => "Lock the screen",
        "weather_now" => "See the weather",
        "weather_forecast" => "See the forecast",
        _ => return None,
    }))
}

/// the common name, else the first sentence of what the plugin says, else the raw name
fn label(name: &str, description: &str) -> String {
    if let Some(l) = known_label(name) {
        return l;
    }
    let first = description
        .split(['\n', ';'])
        .next()
        .unwrap_or_default()
        .split(". ")
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.');
    if first.is_empty() {
        return name.to_string();
    }
    if first.chars().count() <= 90 {
        return first.to_string();
    }
    let cut: String = first.chars().take(88).collect();
    format!("{}…", cut.trim_end())
}

/// [`details`] of an app's answer: with the name of the thing instead of its number
pub fn asked(data: &Value) -> String {
    let mut params = data["params"].clone();
    if data["tool"] == "plugin_settings_set" {
        if let Some(t) = crate::plugin_form::changes_text(&params, "\n") {
            return t;
        }
    }
    let Some(name) = data["name"].as_str().filter(|n| !n.is_empty()) else {
        return details(&params);
    };
    if let Some(p) = params.as_object_mut() {
        p.remove("id");
    }
    let rest = details(&params);
    let name = trf("“{}”", &[&name]);
    if rest.is_empty() {
        name
    } else {
        format!("{name}\n{rest}")
    }
}

/// what the assistant wants to do it with, a line for each value
pub fn details(params: &Value) -> String {
    const LINES: usize = 8;
    const LONG: usize = 160;
    let show = |v: &Value| {
        let t = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let t: String = t
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if t.chars().count() > LONG {
            format!("{}…", t.chars().take(LONG).collect::<String>())
        } else {
            t
        }
    };
    let Some(all) = params.as_object() else {
        return String::new();
    };
    let mut lines: Vec<String> = all
        .iter()
        .filter(|(_, v)| !v.is_null())
        .take(LINES)
        .map(|(k, v)| format!("{k}: {}", show(v)))
        .collect();
    if all.len() > LINES {
        // nothing is hidden silently from who has to say yes
        lines.push(trf("and {} more", &[&(all.len() - LINES)]));
    }
    lines.join("\n")
}

/// one decision of the log: what, how it ended and when, and whether it went wrong
pub fn log_row(r: &Value, now: i64) -> (String, String, bool) {
    let result = tr(match r["result"].as_str() {
        Some("allowed") => "Allowed",
        Some("declined") => "Declined",
        Some("pending") => "Awaiting approval",
        Some("failed") => "Allowed, action failed",
        _ => "Decision unknown",
    });
    let when = crate::chats::short_time(r["updated"].as_i64().unwrap_or_default() / 1000, now);
    let tool = r["tool"].as_str().unwrap_or_default();
    (
        known_label(tool).unwrap_or_else(|| tool.to_string()),
        format!("{result}, {when}"),
        r["result"] == "failed",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> AccessModel {
        let mut m = AccessModel::default();
        m.apply(json!({"here": true, "groups": [
            {"id": "notes", "name": "Notes", "actions": [
                {"name": "note_create", "description": "x", "mode": "allow", "critical": false},
                {"name": "note_odd", "description": "Does a thing. And more.", "mode": "ask", "critical": true}]},
            {"id": "phone", "name": "phone", "actions": [
                {"name": "phone.geo", "description": "", "mode": "off", "critical": false}]}]}));
        m
    }

    #[test]
    fn a_change_of_settings_is_asked_with_its_old_value() {
        let data = json!({"tool": "plugin_settings_set", "params": {"plugin": "weather",
            "changes": [{"key": "WEATHER_PLUGIN_CACHE_SECS", "from": "60", "to": 600},
                {"key": "WEATHER_PLUGIN_DEFAULT_LAT", "from": "", "to": "41.3"}]}});
        assert_eq!(
            asked(&data),
            "Weather\nCache secs: 60 → 600\nHome latitude: not set → 41.3"
        );
        // what does not look like it is shown as it is
        let odd = json!({"tool": "plugin_settings_set", "params": {"plugin": "weather"}});
        assert_eq!(asked(&odd), "plugin: weather");
    }

    #[test]
    fn groups_say_what_is_allowed() {
        let mut m = model();
        let g = m.groups();
        assert_eq!(g[0].summary, "allowed: 1, asks first: 1");
        assert_eq!((g[0].mode, g[1].mode), (-1, 2));
        assert_eq!(g[0].rows[0].label, "Create a note");
        assert_eq!(g[0].rows[1].label, "Does a thing");
        assert_eq!(g[1].rows[0].label, "phone.geo");
        assert!(!g[0].open);
        m.toggle("notes");
        assert!(m.groups()[0].open);
    }

    #[test]
    fn one_action_or_a_whole_group_changes() {
        let m = model();
        assert_eq!(
            m.modes(None, "note_create", 1),
            Some(json!({"note_create": "ask"}))
        );
        assert_eq!(
            m.modes(Some("notes"), "", 2),
            Some(json!({"note_create": "off", "note_odd": "off"}))
        );
        assert_eq!(m.modes(None, "note_create", 7), None);
    }

    #[test]
    fn details_show_every_value_or_say_how_many_are_left() {
        assert_eq!(
            details(&json!({"id": 1, "title": "Milk\nand eggs", "x": null})),
            "id: 1\ntitle: Milk and eggs"
        );
        let many: serde_json::Map<_, _> =
            (0..10).map(|i| (format!("k{i}"), Value::from(i))).collect();
        assert!(details(&Value::Object(many)).ends_with("and 2 more"));
        assert_eq!(details(&Value::Null), "");
    }
}
