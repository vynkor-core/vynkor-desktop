//! The rules of the `automations` plugin for the settings page: the list, the switch and
//! the last fires. Rules are made in a conversation, not here.

use std::time::Duration;

use ipc_local::Request;
use serde_json::{json, Value};

use crate::agent_link::AgentLink;
use crate::setup::Setup;

const WAIT: Duration = Duration::from_secs(20);
/// the plugin starts anew with the event it was just allowed
const RESTART: Duration = Duration::from_secs(12);

async fn call(link: &AgentLink, action: &str, params: Value) -> Result<Value, String> {
    let raw = link.call_action(action, params).await?;
    serde_json::from_slice(&raw).map_err(|e| format!("unreadable answer: {e}"))
}

/// a rule whose event the plugin does not listen to never fires
fn mark_heard(rules: &mut Value, events: &[String]) {
    for r in rules.as_array_mut().into_iter().flatten() {
        let event = r["trigger"]["event_type"].as_str().unwrap_or_default();
        let heard = events
            .iter()
            .any(|e| vynkor::events::pattern::covers(e, event));
        r["heard"] = heard.into();
    }
}

/// do what was asked, then say how things are now
pub async fn handle(
    link: &AgentLink,
    setup: Option<&Setup>,
    req: &Request,
) -> Result<Value, String> {
    let work = async {
        let mut history = None;
        let mut restarts = false;
        match req {
            Request::AutomationEnable { id, enabled } => {
                call(link, "rule_enable", json!({"id": id, "enabled": enabled})).await?;
            }
            Request::AutomationRemove { id } => {
                call(link, "rule_delete", json!({ "id": id })).await?;
            }
            Request::AutomationHistory { id } => {
                history = Some(call(link, "rule_history", json!({ "id": id })).await?);
            }
            Request::AutomationEventAllow { event } => {
                setup
                    .ok_or("the settings are not available")?
                    .event_allow(event)?;
                restarts = true;
            }
            _ => {}
        }
        let since = tokio::time::Instant::now();
        let mut data = loop {
            match call(link, "rule_list", json!({})).await {
                Err(_) if restarts && since.elapsed() < RESTART => {
                    tokio::time::sleep(Duration::from_millis(500)).await
                }
                other => break other?,
            }
        };
        if let Some(events) = setup.and_then(Setup::automation_events) {
            mark_heard(&mut data["rules"], &events);
        }
        if let Some(h) = history {
            data["history"] = json!({"id": h["id"], "fires": h["fires"]});
        }
        Ok(data)
    };
    tokio::time::timeout(WAIT, work)
        .await
        .unwrap_or_else(|_| Err("automations did not answer in time".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_without_its_event_is_marked() {
        let mut rules = json!([
            {"id": "1", "trigger": {"event_type": "plugin.presence.arrived"}},
            {"id": "2", "trigger": {"event_type": "plugin.calendar.due"}},
        ]);
        mark_heard(&mut rules, &["plugin.presence.*".to_string()]);
        assert_eq!(
            (&rules[0]["heard"], &rules[1]["heard"]),
            (&json!(true), &json!(false))
        );
    }
}
