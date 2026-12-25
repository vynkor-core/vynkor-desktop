//! what `ctl history` reads: straight from the host's `chats` in the host
//! role, from the local copy (refreshed first) in the client role.

use std::sync::Arc;
use std::time::Duration;

use ipc_local::{Request, Response};
use rusqlite::params;
use serde_json::{json, Value};

use super::store::HistoryStore;
use super::sync::SyncHandle;
use crate::agent_link::AgentLink;

/// how long a read waits for the host before falling back to the copy
const BUDGET: Duration = Duration::from_secs(2);
const DELETE_BUDGET: Duration = Duration::from_secs(10);
/// reading the review (an unreachable host fails at once)
const REVIEW_BUDGET: Duration = Duration::from_secs(10);
/// carrying it out deletes and summarizes, which can take a while
const APPLY_BUDGET: Duration = Duration::from_secs(60);

/// the limits `chats` enforces; the copy applies the same ones
const LIST_MAX: u32 = 200;
const SHOW_MAX: u32 = 1000;
const SEARCH_MAX: u32 = 200;

pub enum Source {
    Host(AgentLink),
    Copy {
        store: Arc<HistoryStore>,
        sync: SyncHandle,
        link: AgentLink,
    },
}

fn error(message: impl Into<String>) -> Response {
    Response::Error {
        message: message.into(),
    }
}

fn history(offline: bool, data: Value) -> Response {
    Response::History { offline, data }
}

impl Source {
    /// answers one `Request::History*`; anything else is an error
    pub async fn handle(&self, req: &Request) -> Response {
        if let Request::ChatFind { title } = req {
            return self.find(title).await;
        }
        self.ask(req).await
    }

    /// the newest typed chat named `title`: `{id}`, null when there is none
    async fn find(&self, title: &str) -> Response {
        let mut before = None;
        loop {
            let page = Request::HistoryList {
                limit: LIST_MAX,
                kind: Some("chat".into()),
                before,
            };
            let (offline, data) = match self.ask(&page).await {
                Response::History { offline, data } => (offline, data),
                other => return other,
            };
            let id = titled(&data, title);
            before = data["next_before"].as_str().map(str::to_string);
            if id.is_some() || before.is_none() {
                return history(offline, json!({ "id": id }));
            }
        }
    }

    async fn ask(&self, req: &Request) -> Response {
        match self {
            Source::Host(link) => host_side(link, req).await,
            Source::Copy { store, sync, link } => client_side(store, sync, link, req).await,
        }
    }
}

fn titled(page: &Value, title: &str) -> Option<String> {
    let name = |t: &str| t.trim().to_lowercase();
    page["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["title"].as_str().is_some_and(|t| name(t) == name(title)))?["id"]
        .as_str()
        .map(str::to_string)
}

#[test]
fn a_chat_is_found_by_its_name() {
    let page = json!({"sessions": [{"id": "a", "title": "Tasks for May"},
        {"id": "b", "title": "tasks "}, {"id": "c", "title": "Tasks"}]});
    assert_eq!(titled(&page, "Tasks").as_deref(), Some("b"));
    assert_eq!(titled(&page, "Notes"), None);
}

/// the `chats` action and its params for a history request; only contract fields
fn chats_call(req: &Request) -> Option<(&'static str, Value)> {
    Some(match req {
        Request::HistoryList {
            limit,
            kind,
            before,
        } => {
            let mut p = json!({ "limit": (*limit).clamp(1, LIST_MAX) });
            if let Some(k) = kind {
                p["kind"] = json!(k);
            }
            if let Some(b) = before {
                p["before"] = json!(b);
            }
            ("chat_sessions_list", p)
        }
        Request::HistoryShow { id, last } => (
            "chat_session_read",
            json!({"id": id, "last": (*last).clamp(1, SHOW_MAX)}),
        ),
        Request::HistorySearch { query, limit } => (
            "chat_search",
            json!({"query": query, "limit": (*limit).clamp(1, SEARCH_MAX)}),
        ),
        Request::HistoryDelete { id } => ("chat_delete", json!({ "id": id })),
        _ => return None,
    })
}

async fn host_side(link: &AgentLink, req: &Request) -> Response {
    if is_review(req) {
        return review(link, req).await;
    }
    let Some((action, params)) = chats_call(req) else {
        return error("not a history request");
    };
    match link.chats(action, params).await {
        Ok(data) => {
            forget_deleted(link, req);
            history(false, finish(req, data))
        }
        Err(e) => error(e.to_string()),
    }
}

/// a deleted session must not be continued by the next voice turn
fn forget_deleted(link: &AgentLink, req: &Request) {
    if let Request::HistoryDelete { id } = req {
        link.forget_session(id);
    }
}

/// `delete` replies carry the id so the output can name it
fn finish(req: &Request, mut data: Value) -> Value {
    if let Request::HistoryDelete { id } = req {
        data["id"] = json!(id);
    }
    data
}

async fn client_side(
    store: &Arc<HistoryStore>,
    sync: &SyncHandle,
    link: &AgentLink,
    req: &Request,
) -> Response {
    if is_review(req) {
        if !sync.host_connected() {
            return error("host unreachable");
        }
        let resp = review(link, req).await;
        if matches!(req, Request::HistoryReviewApply { .. })
            && matches!(resp, Response::History { .. })
        {
            // best effort: the periodic sync catches up if this fails
            let _ = sync.sync_now(BUDGET).await;
        }
        return resp;
    }
    match req {
        Request::HistoryList { .. } | Request::HistoryShow { .. } => {
            let offline = sync.sync_now(BUDGET).await.is_err();
            let req2 = clone_req(req);
            let store = store.clone();
            match tokio::task::spawn_blocking(move || read_copy(&store, &req2)).await {
                Ok(Ok(data)) => history(offline, data),
                Ok(Err(e)) => error(format!("{e:#}")),
                Err(e) => error(format!("history read failed: {e}")),
            }
        }
        Request::HistorySearch { query, limit } => {
            if sync.host_connected() {
                let (action, p) = chats_call(req).expect("search maps to chats");
                match tokio::time::timeout(BUDGET, link.chats(action, p)).await {
                    Ok(Ok(data)) => return history(false, data),
                    // the host answered with an error: the copy is no better judge
                    Ok(Err(e)) if !e.is_transport() => return error(e.to_string()),
                    // no answer in time, or the link is down: the copy it is
                    Ok(Err(_)) | Err(_) => {}
                }
            }
            let (store, query, limit) = (store.clone(), query.clone(), *limit);
            match tokio::task::spawn_blocking(move || store.search(&query, limit)).await {
                Ok(Ok(data)) => history(true, data),
                Ok(Err(e)) => error(format!("{e:#}")),
                Err(e) => error(format!("history search failed: {e}")),
            }
        }
        Request::HistoryDelete { .. } => {
            if !sync.host_connected() {
                return error("host not connected");
            }
            let (action, p) = chats_call(req).expect("delete maps to chats");
            match tokio::time::timeout(DELETE_BUDGET, link.chats(action, p)).await {
                Ok(Ok(data)) => {
                    forget_deleted(link, req);
                    // best effort: the periodic sync catches up if this fails
                    let _ = sync.sync_now(BUDGET).await;
                    history(false, finish(req, data))
                }
                Ok(Err(e)) => error(e.to_string()),
                Err(_) => error("timed out; the delete may have applied"),
            }
        }
        _ => error("not a history request"),
    }
}

fn is_review(req: &Request) -> bool {
    matches!(
        req,
        Request::HistoryReview | Request::HistoryReviewApply { .. }
    )
}

fn review_err(e: crate::agent_link::CallError) -> Response {
    if e.is_transport() {
        error("host unreachable")
    } else {
        error(e.to_string())
    }
}

const CHANGED: &str = "review changed; run 'vynkor-desktop ctl history review' again";

/// `ctl history review [--review ID --accept ..|--dismiss]` against the host's `chats`.
/// Acting is bound to the review id the user saw, never to whatever is current.
async fn review(link: &AgentLink, req: &Request) -> Response {
    let current =
        match tokio::time::timeout(REVIEW_BUDGET, link.chats("chat_review_get", json!({}))).await {
            Ok(Ok(d)) => d,
            Ok(Err(e)) => return review_err(e),
            Err(_) => return error("host unreachable: no answer in time"),
        };
    let Request::HistoryReviewApply {
        review,
        accept,
        exclude,
    } = req
    else {
        return history(false, json!({ "review": current["review"] }));
    };
    if current["review"]["id"].as_str() != Some(review.as_str()) {
        return error(CHANGED);
    }
    // a wrong key fails here, naming the valid ones, instead of after a round trip
    let keys: Vec<&str> = current["review"]["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| g["key"].as_str())
        .collect();
    if let Some(bad) = accept.iter().find(|a| !keys.contains(&a.as_str())) {
        return error(format!(
            "unknown review group {bad:?}; this review has: {}",
            keys.join(", ")
        ));
    }
    let mut params = json!({ "id": review, "accept": accept });
    if !exclude.is_empty() {
        params["exclude"] = json!(exclude);
    }
    match tokio::time::timeout(APPLY_BUDGET, link.chats("chat_review_apply", params)).await {
        Ok(Ok(mut data)) => {
            if accept.is_empty() {
                data["dismissed"] = json!(true);
            }
            history(false, data)
        }
        Ok(Err(e)) if e.to_string().contains("review not") => error(CHANGED),
        Ok(Err(e)) => review_err(e),
        Err(_) => error("timed out; the review may have been applied"),
    }
}

fn clone_req(req: &Request) -> Request {
    match req {
        Request::HistoryList {
            limit,
            kind,
            before,
        } => Request::HistoryList {
            limit: *limit,
            kind: kind.clone(),
            before: before.clone(),
        },
        Request::HistoryShow { id, last } => Request::HistoryShow {
            id: id.clone(),
            last: *last,
        },
        _ => unreachable!("only list and show are read from the copy"),
    }
}

fn read_copy(store: &HistoryStore, req: &Request) -> anyhow::Result<Value> {
    match req {
        Request::HistoryList {
            limit,
            kind,
            before,
        } => store.list(*limit, kind.as_deref(), before.as_deref()),
        Request::HistoryShow { id, last } => store.read(id, *last),
        _ => unreachable!(),
    }
}

fn session_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let tags: String = r.get(8)?;
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "kind": r.get::<_, String>(1)?,
        "device": r.get::<_, String>(2)?,
        "source": r.get::<_, String>(3)?,
        "title": r.get::<_, String>(4)?,
        "started_at": r.get::<_, i64>(5)?,
        "last_at": r.get::<_, i64>(6)?,
        "summary": r.get::<_, String>(7)?,
        "tags": serde_json::from_str::<Value>(&tags).unwrap_or(json!([])),
        "tier": r.get::<_, String>(9)?,
        "pinned": r.get::<_, i64>(10)? != 0,
        "turns": r.get::<_, i64>(11)?,
    }))
}

const SESSION_COLS: &str =
    "id, kind, device, source, title, started_at, last_at, summary, tags, tier, pinned,
    (SELECT COUNT(*) FROM turns WHERE session_id = sessions.id)";

impl HistoryStore {
    /// the shape of `chat_sessions_list`: newest first, cursor `"<last_at>:<id>"`,
    /// sessions without turns hidden
    pub fn list(
        &self,
        limit: u32,
        kind: Option<&str>,
        before: Option<&str>,
    ) -> anyhow::Result<Value> {
        let (b_at, b_id) = match before {
            None => (i64::MAX, "\u{10ffff}".to_string()),
            Some(c) => {
                let (at, id) = c.split_once(':').unwrap_or((c, ""));
                let at: i64 = at
                    .parse()
                    .map_err(|_| anyhow::anyhow!("bad cursor {c:?}"))?;
                (at, id.to_string())
            }
        };
        let limit = limit.clamp(1, LIST_MAX) as i64;
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions
             WHERE (tier = 'summary' OR EXISTS (SELECT 1 FROM turns WHERE session_id = sessions.id))
               AND (?1 IS NULL OR kind = ?1)
               AND (last_at < ?2 OR (last_at = ?2 AND id < ?3))
             ORDER BY last_at DESC, id DESC LIMIT ?4"
        ))?;
        let mut sessions = stmt
            .query_map(params![kind, b_at, b_id, limit + 1], session_json)?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = json!({});
        if sessions.len() as i64 > limit {
            sessions.truncate(limit as usize);
            let last = &sessions[sessions.len() - 1];
            out["next_before"] = json!(format!(
                "{}:{}",
                last["last_at"].as_i64().unwrap_or(0),
                last["id"].as_str().unwrap_or_default()
            ));
        }
        out["sessions"] = json!(sessions);
        Ok(out)
    }

    /// the shape of `chat_session_read`: the last `last` turns, oldest first
    pub fn read(&self, id: &str, last: u32) -> anyhow::Result<Value> {
        let conn = self.conn();
        let session = conn
            .query_row(
                &format!(
                    "SELECT {SESSION_COLS} FROM sessions WHERE id = ?1
                     AND (tier = 'summary'
                          OR EXISTS (SELECT 1 FROM turns WHERE session_id = sessions.id))"
                ),
                [id],
                session_json,
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => anyhow::anyhow!("session not found: {id}"),
                e => e.into(),
            })?;
        let mut stmt = conn.prepare(
            "SELECT id, seq, at, user_text, answer_text, status, tool_trace, goal_id FROM
               (SELECT * FROM turns WHERE session_id = ?1 ORDER BY seq DESC, at DESC LIMIT ?2)
             ORDER BY seq, at",
        )?;
        let turns = stmt
            .query_map(params![id, last.clamp(1, SHOW_MAX)], |r| {
                let trace: String = r.get(6)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "seq": r.get::<_, i64>(1)?,
                    "at": r.get::<_, i64>(2)?,
                    "user_text": r.get::<_, String>(3)?,
                    "answer_text": r.get::<_, String>(4)?,
                    "status": r.get::<_, String>(5)?,
                    "tool_trace": serde_json::from_str::<Value>(&trace).unwrap_or(json!([])),
                    "goal_id": r.get::<_, Option<String>>(7)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({ "session": session, "turns": turns }))
    }

    /// offline `chat_search`: a Unicode case-insensitive substring match over turn
    /// texts, newest first. Done in Rust: SQLite's LIKE folds ASCII case only.
    pub fn search(&self, query: &str, limit: u32) -> anyhow::Result<Value> {
        let needle = query.to_lowercase();
        let limit = limit.clamp(1, SEARCH_MAX) as usize;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT session_id, id, at, user_text, answer_text FROM turns ORDER BY at DESC, id DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut hits = Vec::new();
        while let Some(r) = rows.next()? {
            let (user, answer): (String, String) = (r.get(3)?, r.get(4)?);
            let text = if user.to_lowercase().contains(&needle) {
                user
            } else if answer.to_lowercase().contains(&needle) {
                answer
            } else {
                continue;
            };
            hits.push(json!({
                "session_id": r.get::<_, String>(0)?,
                "turn_id": r.get::<_, String>(1)?,
                "at": r.get::<_, i64>(2)?,
                "snippet": text.chars().take(120).collect::<String>(),
                "score": 0,
            }));
            if hits.len() >= limit {
                break;
            }
        }
        Ok(json!({ "hits": hits }))
    }
}
