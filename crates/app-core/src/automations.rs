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

/// A yes means something only where the rules run: the page of a computer that talks to
/// another one shows what a rule waits for, without the button
fn mark_local(rules: &mut Value, here: bool) {
    for r in rules.as_array_mut().into_iter().flatten() {
        if r["needs"].is_array() {
            r["approvable"] = here.into();
        }
    }
}

/// id and approval key of every rule there is; the key is empty when nothing is needed
fn keys(rules: &Value) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    rules
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| (text(&r["id"]), text(&r["approval_key"])))
        .collect()
}

/// what the rule on the screen needs, if it is still that rule
fn needs_of(rules: &Value, id: &str, key: &str) -> Result<Vec<String>, String> {
    let rule = rules
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["id"] == id)
        .ok_or("this rule is not there any more")?;
    if key.is_empty() || rule["approval_key"] != key {
        return Err("the rule has changed since, look at it again".into());
    }
    Ok(rule["needs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::to_string))
        .collect())
}

/// true: the plugin starts anew without it
async fn disapprove(link: &AgentLink, setup: Option<&Setup>, id: &str) -> Result<bool, String> {
    match setup.filter(|s| s.automation_events().is_some()) {
        Some(setup) => {
            let list = call(link, "rule_list", json!({})).await?;
            setup.rule_disapprove(id, &keys(&list["rules"]))
        }
        None => Ok(false),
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
                restarts = disapprove(link, setup, id).await?;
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
            Request::AutomationApprove { id, key } => {
                let setup = setup
                    .filter(|s| s.automation_events().is_some())
                    .ok_or("the rules run on another computer: allow it there")?;
                let list = call(link, "rule_list", json!({})).await?;
                let needs = needs_of(&list["rules"], id, key)?;
                restarts = setup.rule_approve(id, key, &needs, &keys(&list["rules"]))?;
            }
            Request::AutomationDisapprove { id } => {
                restarts = disapprove(link, setup, id).await?;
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
        let events = setup.and_then(Setup::automation_events);
        mark_local(&mut data["rules"], events.is_some());
        if let Some(events) = events {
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

    #[test]
    fn a_yes_is_for_the_rule_that_was_on_the_screen() {
        let rules = json!([
            {"id": "1", "approval_key": "aa", "needs": ["PERMISSION_NETWORK"]},
            {"id": "2"},
        ]);
        assert_eq!(needs_of(&rules, "1", "aa").unwrap(), ["PERMISSION_NETWORK"]);
        for (id, key) in [("1", "bb"), ("1", ""), ("2", ""), ("3", "aa")] {
            assert!(needs_of(&rules, id, key).is_err(), "{id} {key}");
        }
        assert_eq!(keys(&rules)[1], ("2".to_string(), String::new()));
    }
}
