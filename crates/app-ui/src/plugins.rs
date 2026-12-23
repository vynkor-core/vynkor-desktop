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
    pub actions: Vec<String>,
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

    /// a list reply (or its error text) for `scope`
    pub fn apply_list(&mut self, scope: &str, reply: Result<Vec<Row>, String>) {
        let Some(s) = self.section_mut(scope) else {
            return;
        };
        s.state = match reply {
            Ok(rows) => SectionState::Rows(rows),
            Err(text) => SectionState::Message(section_message(scope, &text)),
        };
    }

    /// false when a request for this plugin is already running (a second click)
    pub fn begin_control(&mut self, scope: &str, id: &str) -> bool {
        self.section_mut(scope)
            .is_some_and(|s| s.busy.insert(id.to_string()))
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

/// chip colour class: 0 running, 1 stopped, 2 lazy, 3 failed
pub fn chip_kind(state: &str) -> i32 {
    match state {
        "registered" | "running" => 0,
        "lazy" => 2,
        s if s.contains("fail") || s.contains("error") => 3,
        _ => 1,
    }
}

pub fn matches_filter(state: &str, filter: i32) -> bool {
    match filter {
        1 => chip_kind(state) == 0,
        2 => chip_kind(state) == 2,
        3 => matches!(chip_kind(state), 1 | 3),
        _ => true,
    }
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
                            Some(
                                match action["description"]
                                    .as_str()
                                    .filter(|text| !text.is_empty())
                                {
                                    Some(text) => format!("{name} — {text}"),
                                    None => name.to_string(),
                                },
                            )
                        })
                        .collect(),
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
