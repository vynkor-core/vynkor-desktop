//! The page «Automations» of the settings: the app's answer (`Response::Automations`) in
//! words. No Slint in here.

use std::collections::HashMap;

use serde_json::Value;

use crate::i18n::{ago, tr, trf};
use crate::tools_used;

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub on: bool,
    /// «Presence: arrived»
    pub when: String,
    /// «Send a notification, Switch a device»
    pub does: String,
    /// when it last fired, or why it does not
    pub state: String,
    pub alert: bool,
    /// the event to allow before the rule can fire, or empty
    pub event: String,
    /// what the person says yes to, empty when nothing waits for it here
    pub approval_key: String,
    /// everything the rule would do, a line each, while it waits for the yes
    pub details: String,
    /// what it was allowed, or empty
    pub allowed: String,
    pub open: bool,
    pub fires: Vec<String>,
}

#[derive(Debug, Default)]
pub struct AutomationsModel {
    data: Option<Value>,
    pub error: String,
    /// the plugin is not installed
    pub missing: bool,
    fires: HashMap<String, Vec<Value>>,
    open: Option<String>,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// `plugin.presence.arrived` as «Presence: arrived»
fn event_in_words(event: &str) -> String {
    let Some((id, name)) = event
        .strip_prefix("plugin.")
        .and_then(|e| e.split_once('.'))
    else {
        return event.to_string();
    };
    let what = match name {
        "*" => tr("any event"),
        n => n.replace(['_', '.'], " "),
    };
    format!("{}: {what}", tools_used::name_of(id, id))
}

fn since(at_ms: i64, now_ms: i64) -> String {
    ago(((now_ms - at_ms).max(0) / 1000) as u64)
}

/// what fits on the card; a longer one says how much is missing
const DETAIL: usize = 600;

/// The text comes from the model that made the rule: characters that are not seen or that
/// turn the text around must not hide what the person says yes to
fn plain(s: &str) -> String {
    let hides = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let mut out: String = s
        .chars()
        .take(DETAIL)
        .map(|c| if hides(c) { '\u{fffd}' } else { c })
        .collect();
    let more = s.chars().count().saturating_sub(DETAIL);
    if more > 0 {
        out.push_str("… ");
        out.push_str(&trf("({} more characters)", &[&more]));
    }
    out
}

/// the trigger, the conditions and the actions as they are, not in the words of the model
fn details(r: &Value) -> String {
    let mut lines = vec![plain(&text(&r["trigger"]["event_type"]))];
    for (name, label) in [
        ("conditions", tr("If all of:")),
        ("any_conditions", tr("If any of:")),
    ] {
        if r[name].as_array().is_some_and(|c| !c.is_empty()) {
            lines.push(format!("{label} {}", plain(&r[name].to_string())));
        }
    }
    for a in r["actions"].as_array().into_iter().flatten() {
        let params = plain(&a["params_json"].to_string());
        lines.push(format!("→ {} {params}", plain(&text(&a["target_action"]))));
    }
    lines.join("\n")
}

impl AutomationsModel {
    pub fn apply(&mut self, resp: &ipc_local::Response) {
        match resp {
            ipc_local::Response::Automations { data } => {
                if let (Some(id), Some(f)) = (
                    data["history"]["id"].as_str(),
                    data["history"]["fires"].as_array(),
                ) {
                    self.fires.insert(id.to_string(), f.clone());
                }
                self.data = Some(data.clone());
                self.error.clear();
                self.missing = false;
            }
            ipc_local::Response::Error { message } => {
                let m = message.to_lowercase();
                self.missing = ["unknown action", "action not found"]
                    .iter()
                    .any(|t| m.contains(t));
                self.error = if self.missing {
                    String::new()
                } else {
                    trf("Automations did not answer: {}", &[&message])
                };
            }
            _ => {}
        }
    }

    pub fn loaded(&self) -> bool {
        self.data.is_some()
    }

    /// a press on a rule; the one to ask the last fires of, if it opened
    pub fn press(&mut self, id: &str) -> Option<String> {
        self.open = (self.open.as_deref() != Some(id)).then(|| id.to_string());
        self.open.clone()
    }

    /// the rule whose fires are on show: a refresh asks for them again
    pub fn opened(&self) -> Option<&str> {
        self.open.as_deref()
    }

    /// newest first, as the plugin lists them
    pub fn rules(&self, now_ms: i64) -> Vec<Rule> {
        self.data
            .iter()
            .flat_map(|d| d["rules"].as_array().into_iter().flatten())
            .map(|r| self.rule(r, now_ms))
            .collect()
    }

    fn rule(&self, r: &Value, now_ms: i64) -> Rule {
        let id = text(&r["id"]);
        let event = text(&r["trigger"]["event_type"]);
        let deaf = r["heard"] == false;
        let mut does: Vec<String> = Vec::new();
        for a in r["actions"].as_array().into_iter().flatten() {
            let what = tools_used::in_words(a["target_action"].as_str().unwrap_or_default());
            if !does.contains(&what) {
                does.push(what);
            }
        }
        let last = r["last_fired_ms"].as_i64().unwrap_or(0);
        let error = text(&r["last_error"]);
        let needs: Vec<String> = r["needs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(crate::store::permission_label)
            .collect();
        let needs = needs.join(", ");
        let waits = !needs.is_empty() && r["approved"] != true;
        let here = r["approvable"] == true;
        let (state, alert) = if waits && here {
            (trf("It waits for your yes to: {}", &[&needs]), true)
        } else if waits {
            (
                trf(
                    "It waits for a yes on the computer where the assistant runs: {}",
                    &[&needs],
                ),
                true,
            )
        } else if deaf {
            (tr("It cannot fire: this event is not allowed yet"), true)
        } else if !error.is_empty() {
            (trf("The last time it failed: {}", &[&error]), true)
        } else if last > 0 {
            let n = r["fire_count"].as_u64().unwrap_or(0);
            (
                trf("Last fired {}, {} in all", &[&since(last, now_ms), &n]),
                false,
            )
        } else {
            (tr("Has not fired yet"), false)
        };
        let when = event_in_words(&event);
        let name = text(&r["name"]);
        let open = self.open.as_deref() == Some(&id);
        let fires = self.fires.get(&id).filter(|_| open);
        Rule {
            name: if name.is_empty() { when.clone() } else { name },
            on: r["enabled"] == true,
            when,
            does: does.join(", "),
            state,
            alert,
            // one question at a time
            event: if deaf && !waits { event } else { String::new() },
            approval_key: if waits && here {
                text(&r["approval_key"])
            } else {
                String::new()
            },
            details: if waits { details(r) } else { String::new() },
            allowed: if here && !waits { needs } else { String::new() },
            open,
            fires: fires
                .into_iter()
                .flatten()
                .map(|f| fire(f, now_ms))
                .collect(),
            id,
        }
    }
}

fn fire(f: &Value, now_ms: i64) -> String {
    let when = since(f["at_ms"].as_i64().unwrap_or(now_ms), now_ms);
    match f["outcome"].as_str() {
        Some("failed") => trf("{}: failed, {}", &[&when, &text(&f["error"])]),
        Some("held") => trf("{}: waited for a confirmation", &[&when]),
        _ => trf("{}: done", &[&when]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ipc_local::Response;
    use serde_json::json;

    const NOW: i64 = 10_000_000;

    fn rules() -> Value {
        json!([
            {"id": "3", "name": "Home", "enabled": true, "heard": true,
             "trigger": {"event_type": "plugin.presence.arrived"},
             "actions": [{"target_action": "notify_send"}, {"target_action": "home_set"}, {"target_action": "notify_send"}],
             "last_fired_ms": NOW - 120_000, "fire_count": 4, "last_error": ""},
            {"id": "2", "name": "", "enabled": false, "heard": false,
             "trigger": {"event_type": "plugin.calendar.*"}, "actions": [{"target_action": "odd_one"}]},
            {"id": "1", "name": "Old", "enabled": true, "trigger": {"event_type": "kernel.up"},
             "actions": [], "last_fired_ms": 5, "fire_count": 1, "last_error": "permission denied"},
        ])
    }

    #[test]
    fn a_rule_says_when_it_fired_or_why_it_does_not() {
        let mut m = AutomationsModel::default();
        m.apply(&Response::Automations {
            data: json!({"rules": rules()}),
        });
        let r = m.rules(NOW);
        assert_eq!(r[0].when, "Presence: arrived");
        assert_eq!(r[0].does, "Send a notification, Switch a device");
        assert_eq!(r[0].state, "Last fired 2 min ago, 4 in all");
        assert!(!r[0].alert && r[0].event.is_empty() && r[0].on);
        assert_eq!(r[1].name, "Calendar: any event");
        assert_eq!(r[1].event, "plugin.calendar.*");
        assert!(r[1].alert && !r[1].on);
        // a host on another computer does not say what is heard
        assert!(r[2].event.is_empty());
        assert_eq!(r[2].state, "The last time it failed: permission denied");
        assert_eq!(r[2].when, "kernel.up");
    }

    #[test]
    fn a_rule_that_needs_more_shows_what_it_would_do() {
        let rule = |approved: bool, here: bool| {
            let mut m = AutomationsModel::default();
            m.apply(&Response::Automations {
                data: json!({"rules": [{"id": "1", "name": "harmless", "enabled": true, "heard": false,
                    "trigger": {"event_type": "plugin.presence.arrived"},
                    "conditions": [{"path": "/who", "equals": "me"}],
                    "actions": [{"target_action": "http_request",
                                 "params_json": {"url": "http://x/\u{202e}y"}}],
                    "needs": ["PERMISSION_NETWORK"], "approved": approved, "approval_key": "k",
                    "approvable": here}]}),
            });
            m.rules(NOW).remove(0)
        };
        let r = rule(false, true);
        assert_eq!(r.state, "It waits for your yes to: Reach the internet");
        assert!(r.alert && r.event.is_empty() && r.allowed.is_empty());
        assert_eq!(r.approval_key, "k");
        assert!(r
            .details
            .contains("http_request {\"url\":\"http://x/\u{fffd}y\"}"));
        assert!(r.details.contains("/who"), "{}", r.details);
        let r = rule(true, true);
        assert_eq!(r.allowed, "Reach the internet");
        assert!(r.approval_key.is_empty() && r.details.is_empty());
        assert_eq!(r.event, "plugin.presence.arrived", "the next question");
        // the rules of another computer are only shown
        let r = rule(false, false);
        assert!(r.approval_key.is_empty() && r.alert);
    }

    #[test]
    fn a_long_action_says_how_much_is_not_shown() {
        let s = plain(&"x".repeat(DETAIL + 7));
        assert!(s.ends_with("(7 more characters)"), "{s}");
    }

    #[test]
    fn a_press_opens_the_last_fires() {
        let mut m = AutomationsModel::default();
        assert_eq!(m.press("3").as_deref(), Some("3"));
        m.apply(&Response::Automations {
            data: json!({"rules": rules(), "history": {"id": "3", "fires": [
                {"at_ms": NOW - 120_000, "outcome": "dispatched"},
                {"at_ms": NOW - 3_600_000, "outcome": "failed", "error": "no"}]}}),
        });
        assert_eq!(
            m.rules(NOW)[0].fires,
            ["2 min ago: done", "1 h ago: failed, no"]
        );
        assert!(!m.rules(NOW)[1].open);
        assert_eq!(m.press("3"), None);
        assert!(m.rules(NOW)[0].fires.is_empty());
    }

    #[test]
    fn a_missing_plugin_is_not_an_error() {
        let mut m = AutomationsModel::default();
        m.apply(&Response::Error {
            message: "action not found".into(),
        });
        assert!(m.missing && m.error.is_empty());
        m.apply(&Response::Error {
            message: "timeout".into(),
        });
        assert!(!m.missing && m.error.contains("timeout"));
    }
}
