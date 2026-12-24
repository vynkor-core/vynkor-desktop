//! the Plugins screen's state: one section per kernel (this computer, and in the
//! client role the host). No drawing here, so it is testable.

use std::collections::HashSet;

use ipc_local::{Request, Response};

pub const LOCAL: &str = "local";
pub const HOST: &str = "host";
/// the newest log lines the screen shows
pub const LOG_LINES: u32 = 200;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub state: String,
    pub device: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub permissions: Vec<String>,
    /// what it can do: the action's id and a sentence about it (may be empty)
    pub actions: Vec<(String, String)>,
    /// why it does not run, or crashed before it was started again
    pub failure: Option<String>,
}

impl Row {
    /// Crashed or could not start, also while the kernel tries again. A plugin
    /// that somebody stopped is fine.
    pub fn needs_attention(&self) -> bool {
        match chip_kind(&self.state) {
            FAILED => true,
            STARTING => self.failure.is_some(),
            _ => false,
        }
    }

    /// its state as a sentence, with the reason when there is one
    pub fn state_line(&self) -> String {
        match (&self.failure, chip_kind(&self.state)) {
            (Some(why), FAILED) => why.clone(),
            (Some(why), STARTING) => crate::i18n::trf("{}. Starting again", &[why]),
            _ => state_line(&self.state),
        }
    }
}

/// the kernel's `failure` in the language of the window
fn failure_text(f: &serde_json::Value) -> Option<String> {
    use crate::i18n::trf;
    let message = f["message"].as_str()?;
    Some(if let Some(code) = f["exit_code"].as_i64() {
        trf("Crashed with code {}", &[&code])
    } else if f["signal"].is_i64() {
        // «killed by SIGSEGV»
        let signal = message.rsplit(' ').next().unwrap_or(message);
        trf("Crashed ({})", &[&signal])
    } else {
        let why = message
            .trim_start_matches("could not start: ")
            .trim_start_matches("io error: ");
        trf("Could not start: {}", &[&why])
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionState {
    Loading,
    Rows(Vec<Row>),
    Message(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub scope: &'static str,
    pub title: String,
    pub state: SectionState,
    /// plugin ids with a control request in flight
    pub busy: HashSet<String>,
}

impl Section {
    pub fn rows(&self) -> &[Row] {
        match &self.state {
            SectionState::Rows(rows) => rows,
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginsModel {
    pub sections: Vec<Section>,
}

impl PluginsModel {
    pub fn new(client_role: bool) -> Self {
        let mut sections = vec![section(LOCAL, &crate::i18n::tr("This computer"))];
        if client_role {
            sections.push(section(HOST, &crate::i18n::tr("Host")));
        }
        PluginsModel { sections }
    }

    /// the role changed (the first status event arrives after the screen opened)
    pub fn set_client_role(&mut self, client: bool) {
        if client != (self.sections.len() == 2) {
            *self = PluginsModel::new(client);
        }
    }

    pub fn scopes(&self) -> Vec<&'static str> {
        self.sections.iter().map(|s| s.scope).collect()
    }

    /// every section shows "loading" again; the caller then requests each list
    pub fn begin_refresh(&mut self) {
        for s in &mut self.sections {
            s.state = SectionState::Loading;
        }
    }

    /// a list reply (or its error text) for `scope`; true when it says something new
    pub fn apply_list(&mut self, scope: &str, reply: Result<Vec<Row>, String>) -> bool {
        let Some(s) = self.section_mut(scope) else {
            return false;
        };
        let state = match reply {
            Ok(rows) => SectionState::Rows(rows),
            Err(text) => SectionState::Message(section_message(scope, &text)),
        };
        let new = s.state != state;
        s.state = state;
        new
    }

    /// the scopes with a plugin on its way up: their lists change by themselves
    pub fn starting(&self) -> Vec<&'static str> {
        self.sections
            .iter()
            .filter(|s| s.rows().iter().any(|r| chip_kind(&r.state) == STARTING))
            .map(|s| s.scope)
            .collect()
    }

    /// false when a request for this plugin is already running (a second click)
    pub fn begin_control(&mut self, scope: &str, id: &str) -> bool {
        self.section_mut(scope)
            .is_some_and(|s| s.busy.insert(id.to_string()))
    }

    /// how many rows each filter shows, by its number
    pub fn counts(&self) -> [usize; 4] {
        let mut n = [0; 4];
        for row in self.sections.iter().flat_map(Section::rows) {
            for (filter, n) in n.iter_mut().enumerate() {
                *n += usize::from(matches_filter(&row.state, filter as i32));
            }
        }
        n
    }

    /// the control request ended; `true` = ask for the list again (the plugin's
    /// state changed, or may have). An error comes back as text for the caller to log
    pub fn finish_control(&mut self, scope: &str, id: &str, _reply: &Result<(), String>) -> bool {
        match self.section_mut(scope) {
            Some(s) => {
                s.busy.remove(id);
                true
            }
            None => false,
        }
    }

    fn section_mut(&mut self, scope: &str) -> Option<&mut Section> {
        self.sections.iter_mut().find(|s| s.scope == scope)
    }
}

fn section(scope: &'static str, title: &str) -> Section {
    Section {
        scope,
        title: title.to_string(),
        state: SectionState::Loading,
        busy: HashSet::new(),
    }
}

/// the host being down is a state of the section, not an error dialog
fn section_message(scope: &str, text: &str) -> String {
    if scope == HOST && text.starts_with("unreachable") {
        return crate::i18n::trf(
            "Host unreachable ({})",
            &[&text.trim_start_matches("unreachable: ")],
        );
    }
    text.to_string()
}

pub const STOPPED: i32 = 1;
pub const FAILED: i32 = 3;
pub const STARTING: i32 = 4;

/// 0 running, 1 stopped, 2 lazy, 3 failed, 4 starting
pub fn chip_kind(state: &str) -> i32 {
    match state {
        "registered" | "running" => 0,
        "lazy" => 2,
        "starting" => STARTING,
        s if s.contains("fail") || s.contains("error") => FAILED,
        _ => STOPPED,
    }
}

/// 0 all, 1 running, 2 on demand, 3 not running
pub fn matches_filter(state: &str, filter: i32) -> bool {
    match filter {
        1 => chip_kind(state) == 0,
        2 => chip_kind(state) == 2,
        3 => matches!(chip_kind(state), STOPPED | FAILED | STARTING),
        _ => true,
    }
}

/// every word of `query` is in the name, the id or the description
pub fn matches_query(row: &Row, query: &str) -> bool {
    let (name, about) = crate::store::plugin_copy(&row.id, &row.name, &row.description);
    let hay = format!("{} {} {name} {about}", row.id, row.name).to_lowercase();
    query
        .split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

/// The usage lines of app-core as (label, value) for the details, in plain words.
pub fn usage_facts(lines: &[String]) -> Vec<(String, String)> {
    use crate::i18n::{tr, trf};
    lines
        .iter()
        .filter_map(|line| {
            let (key, value) = line.split_once(": ")?;
            match key {
                "Resident memory (MiB)" => Some((tr("Memory"), trf("{} MB", &[&value]))),
                "Watchdog restarts" if value != "0" => {
                    Some((tr("Restarts after a crash"), value.to_string()))
                }
                _ => None,
            }
        })
        .collect()
}

/// The kernel's state in words. Preserve the failure details.
pub fn chip_label(state: &str) -> String {
    use crate::i18n::tr;
    match state {
        "registered" | "running" => tr("running"),
        "lazy" => tr("starts when needed"),
        "stopped" => tr("stopped"),
        "starting" => tr("starting"),
        s => match s.strip_prefix("failed") {
            Some(rest) => format!("{}{rest}", tr("failed")),
            None => s.to_string(),
        },
    }
}

/// the same, to stand on its own: «Starts when needed»
pub fn state_line(state: &str) -> String {
    let label = chip_label(state);
    let mut c = label.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

pub fn list_request(scope: &str) -> Request {
    Request::PluginList {
        scope: scope.into(),
    }
}

pub fn logs_request(scope: &str, id: &str) -> Request {
    Request::PluginLogs {
        scope: scope.into(),
        id: id.into(),
        lines: LOG_LINES,
    }
}

pub fn control_request(scope: &str, id: &str, action: &str) -> Request {
    Request::PluginControl {
        scope: scope.into(),
        id: id.into(),
        action: action.into(),
    }
}

/// `Plugins` -> rows; an error reply or anything else -> its text
pub fn rows_from(resp: std::io::Result<Response>) -> Result<Vec<Row>, String> {
    match resp {
        Ok(Response::Plugins { rows, .. }) => Ok(rows
            .iter()
            .map(|r| {
                let f = |k: &str| r[k].as_str().unwrap_or_default().to_string();
                Row {
                    id: f("id"),
                    state: f("state"),
                    device: f("device_id"),
                    name: r["manifest"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    description: r["manifest"]["description"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    version: r["manifest"]["version"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    permissions: r["permissions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|permission| {
                            permission.as_str().map(crate::store::permission_label)
                        })
                        .collect(),
                    actions: r["manifest"]["actions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|action| {
                            let name = action["name"].as_str()?;
                            let about = action["description"].as_str().unwrap_or_default();
                            Some((name.to_string(), about.to_string()))
                        })
                        .collect(),
                    failure: failure_text(&r["failure"]),
                }
            })
            .collect()),
        Ok(Response::Error { message }) => Err(message),
        Ok(_) => Err("unexpected reply".into()),
        Err(e) => Err(format!("the app is not answering: {e}")),
    }
}

pub fn lines_from(resp: std::io::Result<Response>) -> Result<Vec<String>, String> {
    match resp {
        Ok(Response::Lines { lines }) => Ok(lines),
        Ok(Response::Error { message }) => Err(message),
        Ok(_) => Err("unexpected reply".into()),
        Err(e) => Err(format!("the app is not answering: {e}")),
    }
}

pub fn ok_from(resp: std::io::Result<Response>) -> Result<(), String> {
    match resp {
        Ok(Response::Ok { .. }) => Ok(()),
        Ok(Response::Error { message }) => Err(message),
        Ok(_) => Err("unexpected reply".into()),
        Err(e) => Err(format!("the app is not answering: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_distinguish_running_lazy_stopped_and_failed() {
        for (state, group) in [
            ("registered", 1),
            ("running", 1),
            ("lazy", 2),
            ("stopped", 3),
            ("starting", 3),
            ("failed: exit 1", 3),
        ] {
            assert!(matches_filter(state, 0));
            assert_eq!(
                (1..=3)
                    .filter(|&n| matches_filter(state, n))
                    .collect::<Vec<_>>(),
                [group]
            );
        }
    }

    fn rows() -> Vec<Row> {
        vec![Row {
            id: "agent".into(),
            state: "registered".into(),
            device: "local".into(),
            ..Row::default()
        }]
    }

    #[test]
    fn client_role_has_two_sections() {
        assert_eq!(PluginsModel::new(false).scopes(), [LOCAL]);
        let mut m = PluginsModel::new(true);
        assert_eq!(m.scopes(), [LOCAL, HOST]);
        assert_eq!(m.sections[0].title, "This computer");
        assert_eq!(m.sections[1].title, "Host");
        // an unreachable host leaves the local section alone
        m.apply_list(LOCAL, Ok(rows()));
        m.apply_list(HOST, Err("unreachable: connection failed".into()));
        assert_eq!(m.sections[0].state, SectionState::Rows(rows()));
        assert_eq!(
            m.sections[1].state,
            SectionState::Message("Host unreachable (connection failed)".into())
        );
        // the role arrives later than the screen
        let mut m = PluginsModel::new(false);
        m.set_client_role(true);
        assert_eq!(m.scopes(), [LOCAL, HOST]);
    }

    #[test]
    fn host_error_message_shown_in_section() {
        let mut m = PluginsModel::new(true);
        let hint = "no permission on the host: ask its owner to run \
                    `vyn device grants <device_id> --add plugins.view`";
        m.apply_list(HOST, Err(hint.into()));
        // the hint, not an empty list and not "HTTP 403"
        assert_eq!(m.sections[1].state, SectionState::Message(hint.into()));
        m.apply_list(HOST, Err("host certificate changed — re-pair".into()));
        assert_eq!(
            m.sections[1].state,
            SectionState::Message("host certificate changed — re-pair".into())
        );
    }

    #[test]
    fn busy_blocks_double_click() {
        let mut m = PluginsModel::new(false);
        assert!(m.begin_control(LOCAL, "agent"));
        assert!(!m.begin_control(LOCAL, "agent"), "second click is ignored");
        assert!(m.begin_control(LOCAL, "chats"), "another plugin is free");
        m.finish_control(LOCAL, "agent", &Ok(()));
        assert!(m.begin_control(LOCAL, "agent"));
        assert!(!m.begin_control("nowhere", "x"));
    }

    #[test]
    fn only_a_failure_needs_attention() {
        let r = Response::Plugins {
            scope: "local".into(),
            rows: vec![
                serde_json::json!({"id":"agent","state":"registered"}),
                serde_json::json!({"id":"weather","state":"lazy"}),
                serde_json::json!({"id":"notes","state":"stopped"}),
                serde_json::json!({"id":"rss","state":"starting"}),
                serde_json::json!({"id":"media","state":"starting",
                    "failure":{"message":"killed by SIGSEGV","signal":11,"at":1}}),
                serde_json::json!({"id":"email","state":"failed",
                    "failure":{"message":"exited with code 3","exit_code":3,"at":1}}),
                serde_json::json!({"id":"home","state":"failed",
                    "failure":{"message":"needs plugin 'mqtt', which is not installed","at":1}}),
            ],
        };
        let rows = rows_from(Ok(r)).unwrap();
        let bad: Vec<_> = rows.iter().filter(|r| r.needs_attention()).collect();
        assert_eq!(
            bad.iter()
                .map(|r| (r.id.as_str(), r.state_line()))
                .collect::<Vec<_>>(),
            [
                ("media", "Crashed (SIGSEGV). Starting again".to_string()),
                ("email", "Crashed with code 3".into()),
                (
                    "home",
                    "Could not start: needs plugin 'mqtt', which is not installed".into()
                ),
            ]
        );
        assert_eq!(rows[2].state_line(), "Stopped");
        assert_eq!(rows[3].state_line(), "Starting");
        let mut m = PluginsModel::new(false);
        assert!(m.starting().is_empty());
        assert!(m.apply_list(LOCAL, Ok(rows.clone())));
        assert!(!m.apply_list(LOCAL, Ok(rows)), "nothing new to draw");
        assert_eq!(m.starting(), [LOCAL]);
        assert_eq!(m.counts(), [7, 1, 1, 5]);
    }

    #[test]
    fn search_and_usage_speak_plainly() {
        let row = Row {
            id: "rss".into(),
            ..Row::default()
        };
        assert!(matches_query(&row, "NEWS feeds"));
        assert!(matches_query(&row, ""));
        assert!(!matches_query(&row, "calendar"));
        let lines = [
            "CPU time (s): 3.2".to_string(),
            "Resident memory (MiB): 18.4".into(),
            "Watchdog restarts: 0".into(),
        ];
        assert_eq!(usage_facts(&lines), [("Memory".into(), "18.4 MB".into())]);
    }

    #[test]
    fn control_success_triggers_refresh() {
        let mut m = PluginsModel::new(false);
        m.apply_list(LOCAL, Ok(rows()));
        assert!(m.begin_control(LOCAL, "agent"));
        assert!(m.finish_control(LOCAL, "agent", &Ok(())));
        assert!(m.sections[0].busy.is_empty());
        // a failed restart also refreshes: the plugin may have changed anyway
        assert!(m.begin_control(LOCAL, "agent"));
        assert!(m.finish_control(LOCAL, "agent", &Err("HTTP 422".into())));
        m.begin_refresh();
        assert_eq!(m.sections[0].state, SectionState::Loading);
    }

    #[test]
    fn replies_are_decoded() {
        let r = Response::Plugins {
            scope: "local".into(),
            rows: vec![serde_json::json!({"id":"a","state":"registered","device_id":"local"})],
        };
        assert_eq!(rows_from(Ok(r)).unwrap()[0].id, "a");
        assert_eq!(
            rows_from(Ok(Response::Error {
                message: "x".into()
            })),
            Err("x".into())
        );
        assert_eq!(chip_kind("registered"), 0);
        assert_eq!(chip_label("registered"), "running");
        assert_eq!(state_line("lazy"), "Starts when needed");
        assert_eq!(
            logs_request("host", "a"),
            Request::PluginLogs {
                scope: "host".into(),
                id: "a".into(),
                lines: 200
            }
        );
    }
}
