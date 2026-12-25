//! the chats screen as plain data: no Slint in here.

use std::collections::HashMap;

use serde_json::Value;

use crate::i18n::{tr, trf};

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub id: String,
    pub title: String,
    pub kind: String,
    /// epoch seconds or milliseconds; 0 when unknown
    pub last_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Role {
    User,
    Agent,
    Pending,
    Confirm { goal_id: String, tool: String },
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    pub role: Role,
    pub text: String,
}

/// what a turn came to
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Answer(String),
    NeedsConfirmation {
        goal_id: String,
        tool: String,
    },
    Declined,
    /// stopped with the Stop button
    Cancelled,
    Failed(String),
}

#[derive(Debug, Default)]
pub struct ChatsModel {
    pub list: Vec<ChatRow>,
    pub next_before: Option<String>,
    pub open: Option<String>,
    pub composing_new: bool,
    /// title of the open chat as last seen (the list may not hold it, e.g. while searching)
    pub open_title: String,
    /// the name a new chat gets with its first message
    pub new_title: Option<String>,
    pub offline: bool,
    pub query: String,
    /// the text to put back in the input after a send that never left
    pub draft: String,
    history: Vec<Bubble>,
    tails: HashMap<Option<String>, Vec<Bubble>>,
    saved_list: Option<(Vec<ChatRow>, Option<String>)>,
}

/// Always keep the exact action visible alongside a translated label.
pub fn approval_label(tool: &str) -> String {
    match crate::access::known_label(tool) {
        Some(label) => format!("{label} ({tool})"),
        None => tool.to_owned(),
    }
}

impl Outcome {
    /// reads a `Response::Turn`; anything else is a failure
    pub fn from_response(r: &ipc_local::Response) -> Outcome {
        use ipc_local::Response;
        match r {
            Response::Turn {
                outcome,
                text,
                goal_id,
                ..
            } => match outcome.as_str() {
                "answer" => Outcome::Answer(text.clone()),
                "needs_confirmation"
                    if text.trim().is_empty()
                        || goal_id.as_deref().is_none_or(|id| id.trim().is_empty()) =>
                {
                    Outcome::Failed(tr("Incomplete agent request"))
                }
                "needs_confirmation" => Outcome::NeedsConfirmation {
                    goal_id: goal_id.clone().unwrap_or_default(),
                    tool: text.clone(),
                },
                "declined" => Outcome::Declined,
                "cancelled" => Outcome::Cancelled,
                _ => Outcome::Failed(text.clone()),
            },
            Response::Error { message } => Outcome::Failed(message.clone()),
            _ => Outcome::Failed("unexpected reply".into()),
        }
    }
}

/// the turn never reached the agent, so the text can be sent again
fn never_sent(msg: &str) -> bool {
    msg.starts_with("host not connected")
        || msg.starts_with("kernel link")
        || msg.starts_with("app is not running")
}

fn rows_of(data: &Value) -> Vec<ChatRow> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    data["sessions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| r["id"].as_str().is_some_and(|i| !i.is_empty()))
                .map(|r| ChatRow {
                    id: s(&r["id"]),
                    title: s(&r["title"]),
                    kind: s(&r["kind"]),
                    last_at: r["last_at"].as_i64().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// the second line of a list row: what kind of conversation it was
pub fn kind_label(r: &ChatRow) -> String {
    match r.kind.as_str() {
        "voice" => tr("Voice conversation"),
        "chat" => tr("Text chat"),
        _ => String::new(),
    }
}

/// epoch seconds or milliseconds to local time; `None` when unknown
fn local(at: i64) -> Option<chrono::DateTime<chrono::Local>> {
    if at <= 0 {
        return None;
    }
    let secs = if at > 100_000_000_000 { at / 1000 } else { at };
    chrono::DateTime::from_timestamp(secs, 0).map(|t| t.with_timezone(&chrono::Local))
}

/// how many calendar days `at` is before `now`
fn days_ago(at: &chrono::DateTime<chrono::Local>, now: i64) -> Option<i64> {
    let now = local(now)?;
    Some((now.date_naive() - at.date_naive()).num_days())
}

/// the list's group heading: Today, Yesterday, This week (the last 7 days), Earlier
pub fn day_group(at: i64, now: i64) -> String {
    tr(match local(at).and_then(|t| days_ago(&t, now)) {
        Some(..=0) => "Today",
        Some(1) => "Yesterday",
        Some(2..=6) => "This week",
        _ => "Earlier",
    })
}

const RU_DAYS: [&str; 7] = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];
const RU_MONTHS: [&str; 12] = [
    "янв", "фев", "мар", "апр", "мая", "июн", "июл", "авг", "сен", "окт", "ноя", "дек",
];

/// the time on a row: `09:05` today, `Yesterday`, a weekday this week, else `16 Nov`
pub fn short_time(at: i64, now: i64) -> String {
    let Some(t) = local(at) else {
        return String::new();
    };
    match days_ago(&t, now) {
        Some(..=0) => t.format("%H:%M").to_string(),
        Some(1) => tr("Yesterday"),
        Some(2..=6) if crate::i18n::current() == crate::i18n::Lang::Ru => {
            use chrono::Datelike;
            RU_DAYS[t.weekday().num_days_from_monday() as usize].to_string()
        }
        Some(2..=6) => t.format("%a").to_string(),
        _ if crate::i18n::current() == crate::i18n::Lang::Ru => {
            use chrono::Datelike;
            format!("{} {}", t.day(), RU_MONTHS[t.month0() as usize])
        }
        _ => t.format("%-d %b").to_string(),
    }
}

impl ChatsModel {
    /// `append`: a "Load more" page, else the list starts over
    pub fn apply_list(&mut self, data: &Value, offline: bool, append: bool) {
        self.offline = offline;
        let rows = rows_of(data);
        if append {
            self.list.extend(rows);
        } else {
            self.list = rows;
        }
        self.next_before = data["next_before"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }

    pub fn open_chat(&mut self, id: &str) {
        self.open = Some(id.to_string());
        self.composing_new = false;
        self.new_title = None;
        self.history.clear();
        self.open_title = self
            .list
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.title.clone())
            .unwrap_or_default();
    }

    pub fn new_chat(&mut self) {
        self.open = None;
        self.composing_new = true;
        self.new_title = None;
        self.open_title.clear();
        self.history.clear();
        self.tails.remove(&None);
    }

    /// the chat `id`, or a new one that will be called `title`
    pub fn open_named(&mut self, title: &str, id: Option<&str>) {
        match id {
            Some(id) if self.open.as_deref() == Some(id) => {}
            Some(id) => self.open_chat(id),
            // its first message is on the way: it has no id yet
            None if self.composing_new && self.new_title.as_deref() == Some(title) => {}
            None => {
                self.new_chat();
                self.new_title = Some(title.to_string());
            }
        }
        self.open_title = title.to_string();
    }

    /// the stored turns of the open chat; an answer for another chat is dropped
    pub fn apply_show(&mut self, data: &Value, offline: bool) {
        let id = data["session"]["id"].as_str();
        if id.is_none() || id != self.open.as_deref() {
            return;
        }
        self.offline = offline;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let title = text(&data["session"]["title"]);
        if !title.is_empty() {
            self.open_title = title;
        }
        self.history.clear();
        for t in data["turns"].as_array().into_iter().flatten() {
            let user = text(&t["user_text"]);
            if !user.is_empty() {
                self.history.push(Bubble {
                    role: Role::User,
                    text: user,
                });
            }
            let answer = text(&t["answer_text"]);
            match t["status"].as_str() {
                Some("ok") | None => {
                    if !answer.is_empty() {
                        self.history.push(Bubble {
                            role: Role::Agent,
                            text: answer,
                        });
                    }
                }
                Some("cancelled") => self.history.push(Bubble {
                    role: Role::Error,
                    text: tr("Cancelled"),
                }),
                Some(_) => self.history.push(Bubble {
                    role: Role::Error,
                    text: if answer.is_empty() {
                        tr("Failed")
                    } else {
                        answer
                    },
                }),
            }
        }
        // what the stored turns now cover is dropped from the local tail, unless the
        // agent is still working on it
        if let Some(tail) = self.tails.get_mut(&self.open) {
            let working = tail
                .iter()
                .any(|b| matches!(b.role, Role::Pending | Role::Confirm { .. }));
            if !working {
                tail.retain(|b| b.role == Role::Error);
            }
        }
    }

    /// search hits replace the list (one row per chat) until `clear_search`
    pub fn apply_search(&mut self, query: &str, data: &Value, offline: bool) {
        self.offline = offline;
        if self.saved_list.is_none() {
            self.saved_list = Some((std::mem::take(&mut self.list), self.next_before.take()));
        }
        self.query = query.to_string();
        self.next_before = None;
        self.list.clear();
        for h in data["hits"].as_array().into_iter().flatten() {
            let Some(id) = h["session_id"].as_str().filter(|i| !i.is_empty()) else {
                continue;
            };
            if self.list.iter().any(|r| r.id == id) {
                continue;
            }
            self.list.push(ChatRow {
                id: id.to_string(),
                title: h["snippet"].as_str().unwrap_or_default().to_string(),
                kind: String::new(),
                last_at: h["at"].as_i64().unwrap_or(0),
            });
        }
    }

    pub fn clear_search(&mut self) {
        self.query.clear();
        if let Some((list, next)) = self.saved_list.take() {
            self.list = list;
            self.next_before = next;
        }
    }

    /// the user's message and a "Thinking" bubble go into the chat's tail
    pub fn begin_send(&mut self, session: Option<String>, text: &str) {
        if session.is_none() {
            self.composing_new = true;
        }
        let tail = self.tails.entry(session).or_default();
        tail.push(Bubble {
            role: Role::User,
            text: text.to_string(),
        });
        tail.push(Bubble {
            role: Role::Pending,
            text: String::new(),
        });
    }

    /// Keep the displayed request stable even when another chat needs a decision.
    pub fn approval(&self, displayed: &str) -> Option<(&str, &str, &str)> {
        let mut next = None;
        for tail in self.tails.values() {
            let mut prompt = "";
            for bubble in tail {
                match &bubble.role {
                    Role::User => prompt = &bubble.text,
                    Role::Confirm { goal_id, tool } if !goal_id.is_empty() => {
                        let item = (goal_id.as_str(), tool.as_str(), prompt);
                        if goal_id == displayed {
                            return Some(item);
                        }
                        next.get_or_insert(item);
                    }
                    _ => {}
                }
            }
        }
        next
    }

    /// Consume exactly this goal and step, even if the user changed screens.
    pub fn take_approval(&mut self, goal_id: &str) -> Option<Option<String>> {
        if goal_id.is_empty() {
            return None;
        }
        let session = self.tails.iter().find_map(|(session, tail)| {
            tail.iter()
                .any(|b| matches!(&b.role, Role::Confirm { goal_id: g, .. } if g == goal_id))
                .then(|| session.clone())
        })?;
        self.begin_resume(session.clone(), goal_id);
        Some(session)
    }

    /// a confirmation card was answered: it turns into "Thinking"
    pub fn begin_resume(&mut self, session: Option<String>, goal_id: &str) {
        let Some(tail) = self.tails.get_mut(&session) else {
            return;
        };
        for b in tail.iter_mut() {
            if matches!(&b.role, Role::Confirm { goal_id: g, .. } if g == goal_id) {
                *b = Bubble {
                    role: Role::Pending,
                    text: String::new(),
                };
            }
        }
    }

    /// the turn started in `session` ended; the result goes into the chat it was sent
    /// to (`new_session` for a new chat), not the one that is open now
    pub fn finish_send(
        &mut self,
        session: Option<String>,
        text: &str,
        outcome: Outcome,
        new_session: Option<String>,
    ) {
        let mut tail = self.tails.remove(&session).unwrap_or_default();
        tail.retain(|b| b.role != Role::Pending);
        let mut push = |role, text: String| tail.push(Bubble { role, text });
        match outcome {
            Outcome::Answer(t) => push(Role::Agent, t),
            Outcome::NeedsConfirmation { goal_id, tool } => {
                push(Role::Confirm { goal_id, tool }, String::new());
            }
            Outcome::Declined => push(Role::Agent, tr("Declined")),
            Outcome::Cancelled => push(Role::Agent, tr("Stopped")),
            Outcome::Failed(msg) if !text.is_empty() && never_sent(&msg) => {
                // the message did not leave: back to the input, no bubble for it
                if let Some(i) = tail.iter().rposition(|b| b.role == Role::User) {
                    tail.remove(i);
                }
                self.draft = text.to_string();
                let shown = if msg.starts_with("host not connected") {
                    tr("Not sent: host not connected")
                } else {
                    trf("Not sent: {}", &[&msg])
                };
                tail.push(Bubble {
                    role: Role::Error,
                    text: shown,
                });
            }
            Outcome::Failed(msg) => push(Role::Error, msg),
        }
        let target = new_session.or(session.clone());
        if session.is_none() && target.is_some() && self.open.is_none() && self.composing_new {
            self.open = target.clone();
            self.composing_new = false;
            self.new_title = None;
            self.history.clear();
        }
        self.tails.entry(target).or_default().extend(tail);
    }

    pub fn apply_delete(&mut self, id: &str) {
        self.list.retain(|r| r.id != id);
        if let Some((list, _)) = self.saved_list.as_mut() {
            list.retain(|r| r.id != id);
        }
        self.tails.remove(&Some(id.to_string()));
        if self.open.as_deref() == Some(id) {
            self.open = None;
            self.composing_new = false;
            self.history.clear();
        }
    }

    /// bubbles of the open chat: stored turns, then what happened since
    /// the open chat waits for the agent: the send button turns into Stop
    pub fn turn_running(&self) -> bool {
        self.bubbles().iter().any(|b| b.role == Role::Pending)
    }

    pub fn bubbles(&self) -> Vec<Bubble> {
        if self.open.is_some() || self.composing_new {
            self.bubbles_of(self.open.as_deref())
        } else {
            Vec::new()
        }
    }

    pub fn bubbles_of(&self, session: Option<&str>) -> Vec<Bubble> {
        let mut out = if session.is_some() && session == self.open.as_deref() {
            self.history.clone()
        } else {
            Vec::new()
        };
        if let Some(t) = self.tails.get(&session.map(str::to_string)) {
            out.extend(t.iter().cloned());
        }
        out
    }
}

#[cfg(test)]
mod tests {

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        use chrono::TimeZone;
        chrono::Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap()
            .timestamp()
    }

    #[test]
    fn kind_labels() {
        let row = |kind: &str| ChatRow {
            id: "x".into(),
            title: String::new(),
            kind: kind.into(),
            last_at: 0,
        };
        assert_eq!(kind_label(&row("voice")), "Voice conversation");
        assert_eq!(kind_label(&row("chat")), "Text chat");
        assert_eq!(kind_label(&row("")), "");
    }

    #[test]
    fn day_groups() {
        // a Wednesday
        let now = at(2026, 12, 9, 15, 0);
        assert_eq!(day_group(at(2026, 12, 9, 9, 5), now), "Today");
        assert_eq!(day_group(at(2026, 12, 8, 23, 59), now), "Yesterday");
        assert_eq!(day_group(at(2026, 12, 7, 10, 0), now), "This week");
        assert_eq!(day_group(at(2026, 12, 2, 10, 0), now), "Earlier");
        assert_eq!(day_group(0, now), "Earlier");
        // milliseconds work too
        assert_eq!(day_group(at(2026, 12, 9, 9, 5) * 1000, now), "Today");
    }

    #[test]
    fn short_times() {
        let now = at(2026, 12, 9, 15, 0);
        assert_eq!(short_time(at(2026, 12, 9, 9, 5), now), "09:05");
        assert_eq!(short_time(at(2026, 12, 8, 9, 5), now), "Yesterday");
        assert_eq!(short_time(at(2026, 12, 7, 9, 5), now), "Mon");
        assert_eq!(short_time(at(2026, 11, 16, 9, 5), now), "16 Nov");
        assert_eq!(short_time(0, now), "");
    }

    use super::*;
    use serde_json::json;

    fn list_data() -> Value {
        json!({"sessions": [
            {"id": "A", "title": "Alpha", "kind": "chat", "last_at": 1700000000, "turns": 2},
            {"id": "B", "title": "Beta", "kind": "voice", "last_at": 1700000100, "turns": 1}
        ], "next_before": null})
    }

    fn show_data(id: &str, user: &str, agent: &str) -> Value {
        json!({"session": {"id": id, "title": "t", "kind": "chat"},
               "turns": [{"at": 1, "user_text": user, "answer_text": agent, "status": "ok"}]})
    }

    fn texts(b: &[Bubble]) -> Vec<String> {
        b.iter().map(|b| b.text.clone()).collect()
    }

    #[test]
    fn list_and_show_parse() {
        let mut m = ChatsModel::default();
        m.apply_list(&list_data(), false, false);
        assert_eq!(m.list.len(), 2);
        assert_eq!(m.list[0].title, "Alpha");
        m.open_chat("A");
        m.apply_show(&show_data("A", "hi", "hello"), false);
        assert_eq!(texts(&m.bubbles()), vec!["hi", "hello"]);
        // a late answer for a chat that is no longer open is dropped
        m.open_chat("B");
        m.apply_show(&show_data("A", "old", "old"), false);
        assert!(m.bubbles().is_empty());
    }

    #[test]
    fn stop_shows_while_pending_and_cancel_says_stopped() {
        let mut m = ChatsModel::default();
        m.apply_list(&list_data(), false, false);
        m.open_chat("A");
        assert!(!m.turn_running());
        m.begin_send(Some("A".into()), "long question");
        assert!(m.turn_running());
        // another chat is not busy
        m.open_chat("B");
        assert!(!m.turn_running());
        m.open_chat("A");
        let resp = ipc_local::Response::Turn {
            outcome: "cancelled".into(),
            text: String::new(),
            goal_id: None,
            session_id: Some("A".into()),
        };
        let out = Outcome::from_response(&resp);
        assert_eq!(out, Outcome::Cancelled);
        m.finish_send(Some("A".into()), "long question", out, Some("A".into()));
        assert!(!m.turn_running());
        let b = m.bubbles();
        assert_eq!(texts(&b), vec!["long question", "Stopped"]);
    }

    #[test]
    fn reply_lands_in_its_own_chat_after_switch() {
        let mut m = ChatsModel::default();
        m.apply_list(&list_data(), false, false);
        m.open_chat("A");
        m.begin_send(Some("A".into()), "question");
        assert!(matches!(m.bubbles().last().unwrap().role, Role::Pending));
        // the user moves on while the agent thinks
        m.open_chat("B");
        assert!(m.bubbles().is_empty());
        m.finish_send(
            Some("A".into()),
            "question",
            Outcome::Answer("answer".into()),
            Some("A".into()),
        );
        assert!(m.bubbles().is_empty(), "B must not get A's answer");
        m.open_chat("A");
        assert_eq!(texts(&m.bubbles()), vec!["question", "answer"]);
    }

    #[test]
    fn new_chat_adopts_returned_session() {
        let mut m = ChatsModel::default();
        m.new_chat();
        assert!(m.composing_new && m.open.is_none());
        m.begin_send(None, "first");
        m.finish_send(
            None,
            "first",
            Outcome::Answer("reply".into()),
            Some("N1".into()),
        );
        assert_eq!(m.open.as_deref(), Some("N1"));
        assert!(!m.composing_new);
        assert_eq!(texts(&m.bubbles()), vec!["first", "reply"]);
    }

    #[test]
    fn offline_send_keeps_draft_and_shows_error() {
        let mut m = ChatsModel::default();
        m.open_chat("A");
        m.begin_send(Some("A".into()), "keep me");
        m.finish_send(
            Some("A".into()),
            "keep me",
            Outcome::Failed("host not connected: Down".into()),
            None,
        );
        assert_eq!(m.draft, "keep me");
        let b = m.bubbles();
        assert_eq!(
            b.len(),
            1,
            "no user bubble for a message that never left: {b:?}"
        );
        assert_eq!(b[0].role, Role::Error);
        assert_eq!(b[0].text, "Not sent: host not connected");
    }

    #[test]
    fn delete_open_chat_returns_to_list() {
        let mut m = ChatsModel::default();
        m.apply_list(&list_data(), false, false);
        m.open_chat("A");
        m.apply_show(&show_data("A", "x", "y"), false);
        m.apply_delete("A");
        assert!(m.open.is_none() && !m.composing_new);
        assert!(m.bubbles().is_empty());
        assert_eq!(m.list.len(), 1);
        assert_eq!(m.list[0].id, "B");
        // deleting another chat leaves the open one alone
        m.open_chat("B");
        m.apply_delete("zzz");
        assert_eq!(m.open.as_deref(), Some("B"));
    }

    #[test]
    fn a_widgets_chat_is_made_once_and_keeps_its_name() {
        let mut m = ChatsModel::default();
        m.open_named("Tasks", None);
        assert_eq!((m.open.as_deref(), m.open_title.as_str()), (None, "Tasks"));
        m.begin_send(None, "What is left?");
        // pressed again before the answer: the message stays
        m.open_named("Tasks", None);
        assert_eq!(m.new_title.as_deref(), Some("Tasks"));
        assert_eq!(m.bubbles().len(), 2);
        m.finish_send(
            None,
            "What is left?",
            Outcome::Answer("Two".into()),
            Some("S".into()),
        );
        assert_eq!(
            (m.open.as_deref(), m.new_title.as_deref()),
            (Some("S"), None)
        );
        assert_eq!(m.open_title, "Tasks");
        m.new_chat();
        assert_eq!(m.open_title, "");
        m.open_named("Tasks", Some("S"));
        assert_eq!(m.open.as_deref(), Some("S"));
    }

    #[test]
    fn approval_stays_with_its_chat_and_cannot_be_answered_twice() {
        let mut m = ChatsModel::default();
        for id in ["A", "B"] {
            let session = Some(id.to_string());
            m.begin_send(session.clone(), id);
            m.finish_send(
                session,
                id,
                Outcome::NeedsConfirmation {
                    goal_id: format!("{id}#2"),
                    tool: "note_save".into(),
                },
                None,
            );
        }
        m.open = Some("B".into());
        assert_eq!(m.approval("A#2"), Some(("A#2", "note_save", "A")));
        assert_eq!(m.take_approval("A#1"), None);
        assert_eq!(m.take_approval("A#2"), Some(Some("A".into())));
        assert_eq!(m.take_approval("A#2"), None);
        assert_eq!(m.approval(""), Some(("B#2", "note_save", "B")));
    }

    #[test]
    fn needs_confirmation_becomes_confirm_bubble() {
        let mut m = ChatsModel::default();
        m.open_chat("A");
        m.begin_send(Some("A".into()), "launch it");
        m.finish_send(
            Some("A".into()),
            "launch it",
            Outcome::NeedsConfirmation {
                goal_id: "g9".into(),
                tool: "launcher.launch_app".into(),
            },
            Some("A".into()),
        );
        let last = m.bubbles().pop().unwrap();
        assert_eq!(
            last.role,
            Role::Confirm {
                goal_id: "g9".into(),
                tool: "launcher.launch_app".into()
            }
        );
        // allowing it: the card becomes "Thinking", the answer follows
        m.begin_resume(Some("A".into()), "g9");
        assert!(matches!(m.bubbles().last().unwrap().role, Role::Pending));
        m.finish_send(
            Some("A".into()),
            "",
            Outcome::Answer("launched".into()),
            None,
        );
        let b = m.bubbles();
        assert_eq!(b.last().unwrap().text, "launched");
        assert!(!b
            .iter()
            .any(|b| matches!(b.role, Role::Pending | Role::Confirm { .. })));
    }

    #[test]
    fn search_replaces_list_and_clear_restores() {
        let mut m = ChatsModel::default();
        m.apply_list(&list_data(), false, false);
        m.apply_search(
            "bet",
            &json!({"hits": [{"session_id": "B", "at": 1700000100, "snippet": "the beta one"},
                              {"session_id": "B", "at": 1700000200, "snippet": "again beta"}]}),
            false,
        );
        assert_eq!(m.query, "bet");
        assert_eq!(m.list.len(), 1, "one row per chat");
        assert_eq!(m.list[0].id, "B");
        m.clear_search();
        assert_eq!(m.query, "");
        assert_eq!(m.list.len(), 2);
    }

    #[test]
    fn load_more_appends() {
        let mut m = ChatsModel::default();
        m.apply_list(
            &json!({"sessions": [{"id": "A", "title": "a"}], "next_before": "A"}),
            false,
            false,
        );
        assert_eq!(m.next_before.as_deref(), Some("A"));
        m.apply_list(
            &json!({"sessions": [{"id": "C", "title": "c"}], "next_before": null}),
            false,
            true,
        );
        assert_eq!(m.list.len(), 2);
        assert!(m.next_before.is_none());
    }
}
