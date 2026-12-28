//! What the assistant remembers and what the person told about themselves. Both
//! live in the `agent` plugin; the window reads and changes them through here.

use std::time::Duration;

use ipc_local::Request;
use serde_json::{json, Value};

use crate::agent_link::AgentLink;

/// a new fact is also put into the search index, which may have to load first
const WAIT: Duration = Duration::from_secs(40);

/// the agent's action for a request; None: it only reads
fn change(req: &Request) -> Option<(&'static str, Value)> {
    Some(match req {
        Request::MemoryAdd { text } => ("memory_add", json!({ "text": text })),
        Request::MemoryEdit { id, text } => ("memory_edit", json!({"id": id, "text": text})),
        Request::MemoryRemove { id } => ("memory_remove", json!({ "id": id })),
        Request::MemoryClear => ("memory_clear", json!({})),
        Request::OwnerSet {
            name,
            about,
            remember,
        } => {
            let mut p = json!({});
            if let Some(n) = name {
                p["name"] = n.as_str().into();
            }
            if let Some(a) = about {
                p["about"] = a.as_str().into();
            }
            if let Some(r) = remember {
                p["remember"] = (*r).into();
            }
            ("owner_set", p)
        }
        _ => return None,
    })
}

/// do what was asked, then say how things are now
pub async fn handle(link: &AgentLink, req: &Request) -> Result<Value, String> {
    let work = async {
        if let Some((action, params)) = change(req) {
            link.call_action(action, params).await?;
        }
        let raw = link.call_action("memory_list", json!({})).await?;
        let data: Value =
            serde_json::from_slice(&raw).map_err(|e| format!("unreadable memory: {e}"))?;
        // an agent before 0.1.15 lists ids only
        if !data["owner"].is_object() {
            return Err("agent_too_old".to_string());
        }
        Ok(data)
    };
    tokio::time::timeout(WAIT, work)
        .await
        .unwrap_or_else(|_| Err("the assistant did not answer in time".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_given_goes_to_the_agent() {
        let req = Request::OwnerSet {
            name: Some(String::new()),
            about: None,
            remember: Some(false),
        };
        assert_eq!(
            change(&req),
            Some(("owner_set", json!({"name": "", "remember": false})))
        );
        assert_eq!(change(&Request::MemoryGet), None);
    }
}
