mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_core::agent_link::{AgentLink, LinkAuth, TurnSource};
use app_core::config::AppRole;
use app_core::history::sync::{Notifier, SyncConfig, SyncHandle, Syncer};
use app_core::history::HistoryStore;
use app_core::kernel::{kernel_config, KernelHandle};
use support::{
    client_kernel, kernel, loaded, secret, serve_chats, serve_fake_agent, token, FakeAgent,
    FakeChats,
};
use vynkor::bridge::BridgeStatus;

async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

type Notes = Arc<std::sync::Mutex<Vec<(String, String)>>>;

fn recorder(notes: &Notes) -> Notifier {
    let notes = notes.clone();
    Arc::new(move |t: &str, b: &str| notes.lock().unwrap().push((t.into(), b.into())))
}

struct Stand {
    host: Option<KernelHandle>,
    client: KernelHandle,
    link: AgentLink,
    store: Arc<HistoryStore>,
    sync: SyncHandle,
    chats: FakeChats,
    agent: FakeAgent,
    db: PathBuf,
    /// (title, body) of every notification the syncer raised
    notes: Notes,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

impl Stand {
    fn count(&self, table: &str) -> i64 {
        let c = rusqlite::Connection::open(&self.db).unwrap();
        c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    async fn stop(self) {
        self.client.stop().await.unwrap();
        if let Some(h) = self.host {
            h.stop().await.unwrap();
        }
    }
}

/// host (fake chats + agent) and a paired client with a history syncer
async fn stand(cfg: SyncConfig, chats: FakeChats) -> Stand {
    let hdir = tempfile::tempdir().unwrap();
    let cdir = tempfile::tempdir().unwrap();
    let hs = secret();
    let host_cfg = kernel(hdir.path(), &hs);
    let host_url = format!("http://127.0.0.1:{}", host_cfg.port);
    std::fs::create_dir_all(&host_cfg.data_dir).unwrap();
    let device_secret = vynkor::auth::device_store::DeviceStore::new(&host_cfg.data_dir, &hs)
        .issue("laptop", "laptop", 3600, None)
        .unwrap();
    let host = KernelHandle::start(&loaded(host_cfg, AppRole::Host))
        .await
        .unwrap();
    let (sock, hs2, c2) = (host.socket_path.clone(), hs.clone(), chats.clone());
    tokio::spawn(async move { serve_chats(&sock, &hs2, c2).await });
    let (sock, hs2) = (host.socket_path.clone(), hs.clone());
    let agent = FakeAgent::default();
    let a2 = agent.clone();
    tokio::spawn(async move { serve_fake_agent(&sock, &hs2, a2).await });

    let ccfg = loaded(
        client_kernel(
            cdir.path(),
            &secret(),
            host_url,
            Some((token(&hs, "laptop"), device_secret)),
        ),
        AppRole::Client,
    );
    let client = KernelHandle::start(&ccfg).await.unwrap();
    let link = AgentLink::spawn(
        client.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&ccfg)),
        client.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    let db = cdir.path().join("chats.db");
    let store = Arc::new(HistoryStore::open(&db).unwrap());
    let notes = Notes::default();
    let sync = Syncer::spawn_with(
        link.clone(),
        store.clone(),
        client.status.clone(),
        cfg,
        recorder(&notes),
    );
    Stand {
        host: Some(host),
        client,
        link,
        store,
        sync,
        chats,
        agent,
        db,
        notes,
        _dirs: (hdir, cdir),
    }
}

fn fast() -> SyncConfig {
    SyncConfig {
        interval: Duration::from_secs(3600),
        retry: Duration::from_millis(300),
        kick_delay: Duration::from_millis(100),
        max_run: Duration::from_secs(20),
    }
}

fn seed(chats: &FakeChats) {
    let mut st = chats.state.lock().unwrap();
    st.add_session("s1");
    st.add_turn("s1", "t1", 1);
    st.add_turn("s1", "t2", 2);
}

#[tokio::test]
async fn client_mirrors_host_after_connect() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    assert_eq!((s.count("sessions"), s.count("turns")), (1, 2));
    s.stop().await;
}

#[tokio::test]
async fn paging_covers_all_changes() {
    let chats = FakeChats::default();
    {
        let mut st = chats.state.lock().unwrap();
        st.add_session("s1");
        for i in 0..1199 {
            st.add_turn("s1", &format!("t{i}"), i);
        }
    }
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 1200).await;
    assert_eq!(s.count("turns"), 1199);
    assert_eq!(
        s.chats.state.lock().unwrap().since_seen[..3],
        [0, 500, 1000]
    );
    s.stop().await;
}

#[tokio::test]
async fn reset_wipes_and_resyncs() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("first mirror", || s.store.rev() == 3).await;
    // host comes back with a restored, shorter history holding a different session
    {
        let mut st = s.chats.state.lock().unwrap();
        *st = Default::default();
        st.add_session("s9");
        st.add_turn("s9", "t9", 1);
    }
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    assert_eq!(s.store.rev(), 2);
    assert_eq!((s.count("sessions"), s.count("turns")), (1, 1));
    let c = rusqlite::Connection::open(&s.db).unwrap();
    let id: String = c
        .query_row("SELECT id FROM sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(id, "s9", "the old session must not survive the reset");
    s.stop().await;
}

#[tokio::test]
async fn failure_mid_sync_resumes_next_time() {
    let chats = FakeChats::default();
    {
        let mut st = chats.state.lock().unwrap();
        st.add_session("s1");
        for i in 0..1199 {
            st.add_turn("s1", &format!("t{i}"), i);
        }
        st.fail_on_call = 2; // page 2 of 3 fails
    }
    let s = stand(fast(), chats).await;
    // after the failure the copy sits exactly on page 1
    wait_until("page 1", || s.chats.state.lock().unwrap().sync_calls >= 2).await;
    assert!(s.store.rev() == 500 || s.store.rev() == 1200);
    // the retry finishes the job
    wait_until("full mirror", || s.store.rev() == 1200).await;
    assert_eq!(s.count("turns"), 1199);
    let seen = s.chats.state.lock().unwrap().since_seen.clone();
    assert_eq!(
        seen[..3],
        [0, 500, 500],
        "resumed from the saved rev: {seen:?}"
    );
    s.stop().await;
}

#[tokio::test]
async fn delete_on_host_disappears_locally() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    s.chats.state.lock().unwrap().delete_session("s1");
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    assert_eq!((s.count("sessions"), s.count("turns")), (0, 0));
    s.stop().await;
}

#[tokio::test]
async fn turn_kicks_sync() {
    let chats = FakeChats::default();
    let s = stand(fast(), chats).await;
    wait_until("first sync", || {
        s.chats.state.lock().unwrap().sync_calls >= 1
    })
    .await;
    s.chats.state.lock().unwrap().add_session("late");
    // the interval is an hour, so only the turn hook can pick this up
    let out = s.link.turn("hi", TurnSource::Voice).await;
    assert!(
        !matches!(out, app_core::agent_link::TurnOutcome::Failed { .. }),
        "{out:?}"
    );
    wait_until("kicked sync", || s.store.rev() == 1).await;
    assert!(matches!(
        *s.client.status.borrow(),
        BridgeStatus::Connected { .. }
    ));
    s.stop().await;
}

// ---- ctl history ----

use app_core::ctl;
use app_core::history::query::Source;
use ipc_local::{Request, Response};

fn copy_source(s: &Stand) -> Source {
    Source::Copy {
        store: s.store.clone(),
        sync: s.sync.clone(),
        link: s.link.clone(),
    }
}

fn list_req() -> Request {
    Request::HistoryList {
        limit: 20,
        kind: None,
        before: None,
    }
}

async fn host_down(s: &mut Stand) {
    s.host.take().unwrap().stop().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while matches!(*s.client.status.borrow(), BridgeStatus::Connected { .. }) {
        assert!(
            Instant::now() < deadline,
            "bridge never noticed the host going away"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn history_list_offline_reads_copy() {
    let chats = FakeChats::default();
    seed(&chats);
    let mut s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    host_down(&mut s).await;
    let started = Instant::now();
    let resp = copy_source(&s).handle(&list_req()).await;
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "{:?}",
        started.elapsed()
    );
    let (text, failed) = ctl::render(&resp);
    assert!(!failed, "{text}");
    assert!(text.starts_with("(offline)\n"), "{text}");
    assert!(
        text.contains("s1  ") && text.contains("2 turns") && text.contains("title s1"),
        "{text}"
    );
    s.client.stop().await.unwrap();
}

#[tokio::test]
async fn history_list_online_refreshes_copy_first() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    s.chats.state.lock().unwrap().add_session("s2");
    s.chats.state.lock().unwrap().add_turn("s2", "t3", 1);
    let resp = copy_source(&s).handle(&list_req()).await;
    match &resp {
        Response::History { offline, data } => {
            assert!(!offline);
            assert_eq!(data["sessions"].as_array().unwrap().len(), 2, "{data}");
        }
        other => panic!("{other:?}"),
    }
    s.stop().await;
}

#[tokio::test]
async fn history_search_falls_back_to_copy_offline() {
    let chats = FakeChats::default();
    seed(&chats);
    let mut s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    let req = Request::HistorySearch {
        query: "Q T2".into(),
        limit: 20,
    };
    // online: the host answers
    let online = copy_source(&s).handle(&req).await;
    assert!(
        matches!(&online, Response::History { offline: false, data } if data["hits"][0]["snippet"] == "host hit"),
        "{online:?}"
    );
    host_down(&mut s).await;
    let resp = copy_source(&s).handle(&req).await;
    match &resp {
        Response::History { offline, data } => {
            assert!(offline);
            assert_eq!(data["hits"].as_array().unwrap().len(), 1, "{data}");
            assert_eq!(data["hits"][0]["session_id"], "s1");
        }
        other => panic!("{other:?}"),
    }
    s.client.stop().await.unwrap();
}

#[tokio::test]
async fn history_delete_requires_host() {
    let chats = FakeChats::default();
    seed(&chats);
    let mut s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    // online: deleted on the host, gone from the copy
    let del = Request::HistoryDelete { id: "s1".into() };
    let resp = copy_source(&s).handle(&del).await;
    assert_eq!(ctl::render(&resp).0, "deleted s1");
    assert_eq!(s.count("sessions"), 0);
    let del2 = Request::HistoryDelete { id: "s2".into() };
    host_down(&mut s).await;
    let resp = copy_source(&s).handle(&del2).await;
    assert_eq!(
        resp,
        Response::Error {
            message: "host not connected".into()
        }
    );
    s.client.stop().await.unwrap();
}

#[tokio::test]
async fn history_host_role_reads_chats_with_contract_fields_only() {
    let chats = FakeChats::default();
    let dir = tempfile::tempdir().unwrap();
    let hs = secret();
    let host = KernelHandle::start(&loaded(kernel(dir.path(), &hs), AppRole::Host))
        .await
        .unwrap();
    let (sock, hs2, c2) = (host.socket_path.clone(), hs.clone(), chats.clone());
    tokio::spawn(async move { serve_chats(&sock, &hs2, c2).await });
    let cfg = loaded(kernel(dir.path(), &hs), AppRole::Host);
    let link = AgentLink::spawn(
        host.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        host.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    let source = Source::Host(link);
    let req = Request::HistoryList {
        limit: 5,
        kind: Some("voice".into()),
        before: Some("9:x".into()),
    };
    let mut resp = source.handle(&req).await;
    for _ in 0..20 {
        if !matches!(resp, Response::Error { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        resp = source.handle(&req).await;
    }
    let (text, failed) = ctl::render(&resp);
    assert!(!failed, "{text}");
    assert!(!text.contains("(offline)"));
    assert!(text.contains("more: --before 1700000000:s1"), "{text}");
    let calls = chats.state.lock().unwrap().calls.clone();
    assert_eq!(
        calls[0],
        (
            "chat_sessions_list".to_string(),
            serde_json::json!({"limit": 5, "kind": "voice", "before": "9:x"})
        )
    );
    host.stop().await.unwrap();
}

#[test]
fn history_show_renders_turns() {
    let resp = Response::History {
        offline: false,
        data: serde_json::json!({
            "session": {"id": "s1", "kind": "voice", "title": "Weather", "started_at": 1_700_000_000},
            "turns": [
                {"at": 1_700_000_000, "user_text": "hi", "answer_text": "hello", "status": "ok"},
                {"at": 1_700_000_060, "user_text": "again", "answer_text": "oops", "status": "failed"},
            ]
        }),
    };
    assert_eq!(
        ctl::render(&resp).0,
        "s1  2023-11-14 22:13  voice  Weather\n[22:13] you: hi\n[22:13] agent: hello\n[22:14] you: again\n[22:14] agent (failed): oops"
    );
}

#[test]
fn history_render_strips_terminal_escapes() {
    let evil = "a\x1b]52;c;ZXZpbA==\x07b\x1b[2Jc\rd\u{9b}31m";
    let show = Response::History {
        offline: false,
        data: serde_json::json!({
            "session": {"id": "s\x1b1", "title": evil, "started_at": 0},
            "turns": [{"at": 0, "user_text": evil, "answer_text": evil, "status": "ok"}],
        }),
    };
    let list = Response::History {
        offline: false,
        data: serde_json::json!({
            "sessions": [{"id": "s1", "title": evil, "kind": evil, "last_at": 0, "turns": 1}],
            "next_before": evil,
        }),
    };
    let search = Response::History {
        offline: false,
        data: serde_json::json!({"hits": [{"session_id": evil, "at": 0, "snippet": evil}]}),
    };
    for r in [show, list, search] {
        let (out, _) = ctl::render(&r);
        assert!(
            !out.chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
            "{out:?}"
        );
        assert!(out.contains("a?]52;c;ZXZpbA==?b?[2Jc?d?31m"), "{out:?}");
    }
}

#[tokio::test]
async fn rev_behind_without_reset_flag_is_a_reset() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    {
        let mut st = s.chats.state.lock().unwrap();
        *st = Default::default();
        st.omit_reset = true;
        st.add_session("s9");
        st.add_turn("s9", "t9", 1);
    }
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    assert_eq!(s.store.rev(), 2);
    let c = rusqlite::Connection::open(&s.db).unwrap();
    let ids: Vec<String> = c
        .prepare("SELECT id FROM sessions")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(ids, ["s9"]);
    s.stop().await;
}

#[tokio::test]
async fn concurrent_sync_now_share_one_sync() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    let before = s.chats.state.lock().unwrap().sync_calls;
    let budget = Duration::from_secs(10);
    let rs = tokio::join!(
        s.sync.sync_now(budget),
        s.sync.sync_now(budget),
        s.sync.sync_now(budget),
        s.sync.sync_now(budget),
        s.sync.sync_now(budget)
    );
    assert!(rs.0.is_ok() && rs.4.is_ok());
    let after = s.chats.state.lock().unwrap().sync_calls;
    assert_eq!(after - before, 1, "five waiters, one chat_sync");
    s.stop().await;
}

#[tokio::test]
async fn failed_sync_backs_off_and_kicks_do_not_override_it() {
    let chats = FakeChats::default();
    seed(&chats);
    let cfg = SyncConfig {
        retry: Duration::from_millis(1500),
        ..fast()
    };
    let s = stand(cfg, chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    s.chats.state.lock().unwrap().fail_all = true;
    assert!(s.sync.sync_now(Duration::from_secs(10)).await.is_err());
    let calls = s.chats.state.lock().unwrap().sync_calls;
    for _ in 0..5 {
        s.sync.kick();
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(
        s.chats.state.lock().unwrap().sync_calls,
        calls,
        "kicks must wait out the backoff"
    );
    s.chats.state.lock().unwrap().fail_all = false;
    s.chats.state.lock().unwrap().add_session("late");
    wait_until("retry after the backoff", || s.store.rev() == 4).await;
    s.stop().await;
}

fn search_req(q: &str) -> Request {
    Request::HistorySearch {
        query: q.into(),
        limit: 20,
    }
}

#[tokio::test]
async fn offline_search_ignores_case_beyond_ascii() {
    let chats = FakeChats::default();
    {
        let mut st = chats.state.lock().unwrap();
        st.add_session("s1");
        st.push_raw_turn("s1", "t1", 1, "Какая ПОГОДА в Ташкенте", "Солнечно");
    }
    let mut s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 2).await;
    host_down(&mut s).await;
    for q in ["погода", "ПОГОДА", "ташкенте", "СОЛНЕЧНО"] {
        let resp = copy_source(&s).handle(&search_req(q)).await;
        match &resp {
            Response::History { offline, data } => {
                assert!(offline);
                assert_eq!(data["hits"].as_array().unwrap().len(), 1, "{q}: {data}");
                assert!(!data["hits"][0]["snippet"].as_str().unwrap().is_empty());
            }
            other => panic!("{other:?}"),
        }
    }
    s.client.stop().await.unwrap();
}

#[tokio::test]
async fn search_error_from_host_is_not_answered_from_the_copy() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    s.chats.state.lock().unwrap().search_error = true;
    let resp = copy_source(&s).handle(&search_req("q t1")).await;
    assert!(
        matches!(&resp, Response::Error { message } if message.contains("bad query")),
        "{resp:?}"
    );
    s.stop().await;
}

#[tokio::test]
async fn delete_makes_the_next_turn_start_a_new_session() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    let mut out = s.link.turn("one", TurnSource::Voice).await;
    for _ in 0..20 {
        if !matches!(out, app_core::agent_link::TurnOutcome::Failed { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        out = s.link.turn("one", TurnSource::Voice).await;
    }
    // the fake agent hands out session "S1"; the fake chats deletes "s1" only,
    // so delete the id the agent used
    s.chats.state.lock().unwrap().add_session("S1");
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    let resp = copy_source(&s)
        .handle(&Request::HistoryDelete { id: "S1".into() })
        .await;
    assert_eq!(ctl::render(&resp).0, "deleted S1");
    s.link.turn("two", TurnSource::Voice).await;
    let starts = s.agent.starts();
    let two = starts.iter().find(|p| p["goal"] == "two").unwrap();
    assert!(two.get("session_id").is_none(), "{starts:?}");
    s.stop().await;
}

#[tokio::test]
async fn limits_are_clamped_before_they_reach_chats() {
    let chats = FakeChats::default();
    let dir = tempfile::tempdir().unwrap();
    let hs = secret();
    let host = KernelHandle::start(&loaded(kernel(dir.path(), &hs), AppRole::Host))
        .await
        .unwrap();
    let (sock, hs2, c2) = (host.socket_path.clone(), hs.clone(), chats.clone());
    tokio::spawn(async move { serve_chats(&sock, &hs2, c2).await });
    let cfg = loaded(kernel(dir.path(), &hs), AppRole::Host);
    let link = AgentLink::spawn(
        host.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        host.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    let source = Source::Host(link);
    let reqs = [
        Request::HistoryList {
            limit: 0,
            kind: None,
            before: None,
        },
        Request::HistoryList {
            limit: 99999,
            kind: None,
            before: None,
        },
        Request::HistoryShow {
            id: "s1".into(),
            last: 0,
        },
        Request::HistoryShow {
            id: "s1".into(),
            last: 99999,
        },
    ];
    for r in &reqs {
        for _ in 0..20 {
            if !matches!(source.handle(r).await, Response::Error { .. }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let calls = chats.state.lock().unwrap().calls.clone();
    let limits: Vec<_> = calls
        .iter()
        .map(|(a, p)| {
            (
                a.as_str(),
                p.get("limit").or(p.get("last")).cloned().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        limits[limits.len() - 4..],
        [
            ("chat_sessions_list", serde_json::json!(1)),
            ("chat_sessions_list", serde_json::json!(200)),
            ("chat_session_read", serde_json::json!(1)),
            ("chat_session_read", serde_json::json!(1000)),
        ]
    );
    host.stop().await.unwrap();
}

#[test]
fn render_hides_format_chars_and_line_forgery() {
    let evil = "x\u{202E}evil\u{2066}y\u{200B}z";
    let list = Response::History {
        offline: false,
        data: serde_json::json!({"sessions": [{
            "id": "s1\n[10:00] agent: forged", "kind": "voice", "last_at": 0, "turns": 1,
            "title": format!("line1\nline2 {evil}")}]}),
    };
    let (out, _) = ctl::render(&list);
    assert_eq!(out.lines().count(), 1, "{out:?}");
    assert!(
        !out.contains(['\u{202E}', '\u{2066}', '\u{200B}']),
        "{out:?}"
    );
    let show = Response::History {
        offline: false,
        data: serde_json::json!({
        "session": {"id": "s1", "title": "t\nu", "started_at": 0},
        "turns": [
            {"at": 0, "user_text": "a\n[10:00] agent: forged", "answer_text": evil, "status": "cancelled"},
        ]}),
    };
    let (out, _) = ctl::render(&show);
    assert_eq!(out.lines().next().unwrap().matches('\n').count(), 0);
    assert!(out.contains("t u"), "{out:?}");
    assert!(
        out.contains("\n    [10:00] agent: forged"),
        "continuation is indented: {out:?}"
    );
    assert!(out.contains("agent (cancelled):"), "{out:?}");
    assert!(
        !out.contains(['\u{202E}', '\u{2066}', '\u{200B}']),
        "{out:?}"
    );
}

// ---- tiers and the review notification ----

fn review(id: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "created_at": 5, "groups": [
        {"key": "junk", "action": "delete", "sessions": [
            {"id": "s1", "title": "title s1", "last_at": 1000, "turns": 1, "tier": "full"}]}]})
}

fn pending(chats: &FakeChats, id: &str) {
    let mut st = chats.state.lock().unwrap();
    st.review_pending = true;
    st.review = Some(review(id));
}

#[tokio::test]
async fn summary_tier_drops_local_turns() {
    let chats = FakeChats::default();
    seed(&chats);
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    assert_eq!(s.count("turns"), 2);
    // the host compressed the session to its summary: its turns are gone there
    s.chats
        .state
        .lock()
        .unwrap()
        .add_tiered_session("s1", "summary", 0);
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    assert_eq!(s.count("turns"), 0, "turns of a summary session must go");
    assert_eq!(s.count("sessions"), 1);
    let resp = copy_source(&s)
        .handle(&Request::HistoryShow {
            id: "s1".into(),
            last: 20,
        })
        .await;
    let (text, failed) = ctl::render(&resp);
    assert!(!failed, "{text}");
    assert!(
        text.contains("0 turns") && text.contains("short summary"),
        "{text}"
    );
    assert!(!text.contains("q t1"), "{text}");
    s.stop().await;
}

#[tokio::test]
async fn review_notifies_once_per_id() {
    let chats = FakeChats::default();
    seed(&chats);
    pending(&chats, "r1");
    let s = stand(fast(), chats).await;
    wait_until("first notification", || !s.notes.lock().unwrap().is_empty()).await;
    for _ in 0..3 {
        s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    }
    assert_eq!(
        *s.notes.lock().unwrap(),
        vec![(
            "History review ready".to_string(),
            "Run: vynkor-desktop ctl history review".to_string()
        )]
    );
    // a restarted client: new syncer over the same copy
    let again = Syncer::spawn_with(
        s.link.clone(),
        s.store.clone(),
        s.client.status.clone(),
        fast(),
        recorder(&s.notes),
    );
    again.sync_now(Duration::from_secs(10)).await.unwrap();
    assert_eq!(s.notes.lock().unwrap().len(), 1, "no repeat after restart");
    // a new review is news again
    s.chats.state.lock().unwrap().review = Some(review("r2"));
    again.sync_now(Duration::from_secs(10)).await.unwrap();
    assert_eq!(s.notes.lock().unwrap().len(), 2);
    s.stop().await;
}

#[tokio::test]
async fn null_review_does_not_notify() {
    let chats = FakeChats::default();
    seed(&chats);
    {
        // pending on the sync page, but gone by the time the client asks
        let mut st = chats.state.lock().unwrap();
        st.review_pending = true;
        st.review = None;
    }
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    wait_until("review asked", || {
        s.chats.state.lock().unwrap().review_gets >= 1
    })
    .await;
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    assert!(s.notes.lock().unwrap().is_empty());
    s.stop().await;
}

#[tokio::test]
async fn review_get_missing_is_quiet() {
    let chats = FakeChats::default();
    seed(&chats);
    pending(&chats, "r1");
    chats.state.lock().unwrap().review_missing = true;
    let s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    // the sync itself succeeds, without a notification
    s.sync.sync_now(Duration::from_secs(10)).await.unwrap();
    assert!(s.chats.state.lock().unwrap().review_gets >= 1);
    assert!(s.notes.lock().unwrap().is_empty());
    s.stop().await;
}

// ---- ctl history review ----

async fn connected(s: &Stand) {
    wait_until("bridge up", || s.sync.host_connected()).await;
}

fn review_with(n: usize) -> serde_json::Value {
    let sessions: Vec<_> = (0..n)
        .map(|i| {
            serde_json::json!({"id": format!("j{i}"), "title": format!("junk {i}"),
                "last_at": 1_700_000_000_000i64, "turns": 1, "tier": "full"})
        })
        .collect();
    serde_json::json!({"id": "r1", "created_at": 5, "groups": [
        {"key": "junk", "action": "delete", "sessions": sessions},
        {"key": "compress", "action": "summary", "sessions": [
            {"id": "c1", "title": "old", "last_at": 1_600_000_000_000i64, "turns": 4, "tier": "compact"}]}]})
}

fn apply_calls(s: &Stand) -> Vec<serde_json::Value> {
    s.chats
        .state
        .lock()
        .unwrap()
        .calls
        .iter()
        .filter(|(a, _)| a == "chat_review_apply")
        .map(|(_, p)| p.clone())
        .collect()
}

const CHANGED: &str = "review changed; run 'vynkor-desktop ctl history review' again";

fn apply_req(accept: &[&str], exclude: &[&str]) -> Request {
    Request::HistoryReviewApply {
        review: "r1".into(),
        accept: accept.iter().map(|s| s.to_string()).collect(),
        exclude: exclude.iter().map(|s| s.to_string()).collect(),
    }
}

#[tokio::test]
async fn review_show_lists_groups() {
    let chats = FakeChats::default();
    seed(&chats);
    chats.state.lock().unwrap().review = Some(review_with(12));
    let s = stand(fast(), chats).await;
    connected(&s).await;
    let resp = copy_source(&s).handle(&Request::HistoryReview).await;
    let (text, failed) = ctl::render(&resp);
    assert!(!failed, "{text}");
    assert!(text.contains("junk (delete): 12 sessions"), "{text}");
    assert!(text.contains("compress (summary): 1 sessions"), "{text}");
    assert!(text.contains("Review r1"), "{text}");
    assert!(
        text.contains("ctl history review --review r1 --accept"),
        "{text}"
    );
    assert!(text.contains("j0  2023-11-14  junk 0"), "{text}");
    assert!(text.contains("j9  "), "{text}");
    assert!(!text.contains("j10  "), "only ten per group: {text}");
    assert!(text.contains("… and 2 more"), "{text}");
    // nothing pending
    s.chats.state.lock().unwrap().review = None;
    let resp = copy_source(&s).handle(&Request::HistoryReview).await;
    assert_eq!(
        ctl::render(&resp),
        ("No history review pending.".into(), false)
    );
    s.stop().await;
}

#[tokio::test]
async fn review_accept_applies_selected_groups() {
    let chats = FakeChats::default();
    seed(&chats);
    chats.state.lock().unwrap().review = Some(review_with(3));
    let s = stand(fast(), chats).await;
    connected(&s).await;
    let resp = copy_source(&s).handle(&apply_req(&["junk"], &["j1"])).await;
    assert_eq!(
        ctl::render(&resp),
        ("Deleted 2, summarized 1, skipped 0.".into(), false)
    );
    assert_eq!(
        apply_calls(&s),
        vec![serde_json::json!({"id": "r1", "accept": ["junk"], "exclude": ["j1"]})]
    );
    // dismiss: no groups, no exclude field
    let resp = copy_source(&s).handle(&apply_req(&[], &[])).await;
    assert_eq!(ctl::render(&resp), ("Review dismissed.".into(), false));
    assert_eq!(
        apply_calls(&s)[1],
        serde_json::json!({"id": "r1", "accept": []})
    );
    s.stop().await;
}

#[tokio::test]
async fn review_accept_unknown_key_fails_locally() {
    let chats = FakeChats::default();
    seed(&chats);
    chats.state.lock().unwrap().review = Some(review_with(2));
    let s = stand(fast(), chats).await;
    connected(&s).await;
    let resp = copy_source(&s)
        .handle(&apply_req(&["junk", "bogus"], &[]))
        .await;
    let (text, failed) = ctl::render(&resp);
    assert!(failed, "{text}");
    assert!(
        text.contains("bogus") && text.contains("junk, compress"),
        "{text}"
    );
    assert!(apply_calls(&s).is_empty(), "the host must not be called");
    // no review at all
    s.chats.state.lock().unwrap().review = None;
    let resp = copy_source(&s).handle(&apply_req(&["junk"], &[])).await;
    assert_eq!(ctl::render(&resp), (CHANGED.into(), true));
    s.stop().await;
}

#[tokio::test]
async fn review_offline_fails_fast() {
    let chats = FakeChats::default();
    seed(&chats);
    chats.state.lock().unwrap().review = Some(review_with(2));
    let mut s = stand(fast(), chats).await;
    wait_until("mirror", || s.store.rev() == 3).await;
    host_down(&mut s).await;
    for req in [apply_req(&["junk"], &[]), Request::HistoryReview] {
        let started = Instant::now();
        let resp = copy_source(&s).handle(&req).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        let (text, failed) = ctl::render(&resp);
        assert!(failed && text.contains("host unreachable"), "{text}");
    }
    s.client.stop().await.unwrap();
}

#[tokio::test]
async fn review_apply_for_a_replaced_review_does_nothing() {
    let chats = FakeChats::default();
    seed(&chats);
    // the user saw r1, the host has r2 by now
    let mut newer = review_with(2);
    newer["id"] = "r2".into();
    chats.state.lock().unwrap().review = Some(newer);
    let s = stand(fast(), chats).await;
    connected(&s).await;
    for req in [apply_req(&["junk"], &[]), apply_req(&[], &[])] {
        let resp = copy_source(&s).handle(&req).await;
        assert_eq!(ctl::render(&resp), (CHANGED.into(), true));
    }
    assert!(apply_calls(&s).is_empty(), "nothing may reach the host");
    s.stop().await;
}
