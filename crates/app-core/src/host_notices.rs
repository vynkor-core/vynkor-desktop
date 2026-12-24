//! client role: what the host showed as a notification (a reminder, a finished
//! task) is shown on this computer too. The host's `notify` plugin keeps a feed;
//! we ask for what is new and remember where we stopped.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;
use tracing::warn;
use vynkor::bridge::BridgeStatus;

use crate::agent_link::AgentLink;
use crate::history::sync::Notifier;

/// a reminder this late is still in time
const EVERY: Duration = Duration::from_secs(15);
/// an old host has no feed: ask rarely
const RETRY: Duration = Duration::from_secs(120);
/// after a night offline: the last few, and how many more there were
const MAX_SHOWN: usize = 3;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    /// another host has another feed
    host: String,
    cursor: String,
}

pub struct HostNotices {
    /// how often to ask
    pub every: Duration,
    file: PathBuf,
    place: Place,
}

impl HostNotices {
    /// `file` remembers the place over restarts
    pub fn open(file: PathBuf, host: &str) -> HostNotices {
        let place = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Place>(&b).ok())
            .filter(|p| p.host == host)
            .unwrap_or_else(|| Place {
                host: host.to_string(),
                cursor: String::new(),
            });
        HostNotices {
            every: EVERY,
            file,
            place,
        }
    }

    /// what to show for one answer of the feed. The place is saved first: a
    /// notification lost in a crash is better than the same one at every start.
    pub fn take(&mut self, reply: &Value) -> Result<Vec<(String, String)>, String> {
        let cursor = reply["cursor"].as_str().ok_or("a feed without a cursor")?;
        if cursor == self.place.cursor {
            return Ok(vec![]);
        }
        self.place.cursor = cursor.to_string();
        let bytes = serde_json::to_vec(&self.place).map_err(|e| e.to_string())?;
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(&self.file, bytes).map_err(|e| format!("{}: {e}", self.file.display()))?;

        let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
        let mut all: Vec<(String, String)> = reply["notifications"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| (text(&n["title"]), text(&n["message"])))
            .filter(|(title, body)| !(title.is_empty() && body.is_empty()))
            .map(|(title, body)| match title.is_empty() {
                true => ("Vynkor".to_string(), body),
                false => (title, body),
            })
            .collect();
        let older = all.len().saturating_sub(MAX_SHOWN);
        all.drain(..older);
        let older = older as u64 + reply["more"].as_u64().unwrap_or(0);
        if older > 0 {
            let earlier = format!("{older} earlier notifications are on the host");
            all.insert(0, ("Vynkor".into(), earlier));
        }
        Ok(all)
    }

    pub async fn run(
        mut self,
        link: AgentLink,
        mut bridge: watch::Receiver<BridgeStatus>,
        show: Notifier,
    ) {
        let mut warned = false;
        loop {
            let up = bridge.wait_for(|s| matches!(s, BridgeStatus::Connected { .. }));
            if up.await.is_err() {
                return;
            }
            let wait = match self.ask(&link).await {
                Ok(notices) => {
                    warned = false;
                    for (title, body) in &notices {
                        show(title, body);
                    }
                    self.every
                }
                Err(e) => {
                    if !std::mem::replace(&mut warned, true) {
                        warn!(error = %e, "no notifications from the host");
                    }
                    RETRY
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    async fn ask(&mut self, link: &AgentLink) -> Result<Vec<(String, String)>, String> {
        let after = json!({ "after": self.place.cursor });
        let reply = link.call_action("notify_feed", after).await?;
        self.take(&serde_json::from_slice(&reply).map_err(|e| e.to_string())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(title: &str, message: &str) -> Value {
        json!({"id": "1-1", "created_at_ms": 1, "title": title, "message": message})
    }

    #[test]
    fn each_is_shown_once_and_the_place_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop/host-notices.json");
        let mut n = HostNotices::open(file.clone(), "home");
        assert_eq!(n.place.cursor, "");
        let first = json!({"cursor": "5-1", "more": 0, "notifications": []});
        assert!(n.take(&first).unwrap().is_empty());
        let reply = json!({"cursor": "9-3", "more": 0,
            "notifications": [note("Reminder", "Tea"), note("", "Bare"), note(" ", "")]});
        assert_eq!(
            n.take(&reply).unwrap(),
            [
                ("Reminder".to_string(), "Tea".to_string()),
                ("Vynkor".to_string(), "Bare".to_string())
            ]
        );
        // the same answer again, also after a restart
        assert!(n.take(&reply).unwrap().is_empty());
        let mut n = HostNotices::open(file.clone(), "home");
        assert_eq!(n.place.cursor, "9-3");
        assert!(n.take(&reply).unwrap().is_empty());
        // another host starts from its own place
        assert_eq!(HostNotices::open(file, "office").place.cursor, "");
    }

    #[test]
    fn many_at_once_are_folded() {
        let dir = tempfile::tempdir().unwrap();
        let mut n = HostNotices::open(dir.path().join("p.json"), "home");
        let list: Vec<Value> = (0..5).map(|i| note("T", &i.to_string())).collect();
        let shown = n
            .take(&json!({"cursor": "9-9", "more": 4, "notifications": list}))
            .unwrap();
        assert_eq!(shown[0].1, "6 earlier notifications are on the host");
        let rest: Vec<_> = shown[1..].iter().map(|(_, b)| b.as_str()).collect();
        assert_eq!(rest, ["2", "3", "4"]);
        assert!(n.take(&json!({"notifications": []})).is_err());
    }
}
