//! The pages «About me» and «Memory» of the settings: the app's answer
//! (`Response::Memory`) in words. No Slint in here.

use serde_json::Value;

use crate::i18n::{tr, trf};

#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    pub id: String,
    pub text: String,
    /// where it came from and when
    pub from: String,
    /// the conversation it was picked up in, or empty
    pub chat: String,
}

#[derive(Debug, Default)]
pub struct MemoryModel {
    data: Option<Value>,
    pub error: String,
    pub query: String,
}

impl MemoryModel {
    pub fn apply(&mut self, resp: &ipc_local::Response) {
        match resp {
            ipc_local::Response::Memory { data } => {
                self.data = Some(data.clone());
                self.error.clear();
            }
            ipc_local::Response::Error { message } => self.error = in_words(message),
            _ => {}
        }
    }

    pub fn loaded(&self) -> bool {
        self.data.is_some()
    }

    fn owner(&self, key: &str) -> &Value {
        self.data
            .as_ref()
            .map_or(&Value::Null, |d| &d["owner"][key])
    }

    pub fn name(&self) -> &str {
        self.owner("name").as_str().unwrap_or_default()
    }

    pub fn about(&self) -> &str {
        self.owner("about").as_str().unwrap_or_default()
    }

    pub fn remember(&self) -> bool {
        self.owner("remember") == true
    }

    fn all(&self) -> &[Value] {
        self.data
            .as_ref()
            .and_then(|d| d["facts"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    pub fn total(&self) -> usize {
        self.all().len()
    }

    /// what the search leaves, newest first
    pub fn facts(&self, now_ms: i64) -> Vec<Fact> {
        let q = self.query.trim().to_lowercase();
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        self.all()
            .iter()
            .filter(|f| q.is_empty() || text(&f["text"]).to_lowercase().contains(&q))
            .map(|f| {
                let secs = (now_ms - f["ts"].as_i64().unwrap_or(now_ms)).max(0) / 1000;
                let when = crate::i18n::ago(secs as u64);
                let from = match f["by"].as_str() {
                    Some("user") => trf("You wrote it, {}", &[&when]),
                    Some("asked") => trf("You asked to remember it, {}", &[&when]),
                    _ => trf("From a conversation, {}", &[&when]),
                };
                Fact {
                    id: text(&f["id"]),
                    text: text(&f["text"]),
                    from,
                    chat: text(&f["session_id"]),
                }
            })
            .collect()
    }
}

fn in_words(message: &str) -> String {
    if message.contains("agent_too_old") || message.contains("unknown action") {
        return tr("The agent plugin is too old for this. Update it in the Store.");
    }
    if message.contains("at most 512 characters") {
        return tr("Too long: keep one fact within 512 characters.");
    }
    if message.contains("the memory is full") {
        return tr("The memory is full. Delete something first.");
    }
    trf("The assistant did not answer: {}", &[&message])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ipc_local::Response;
    use serde_json::json;

    fn model() -> MemoryModel {
        let mut m = MemoryModel::default();
        m.apply(&Response::Memory {
            data: json!({
                "owner": {"name": "Ann", "about": "", "remember": true},
                "facts": [
                    {"id": "f2", "text": "Has a cat", "ts": 940_000, "by": "chat", "session_id": "S1"},
                    {"id": "f1", "text": "Lives in Tashkent", "ts": 0, "by": "user", "session_id": null},
                ]
            }),
        });
        m
    }

    #[test]
    fn facts_say_where_they_came_from() {
        let mut m = model();
        assert_eq!((m.name(), m.remember(), m.total()), ("Ann", true, 2));
        let f = m.facts(1_000_000);
        assert_eq!(f[0].from, "From a conversation, 1 min ago");
        assert_eq!(f[0].chat, "S1");
        assert_eq!(f[1].from, "You wrote it, 16 min ago");
        assert_eq!(f[1].chat, "");
        m.query = " TASH ".into();
        assert_eq!(m.facts(0).len(), 1);
        assert_eq!(m.total(), 2);
    }

    #[test]
    fn a_failure_keeps_what_was_shown() {
        let mut m = model();
        m.apply(&Response::Error {
            message: "agent_too_old".into(),
        });
        assert!(m.error.contains("Store"), "{}", m.error);
        assert_eq!(m.total(), 2);
        m.apply(&Response::Memory { data: json!({}) });
        assert_eq!((m.error.as_str(), m.total(), m.name()), ("", 0, ""));
    }
}
