//! SQLite copy of the host history: sessions, turns, the last synced `rev`.
//! No vectors or FTS; offline search is a `LIKE` over turn texts.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, bail, Context};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::Value;

const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT '',
    device TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    started_at INTEGER NOT NULL DEFAULT 0,
    last_at INTEGER NOT NULL DEFAULT 0,
    summary TEXT NOT NULL DEFAULT '',
    tags TEXT NOT NULL DEFAULT '[]',
    tier TEXT NOT NULL DEFAULT 'full',
    pinned INTEGER NOT NULL DEFAULT 0,
    turns INTEGER NOT NULL DEFAULT 0,
    placeholder INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS sessions_last_at ON sessions (last_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS turns (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL DEFAULT 0,
    at INTEGER NOT NULL DEFAULT 0,
    user_text TEXT NOT NULL DEFAULT '',
    answer_text TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'ok',
    tool_trace TEXT NOT NULL DEFAULT '[]',
    goal_id TEXT
);
CREATE INDEX IF NOT EXISTS turns_session ON turns (session_id, seq);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// one element of a `chat_sync` page, as the host sends it
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Session(Value),
    Turn(Value),
    Delete(String),
}

/// the `changes` array of a `chat_sync` reply
pub fn parse_changes(changes: &Value) -> anyhow::Result<Vec<Change>> {
    let arr = changes
        .as_array()
        .ok_or_else(|| anyhow!("chat_sync changes is not an array"))?;
    arr.iter()
        .map(|c| {
            let op = c["op"].as_str().unwrap_or_default();
            match op {
                "session" => Ok(Change::Session(c["session"].clone())),
                "turn" => Ok(Change::Turn(c["turn"].clone())),
                "delete" => c["id"]
                    .as_str()
                    .map(|id| Change::Delete(id.to_string()))
                    .ok_or_else(|| anyhow!("delete change without id")),
                other => bail!("unknown chat_sync op {other:?}"),
            }
        })
        .collect()
}

pub struct HistoryStore {
    conn: Mutex<Connection>,
}

impl HistoryStore {
    /// the copy holds private chat text: the directory is created 0700 and the
    /// database (with its -wal/-shm) 0600. A copy written by a newer version is refused.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        if let Some(dir) = path.parent() {
            // `mode` only applies on creation: tighten a directory an earlier build made
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("securing {}", dir.display()))?;
        }
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                bail!("{} is a symlink, refusing to open it", path.display());
            }
        }
        // create the file ourselves so it never exists with a looser mode
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("securing {}", path.display()))?;
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            bail!(
                "{} has schema version {version}, this build understands {SCHEMA_VERSION}",
                path.display()
            );
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        for suffix in ["-wal", "-shm"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            let side = std::path::PathBuf::from(side);
            if side.exists() {
                std::fs::set_permissions(&side, std::fs::Permissions::from_mode(0o600))?;
            }
        }
        Ok(HistoryStore {
            conn: Mutex::new(conn),
        })
    }

    /// the copy is only a cache: a file that cannot be opened (corrupt, from a
    /// newer version) is moved aside and a fresh one created
    pub fn open_or_recreate(path: &Path) -> anyhow::Result<Self> {
        match Self::open(path) {
            Ok(s) => Ok(s),
            Err(first) => {
                tracing::warn!(error = %format!("{first:#}"), path = %path.display(),
                    "chat history copy unusable, starting a new one");
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let mut aside = path.as_os_str().to_owned();
                aside.push(format!(".bad-{stamp}"));
                std::fs::rename(path, &aside)
                    .with_context(|| format!("moving {} aside", path.display()))?;
                for suffix in ["-wal", "-shm"] {
                    let mut side = path.as_os_str().to_owned();
                    side.push(suffix);
                    let _ = std::fs::remove_file(side);
                }
                Self::open(path)
            }
        }
    }

    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// last applied host revision (0: nothing synced yet)
    pub fn rev(&self) -> i64 {
        meta_get(&self.conn(), "rev")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    /// the host's `review_pending` flag from the last page
    pub fn review_pending(&self) -> bool {
        meta_get(&self.conn(), "review_pending").as_deref() == Some("1")
    }

    /// id of the review the user was last notified about
    pub fn review_notified(&self) -> Option<String> {
        meta_get(&self.conn(), "review_notified")
    }

    pub fn set_review_notified(&self, id: &str) -> anyhow::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        meta_set(&tx, "review_notified", id)?;
        tx.commit()?;
        Ok(())
    }

    /// one page in one transaction together with its `rev`: a failure leaves
    /// data and `rev` as they were
    pub fn apply_page(
        &self,
        changes: &[Change],
        rev: i64,
        review_pending: bool,
    ) -> anyhow::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for c in changes {
            match c {
                Change::Session(s) => upsert_session(&tx, s)?,
                Change::Turn(t) => upsert_turn(&tx, t)?,
                Change::Delete(id) => delete_session(&tx, id)?,
            }
        }
        meta_set(&tx, "rev", &rev.to_string())?;
        meta_set(
            &tx,
            "review_pending",
            if review_pending { "1" } else { "0" },
        )?;
        tx.commit()?;
        Ok(())
    }

    /// drop everything: the host's store is behind our `rev`
    pub fn reset(&self) -> anyhow::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute_batch("DELETE FROM sessions; DELETE FROM turns; DELETE FROM meta;")?;
        meta_set(&tx, "rev", "0")?;
        tx.commit()?;
        Ok(())
    }
}

fn meta_get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

fn meta_set(tx: &Transaction<'_>, key: &str, value: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map(drop)
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn int_of(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or(0)
}

fn required_id(v: &Value, what: &str) -> anyhow::Result<String> {
    match v["id"].as_str().filter(|s| !s.is_empty()) {
        Some(id) => Ok(id.to_string()),
        None => bail!("{what} change without id"),
    }
}

fn upsert_session(tx: &Transaction<'_>, s: &Value) -> anyhow::Result<()> {
    let id = required_id(s, "session")?;
    let tags = if s["tags"].is_array() {
        s["tags"].to_string()
    } else {
        "[]".into()
    };
    tx.execute(
        "INSERT INTO sessions
            (id, kind, device, source, title, started_at, last_at, summary, tags, tier, pinned, turns, placeholder)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0)
         ON CONFLICT(id) DO UPDATE SET
            kind = excluded.kind, device = excluded.device, source = excluded.source,
            title = excluded.title, started_at = excluded.started_at,
            last_at = excluded.last_at, summary = excluded.summary, tags = excluded.tags,
            tier = excluded.tier, pinned = excluded.pinned, turns = excluded.turns,
            placeholder = 0",
        params![
            id,
            str_of(s, "kind"),
            str_of(s, "device"),
            str_of(s, "source"),
            str_of(s, "title"),
            int_of(s, "started_at"),
            int_of(s, "last_at"),
            str_of(s, "summary"),
            tags,
            s["tier"].as_str().unwrap_or("full"),
            s["pinned"].as_bool().unwrap_or(false),
            int_of(s, "turns"),
        ],
    )?;
    // the host keeps no turns of a `summary` session (and sends no tombstones):
    // the copy follows, in the same transaction as the page
    if s["tier"].as_str() == Some("summary") {
        tx.execute("DELETE FROM turns WHERE session_id = ?1", [&id])?;
    }
    Ok(())
}

fn upsert_turn(tx: &Transaction<'_>, t: &Value) -> anyhow::Result<()> {
    let id = required_id(t, "turn")?;
    let session_id = str_of(t, "session_id");
    if session_id.is_empty() {
        bail!("turn change without session_id");
    }
    let at = int_of(t, "at");
    let trace = if t["tool_trace"].is_array() {
        t["tool_trace"].to_string()
    } else {
        "[]".into()
    };
    tx.execute(
        "INSERT INTO turns (id, session_id, seq, at, user_text, answer_text, status, tool_trace, goal_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET
            session_id = excluded.session_id, seq = excluded.seq, at = excluded.at,
            user_text = excluded.user_text, answer_text = excluded.answer_text,
            status = excluded.status, tool_trace = excluded.tool_trace, goal_id = excluded.goal_id",
        params![
            id,
            session_id,
            int_of(t, "seq"),
            at,
            str_of(t, "user_text"),
            str_of(t, "answer_text"),
            t["status"].as_str().unwrap_or("ok"),
            trace,
            t["goal_id"].as_str(),
        ],
    )?;
    // the turn can precede its session change: a stub keeps the turn visible
    // until the real session row replaces it
    let known: bool = tx
        .query_row("SELECT 1 FROM sessions WHERE id = ?1", [session_id], |_| {
            Ok(())
        })
        .optional()?
        .is_some();
    if !known {
        tx.execute(
            "INSERT INTO sessions (id, started_at, last_at, placeholder) VALUES (?1, ?2, ?2, 1)",
            params![session_id, at],
        )?;
    }
    tx.execute(
        "UPDATE sessions SET
            turns = (SELECT COUNT(*) FROM turns WHERE session_id = ?1),
            last_at = MAX(last_at, ?2),
            started_at = CASE WHEN placeholder = 1 THEN MIN(started_at, ?2) ELSE started_at END
         WHERE id = ?1 AND placeholder = 1",
        params![session_id, at],
    )?;
    Ok(())
}

fn delete_session(tx: &Transaction<'_>, id: &str) -> anyhow::Result<()> {
    tx.execute("DELETE FROM turns WHERE session_id = ?1", [id])?;
    tx.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open() -> (tempfile::TempDir, HistoryStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = HistoryStore::open(&dir.path().join("desktop/chats.db")).unwrap();
        (dir, s)
    }

    fn session(id: &str, title: &str) -> Change {
        Change::Session(json!({
            "id": id, "kind": "voice", "device": "laptop", "source": "voice",
            "title": title, "started_at": 100, "last_at": 200, "turns": 1,
            "tags": ["a"], "tier": "full", "pinned": false
        }))
    }

    fn turn(id: &str, sid: &str, seq: i64) -> Change {
        Change::Turn(json!({
            "id": id, "session_id": sid, "seq": seq, "at": 150,
            "user_text": "q", "answer_text": "a", "status": "ok",
            "tool_trace": [], "goal_id": null
        }))
    }

    fn count(s: &HistoryStore, sql: &str) -> i64 {
        s.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn apply_session_then_turn() {
        let (_d, s) = open();
        s.apply_page(&[session("S1", "t"), turn("T1", "S1", 1)], 2, true)
            .unwrap();
        assert_eq!(s.rev(), 2);
        assert!(s.review_pending());
        assert_eq!(count(&s, "SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM turns"), 1);
        assert_eq!(count(&s, "SELECT placeholder FROM sessions"), 0);
    }

    #[test]
    fn turn_before_session_creates_placeholder_then_filled() {
        let (_d, s) = open();
        s.apply_page(&[turn("T1", "S1", 1)], 1, false).unwrap();
        assert_eq!(
            count(&s, "SELECT placeholder FROM sessions WHERE id='S1'"),
            1
        );
        assert_eq!(count(&s, "SELECT turns FROM sessions WHERE id='S1'"), 1);
        s.apply_page(&[session("S1", "real")], 2, false).unwrap();
        assert_eq!(count(&s, "SELECT COUNT(*) FROM sessions"), 1);
        assert_eq!(
            count(&s, "SELECT placeholder FROM sessions WHERE id='S1'"),
            0
        );
        let title: String = s
            .conn()
            .query_row("SELECT title FROM sessions WHERE id='S1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "real");
    }

    #[test]
    fn delete_removes_session_and_turns() {
        let (_d, s) = open();
        s.apply_page(&[session("S1", "t"), turn("T1", "S1", 1)], 2, false)
            .unwrap();
        s.apply_page(&[Change::Delete("S1".into())], 3, false)
            .unwrap();
        assert_eq!(count(&s, "SELECT COUNT(*) FROM sessions"), 0);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM turns"), 0);
        assert_eq!(s.rev(), 3);
    }

    #[test]
    fn page_is_atomic() {
        let (_d, s) = open();
        s.apply_page(&[session("S1", "t")], 1, false).unwrap();
        let bad = [
            session("S2", "new"),
            Change::Session(json!({"title": "no id"})),
        ];
        assert!(s.apply_page(&bad, 5, false).is_err());
        assert_eq!(s.rev(), 1);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM sessions"), 1);
    }

    #[test]
    fn reopen_keeps_rev() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats.db");
        {
            let s = HistoryStore::open(&path).unwrap();
            s.apply_page(&[session("S1", "t")], 7, false).unwrap();
        }
        let s = HistoryStore::open(&path).unwrap();
        assert_eq!(s.rev(), 7);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM sessions"), 1);
    }

    #[test]
    fn reset_clears_everything() {
        let (_d, s) = open();
        s.apply_page(&[session("S1", "t"), turn("T1", "S1", 1)], 4, false)
            .unwrap();
        s.reset().unwrap();
        assert_eq!(s.rev(), 0);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM sessions"), 0);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM turns"), 0);
    }

    #[test]
    fn parse_changes_follows_chat_sync_shape() {
        let v = json!([
            {"rev": 1, "op": "session", "session": {"id": "S1"}},
            {"rev": 2, "op": "turn", "turn": {"id": "T1", "session_id": "S1"}},
            {"rev": 3, "op": "delete", "id": "S1"}
        ]);
        let c = parse_changes(&v).unwrap();
        assert_eq!(c.len(), 3);
        assert!(matches!(&c[2], Change::Delete(id) if id == "S1"));
        assert!(parse_changes(&json!([{"rev": 1, "op": "wat"}])).is_err());
    }

    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, s) = open();
        s.apply_page(&[session("a", "t"), turn("t1", "a", 1)], 2, false)
            .unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let db = dir.path().join("desktop/chats.db");
        assert_eq!(mode(db.parent().unwrap()), 0o700);
        assert_eq!(mode(&db), 0o600);
        for suffix in ["-wal", "-shm"] {
            let side = dir.path().join(format!("desktop/chats.db{suffix}"));
            if side.exists() {
                assert_eq!(mode(&side), 0o600, "{suffix}");
            }
        }
    }

    #[test]
    fn newer_schema_is_refused_and_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("chats.db");
        {
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "user_version", 99).unwrap();
        }
        assert!(HistoryStore::open(&db).is_err());
        let s = HistoryStore::open_or_recreate(&db).unwrap();
        assert_eq!(s.rev(), 0);
        let moved = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".bad-"));
        assert!(moved, "the old file is kept aside");
    }

    #[test]
    fn garbage_file_is_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("chats.db");
        std::fs::write(
            &db,
            b"this is not sqlite, not even close, padding padding padding",
        )
        .unwrap();
        let s = HistoryStore::open_or_recreate(&db).unwrap();
        s.apply_page(&[session("a", "t")], 1, false).unwrap();
        assert_eq!(s.rev(), 1);
    }

    #[test]
    fn existing_loose_files_are_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("desktop");
        std::fs::create_dir(&sub).unwrap();
        let db = sub.join("chats.db");
        std::fs::write(&db, b"").unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();
        HistoryStore::open(&db).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&sub), mode(&db)), (0o700, 0o600));
    }

    #[test]
    fn symlinked_database_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere.db");
        std::fs::write(&target, b"").unwrap();
        let link = dir.path().join("chats.db");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(HistoryStore::open(&link).is_err());
    }
}
