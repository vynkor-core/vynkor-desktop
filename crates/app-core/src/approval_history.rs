//! Read-only projection of the shared agent journal. No transcripts, arguments,
//! observations or credentials are returned to the window or stored locally.
use crate::agent_link::AgentLink;
use serde_json::{json, Value};

fn project(goal: &Value) -> Vec<Value> {
    let Some(steps) = goal["steps"].as_array() else {
        return vec![];
    };
    let mut rows = Vec::new();
    for (i, step) in steps.iter().enumerate().rev() {
        if step["kind"] != "halt_confirm" {
            continue;
        }
        let Some(tool) = step["detail"]["tool"].as_str().filter(|t| !t.is_empty()) else {
            continue;
        };
        let result = match steps.get(i + 1) {
            Some(next) if next["detail"]["tool"] == tool => match next["kind"].as_str() {
                Some("declined") => "declined",
                Some("tool_ok") => "allowed",
                Some("tool_error") => "failed",
                _ => "unknown",
            },
            None if goal["status"] == "needs_confirmation" && goal["pending_tool"] == tool => {
                "pending"
            }
            _ => "unknown",
        };
        rows.push(
            json!({"tool":tool.chars().filter(|c| !c.is_control()).take(80).collect::<String>(),
            "result":result, "updated":goal["updated_at_ms"]}),
        );
    }
    rows
}

pub async fn recent(link: &AgentLink) -> Result<Value, String> {
    let list = link.call_action("goal_list", json!({"limit":12})).await?;
    let list: Value = serde_json::from_slice(&list).map_err(|_| "invalid goal list")?;
    let mut rows = Vec::new();
    let mut partial = false;
    for item in list["goals"]
        .as_array()
        .ok_or("missing goals")?
        .iter()
        .take(12)
    {
        let Some(id) = item["id"].as_str() else {
            partial = true;
            continue;
        };
        let detail = link
            .call_action("goal_get", json!({"id":id}))
            .await
            .ok()
            .and_then(|data| serde_json::from_slice::<Value>(&data).ok());
        if let Some(detail) = detail.filter(|d| d["goal"]["id"] == id) {
            rows.extend(project(&detail["goal"]));
        } else {
            partial = true;
        }
    }
    Ok(json!({"rows":rows,"partial":partial}))
}

/// the last thing the goal stopped to ask about: `{tool, params}`
async fn asked(link: &AgentLink, goal_id: &str) -> Result<Value, String> {
    let id = goal_id.split('#').next().unwrap_or_default();
    let data = link.call_action("goal_get", json!({ "id": id })).await?;
    let v: Value = serde_json::from_slice(&data).map_err(|_| "invalid goal")?;
    v["goal"]["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|s| s["kind"] == "halt_confirm")
        .map(|s| s["detail"].clone())
        .ok_or_else(|| "nothing waits for an answer".into())
}

/// the action the goal waits with
pub async fn pending_tool(link: &AgentLink, goal_id: &str) -> Result<String, String> {
    let asked = asked(link, goal_id).await?;
    let tool = asked["tool"].as_str().filter(|t| !t.is_empty());
    tool.map(str::to_string)
        .ok_or_else(|| "the goal does not name its action".into())
}

/// what waits for a yes in one goal, for the person who is to give it
pub async fn details(link: &AgentLink, goal_id: &str) -> Result<Value, String> {
    let asked = asked(link, goal_id).await?;
    let (tool, params) = (&asked["tool"], &asked["params"]);
    let name = named(link, tool.as_str().unwrap_or_default(), params).await;
    Ok(json!({"tool": tool, "params": params, "name": name}))
}

/// the read action that tells what an `id` is, by the first word of the action asked for
fn reader(tool: &str) -> Option<&'static str> {
    Some(match tool.split('_').next()? {
        "task" => "task_get",
        "note" => "note_get",
        "schedule" => "schedule_get",
        "rule" => "rule_get",
        "event" => "event_get",
        _ => return None,
    })
}

/// the title in what a reader answered: `{"found": true, "task": {"title": ..}}`
fn title_in(answer: &Value) -> Option<String> {
    let thing = answer.as_object()?.values().find(|v| v.is_object())?;
    ["title", "name", "body"]
        .iter()
        .filter_map(|k| thing[k].as_str())
        .find_map(|t| t.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(|t| t.chars().take(120).collect())
}

/// what the `id` in `params` is called: a bare number tells the person nothing
async fn named(link: &AgentLink, tool: &str, params: &Value) -> Option<String> {
    let id = params["id"].as_str().filter(|i| !i.is_empty())?;
    let ask = link.call_action(reader(tool)?, json!({ "id": id }));
    let data = tokio::time::timeout(std::time::Duration::from_secs(3), ask)
        .await
        .ok()?
        .ok()?;
    title_in(&serde_json::from_slice(&data).ok()?)
}

#[test]
fn an_id_gets_its_name() {
    assert_eq!(reader("task_delete"), Some("task_get"));
    assert_eq!(reader("fs_delete"), None);
    let task = json!({"found": true, "task": {"id": "4", "title": "Buy candles"}});
    assert_eq!(title_in(&task).as_deref(), Some("Buy candles"));
    let note = json!({"found": true, "note": {"title": "", "body": "\n Milk\nBread"}});
    assert_eq!(title_in(&note).as_deref(), Some("Milk"));
    assert_eq!(title_in(&json!({"found": false})), None);
}

#[test]
fn approval_is_bound_to_the_next_matching_tool_only() {
    let mut goal = json!({"status":"needs_confirmation","pending_tool":"send","steps":[
        {"kind":"halt_confirm","detail":{"tool":"read","params":"secret"}},
        {"kind":"tool_ok","detail":{"tool":"read"}},
        {"kind":"halt_confirm","detail":{"tool":"write"}},
        {"kind":"tool_ok","detail":{"tool":"other"}},
        {"kind":"halt_confirm","detail":{"tool":"send"}}
    ]});
    let rows = project(&goal);
    assert_eq!(rows[0]["result"], "pending");
    assert_eq!(rows[1]["result"], "unknown");
    assert_eq!(rows[2]["result"], "allowed");
    assert!(!json!(rows).to_string().contains("secret"));
    goal["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"declined","detail":{"tool":"send"}}));
    assert_eq!(project(&goal)[0]["result"], "declined");
}
