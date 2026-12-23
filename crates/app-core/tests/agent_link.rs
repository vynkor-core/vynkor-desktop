mod support;

use std::time::{Duration, Instant};

use app_core::agent_link::{AgentLink, LinkAuth, TurnOutcome, TurnSource};
use app_core::config::AppRole;
use app_core::kernel::{kernel_config, KernelHandle};
use support::{
    client_kernel, free_port, kernel, loaded, secret, serve_agent, serve_fake_agent, token,
    FakeAgent,
};
use vynkor::bridge::BridgeStatus;

async fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// the fake agent may still be registering when the link comes up: retry
/// while the turn fails, up to ~2s
async fn settled_turn(link: &AgentLink, text: &str) -> TurnOutcome {
    let mut out = link.turn(text, TurnSource::Voice).await;
    for _ in 0..20 {
        if !matches!(out, TurnOutcome::Failed { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        out = link.turn(text, TurnSource::Voice).await;
    }
    out
}

/// host kernel + fake agent + linked desktop
async fn host_stand(dir: &std::path::Path) -> (KernelHandle, AgentLink, String) {
    let s = secret();
    let cfg = loaded(kernel(dir, &s), AppRole::Host);
    let k = KernelHandle::start(&cfg).await.unwrap();
    let (sock, s2) = (k.socket_path.clone(), s.clone());
    tokio::spawn(async move { serve_agent(&sock, &s2).await });
    let link = AgentLink::spawn(
        k.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        k.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    (k, link, s)
}

#[tokio::test]
async fn turn_returns_final_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (k, link, _) = host_stand(dir.path()).await;
    let out = settled_turn(&link, "hi").await;
    assert_eq!(
        out,
        TurnOutcome::Answer {
            goal_id: "g1".into(),
            text: "ok".into()
        }
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn needs_confirmation_then_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (k, link, _) = host_stand(dir.path()).await;
    let out = settled_turn(&link, "confirm").await;
    assert_eq!(
        out,
        TurnOutcome::NeedsConfirmation {
            goal_id: "g2".into(),
            tool: "launcher.launch_app".into()
        }
    );
    assert_eq!(
        link.resume("g2", true).await,
        TurnOutcome::Answer {
            goal_id: "g2".into(),
            text: "launched".into()
        }
    );
    assert_eq!(
        link.resume("g2", false).await,
        TurnOutcome::Declined {
            goal_id: "g2".into()
        }
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn turn_without_host_fails_fast() {
    let dir = tempfile::tempdir().unwrap();
    let dead = format!("http://127.0.0.1:{}", free_port());
    let cfg = loaded(
        client_kernel(dir.path(), &secret(), dead, None),
        AppRole::Client,
    );
    let k = KernelHandle::start(&cfg).await.unwrap();
    let link = AgentLink::spawn(
        k.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        k.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    let started = Instant::now();
    let out = link.turn("hi", TurnSource::Voice).await;
    assert!(started.elapsed() < Duration::from_secs(1));
    match out {
        TurnOutcome::Failed { message } => {
            assert!(message.contains("host not connected"), "{message}")
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    k.stop().await.unwrap();
}

#[tokio::test]
async fn link_reconnects_after_drop() {
    let dir = tempfile::tempdir().unwrap();
    let (k, link, s) = host_stand(dir.path()).await;
    let cfg = loaded(kernel(dir.path(), &s), AppRole::Host);
    k.stop().await.unwrap();
    wait_until("link to notice the drop", || !link.is_connected()).await;

    // same socket path, fresh kernel and agent
    let mut cfg2 = cfg;
    cfg2.kernel.port = free_port();
    let k2 = KernelHandle::start(&cfg2).await.unwrap();
    let (sock, s2) = (k2.socket_path.clone(), s.clone());
    tokio::spawn(async move { serve_agent(&sock, &s2).await });
    wait_until("link to reconnect", || link.is_connected()).await;

    let out = settled_turn(&link, "hi").await;
    assert!(matches!(out, TurnOutcome::Answer { .. }), "{out:?}");
    k2.stop().await.unwrap();
}

/// the D2.1 spike, secured: `desktop` is neither in `plugins:` nor mirrored,
/// so its goal_start falls through the client kernel to the host's agent
#[tokio::test]
async fn relayed_turn_reaches_host_agent() {
    assert_eq!(
        relayed_turn("desktop").await,
        TurnOutcome::Answer {
            goal_id: "g1".into(),
            text: "ok".into()
        }
    );
}

/// the host sees the caller as `laptop.desktop`; a policy without it refuses
#[tokio::test]
async fn relayed_turn_obeys_host_device_callers() {
    let out = relayed_turn("other").await;
    assert!(matches!(out, TurnOutcome::Failed { .. }), "{out:?}");
}

/// host + paired client kernel, host `device_callers: {laptop: [allowed]}`
async fn relayed_turn(allowed: &str) -> TurnOutcome {
    let hdir = tempfile::tempdir().unwrap();
    let cdir = tempfile::tempdir().unwrap();
    let hs = secret();
    let mut host_cfg = kernel(hdir.path(), &hs);
    host_cfg.device_callers = Some([("laptop".to_string(), vec![allowed.to_string()])].into());
    let host_url = format!("http://127.0.0.1:{}", host_cfg.port);
    // pair the laptop as `vyn device pair` would: the bridge MACs with the device secret
    std::fs::create_dir_all(&host_cfg.data_dir).unwrap();
    let device_secret = vynkor::auth::device_store::DeviceStore::new(&host_cfg.data_dir, &hs)
        .issue("laptop", "laptop", 3600, None)
        .unwrap();
    let host = KernelHandle::start(&loaded(host_cfg, AppRole::Host))
        .await
        .unwrap();
    let (sock, hs2) = (host.socket_path.clone(), hs.clone());
    tokio::spawn(async move { serve_agent(&sock, &hs2).await });

    let cfg = loaded(
        client_kernel(
            cdir.path(),
            &secret(),
            host_url,
            Some((token(&hs, "laptop"), device_secret)),
        ),
        AppRole::Client,
    );
    let mut client = KernelHandle::start(&cfg).await.unwrap();
    let up = tokio::time::timeout(
        Duration::from_secs(10),
        client
            .status
            .wait_for(|s| matches!(s, BridgeStatus::Connected { .. })),
    )
    .await
    .is_ok();
    assert!(up, "bridge never connected: {:?}", *client.status.borrow());

    let link = AgentLink::spawn(
        client.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        client.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    let out = settled_turn(&link, "hi").await;
    client.stop().await.unwrap();
    host.stop().await.unwrap();
    out
}

/// host stand whose agent is `fake`
async fn host_stand_with(dir: &std::path::Path, fake: FakeAgent) -> (KernelHandle, AgentLink) {
    let s = secret();
    let cfg = loaded(kernel(dir, &s), AppRole::Host);
    let k = KernelHandle::start(&cfg).await.unwrap();
    let sock = k.socket_path.clone();
    tokio::spawn(async move { serve_fake_agent(&sock, &s, fake).await });
    let link = AgentLink::spawn(
        k.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        k.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    (k, link)
}

#[tokio::test]
async fn second_turn_carries_session_from_first() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    assert!(matches!(
        settled_turn(&link, "one").await,
        TurnOutcome::Answer { .. }
    ));
    link.turn("two", TurnSource::Voice).await;
    let starts = fake.starts();
    let last = starts.last().unwrap();
    assert_eq!(last["goal"], "two");
    assert_eq!(last["session_id"], "S1");
    assert_eq!(last["kind"], "voice");
    assert_eq!(last["source"], "voice");
    // the very first turn had nothing to carry
    assert!(starts
        .iter()
        .all(|p| p["goal"] != "one" || p.get("session_id").is_none()));
    k.stop().await.unwrap();
}

#[tokio::test]
async fn missing_session_in_reply_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    settled_turn(&link, "one").await;
    // an old agent (field absent), then a chats outage (null)
    for reply in [None, Some(serde_json::Value::Null)] {
        *fake.session_reply.lock().unwrap() = Some(serde_json::json!("S1"));
        link.turn("remember", TurnSource::Voice).await;
        *fake.session_reply.lock().unwrap() = reply;
        let out = link.turn("forget", TurnSource::Voice).await;
        assert!(matches!(out, TurnOutcome::Answer { .. }), "{out:?}");
        link.turn("after", TurnSource::Voice).await;
        let starts = fake.starts();
        assert!(
            starts.last().unwrap().get("session_id").is_none(),
            "stale session id sent: {starts:?}"
        );
    }
    k.stop().await.unwrap();
}

#[tokio::test]
async fn ctl_and_voice_share_session() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    let mut out = link.turn("typed", TurnSource::Ctl).await;
    for _ in 0..20 {
        if !matches!(out, TurnOutcome::Failed { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        out = link.turn("typed", TurnSource::Ctl).await;
    }
    link.turn("spoken", TurnSource::Voice).await;
    let starts = fake.starts();
    let typed = starts.iter().find(|p| p["goal"] == "typed").unwrap();
    assert_eq!(typed["source"], "ctl");
    assert_eq!(typed["kind"], "voice");
    let spoken = starts.iter().find(|p| p["goal"] == "spoken").unwrap();
    assert_eq!(spoken["session_id"], "S1");
    assert_eq!(spoken["source"], "voice");
    k.stop().await.unwrap();
}

#[tokio::test]
async fn agent_error_clears_session() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    settled_turn(&link, "one").await;
    let out = link.turn("boom", TurnSource::Voice).await;
    assert!(matches!(out, TurnOutcome::Failed { .. }), "{out:?}");
    link.turn("after", TurnSource::Voice).await;
    let starts = fake.starts();
    let boom = starts.iter().find(|p| p["goal"] == "boom").unwrap();
    assert_eq!(
        boom["session_id"], "S1",
        "the failing turn still carried it"
    );
    assert!(
        starts.last().unwrap().get("session_id").is_none(),
        "session kept after an agent-side error: {starts:?}"
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn forget_session_starts_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    settled_turn(&link, "one").await;
    link.forget_session("other");
    link.turn("same", TurnSource::Voice).await;
    link.forget_session("S1");
    link.turn("fresh", TurnSource::Voice).await;
    let starts = fake.starts();
    let get = |g: &str| starts.iter().find(|p| p["goal"] == g).unwrap().clone();
    assert_eq!(get("same")["session_id"], "S1");
    assert!(get("fresh").get("session_id").is_none());
    k.stop().await.unwrap();
}

#[tokio::test]
async fn concurrent_turns_share_one_session() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    fake.delay_ms
        .store(300, std::sync::atomic::Ordering::SeqCst);
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    // let the fake finish registering, then drop what that probe taught the link
    settled_turn(&link, "warmup").await;
    link.forget_session("S1");
    let (a, b) = tokio::join!(
        link.turn("a", TurnSource::Voice),
        link.turn("b", TurnSource::Ctl)
    );
    assert!(matches!(a, TurnOutcome::Answer { .. }) && matches!(b, TurnOutcome::Answer { .. }));
    let starts = fake.starts();
    let with_session = |g: &str| {
        starts
            .iter()
            .find(|p| p["goal"] == g)
            .unwrap()
            .get("session_id")
            .is_some()
    };
    assert!(
        with_session("a") != with_session("b"),
        "exactly the second turn must carry the first one's session: {starts:?}"
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn typed_turn_reports_ctl_source() {
    use app_core::voice::LinkAgent;
    use voice::Agent;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    settled_turn(&link, "warm").await;
    let agent = LinkAgent::new(link);
    agent.typed_turn("typed").await;
    agent.turn("spoken").await;
    let starts = fake.starts();
    let get = |g: &str| starts.iter().find(|p| p["goal"] == g).unwrap().clone();
    assert_eq!(get("typed")["source"], "ctl");
    assert_eq!(get("spoken")["source"], "voice");
    k.stop().await.unwrap();
}

/// the fake agent may still be registering: retry a chat turn while it fails
async fn settled_chat(
    link: &AgentLink,
    text: &str,
    session: Option<&str>,
) -> (TurnOutcome, Option<String>) {
    let mut out = link.chat_turn(text, session).await;
    for _ in 0..20 {
        if !matches!(out.0, TurnOutcome::Failed { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        out = link.chat_turn(text, session).await;
    }
    out
}

#[tokio::test]
async fn chat_turn_passes_session_and_kind() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    let (out, sid) = settled_chat(&link, "hello", Some("CHAT7")).await;
    assert!(matches!(out, TurnOutcome::Answer { .. }), "{out:?}");
    assert_eq!(sid.as_deref(), Some("S1"), "the reply's session comes back");
    link.chat_turn("fresh", None).await;
    let starts = fake.starts();
    let hello = starts.iter().find(|p| p["goal"] == "hello").unwrap();
    assert_eq!(hello["kind"], "chat");
    assert_eq!(hello["source"], "app");
    assert_eq!(hello["session_id"], "CHAT7");
    let fresh = starts.iter().find(|p| p["goal"] == "fresh").unwrap();
    assert!(fresh.get("session_id").is_none(), "no session: a new chat");
    k.stop().await.unwrap();
}

#[tokio::test]
async fn chat_turn_does_not_touch_voice_session() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeAgent::default();
    let (k, link) = host_stand_with(dir.path(), fake.clone()).await;
    // the voice conversation is S1
    settled_turn(&link, "voice one").await;
    // a chat turn answers with another session
    *fake.session_reply.lock().unwrap() = Some(serde_json::json!("OTHER"));
    let (out, sid) = link.chat_turn("typed", Some("OTHER")).await;
    assert!(matches!(out, TurnOutcome::Answer { .. }), "{out:?}");
    assert_eq!(sid.as_deref(), Some("OTHER"));
    // a failing chat turn does not reset it either
    link.chat_turn("boom", Some("OTHER")).await;
    *fake.session_reply.lock().unwrap() = Some(serde_json::json!("S1"));
    link.turn("voice two", TurnSource::Voice).await;
    let starts = fake.starts();
    let two = starts.iter().find(|p| p["goal"] == "voice two").unwrap();
    assert_eq!(two["session_id"], "S1", "{starts:?}");
    k.stop().await.unwrap();
}

#[tokio::test]
async fn cancel_chat_overtakes_the_running_turn() {
    let dir = tempfile::tempdir().unwrap();
    let s = secret();
    let cfg = loaded(kernel(dir.path(), &s), AppRole::Host);
    let k = KernelHandle::start(&cfg).await.unwrap();
    let (sock, s2) = (k.socket_path.clone(), s.clone());
    tokio::spawn(async move { support::serve_cancellable_agent(&sock, &s2).await });
    let link = AgentLink::spawn(
        k.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        k.status.clone(),
    );
    wait_until("desktop link", || link.is_connected()).await;
    assert_eq!(link.cancel_chat().await, Ok(false), "nothing in flight");
    // the fake agent may still be registering: retry until the turn is parked
    let turn = {
        let link = link.clone();
        tokio::spawn(async move { link.chat_turn("long", None).await })
    };
    let started = Instant::now();
    let mut cancelled = false;
    while !cancelled {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never cancelled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancelled = link.cancel_chat().await == Ok(true);
    }
    let (out, _) = tokio::time::timeout(Duration::from_secs(5), turn)
        .await
        .expect("the turn ends right after the cancel")
        .unwrap();
    assert_eq!(
        out,
        TurnOutcome::Cancelled {
            goal_id: "g9".into()
        }
    );
    assert_eq!(
        link.cancel_chat().await,
        Ok(false),
        "key cleared after the turn"
    );
    k.stop().await.unwrap();
}
