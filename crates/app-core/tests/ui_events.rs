use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use app_core::agent_link::AgentLink;
use app_core::config::AppRole;
use app_core::ctl::{self, CtlServer};
use app_core::status::{diagnose, AppState, LocalFacts};
use app_core::ui_events::{run_state, UiHub};
use app_core::voice::VoiceHandle;
use ipc_local::{read_msg, write_msg, Event, Request, Response};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::timeout;

fn app_state(title: &str) -> AppState {
    let mut s = diagnose(
        AppRole::Host,
        &vynkor::bridge::BridgeStatus::Disabled,
        "",
        &LocalFacts {
            tailscale_up: false,
        },
    );
    s.title = title.into();
    s
}

/// a server with a hub and no kernel; the state feed is returned
fn server(sock: &Path) -> (Arc<UiHub>, watch::Sender<AppState>, VoiceHandle) {
    let hub = Arc::new(UiHub::new());
    let link = AgentLink::spawn(
        "/nonexistent/vyn.sock".into(),
        None,
        watch::channel(vynkor::bridge::BridgeStatus::Disabled).1,
    );
    let voice = VoiceHandle::text_only(link, platform::headless(), "off in tests");
    let (state_tx, state) = watch::channel(app_state("first"));
    tokio::spawn(run_state(
        hub.clone(),
        state.clone(),
        voice.status_watch(),
        voice.replies_watch(),
        watch::channel(app_core::ui_events::SetupState::default()).1,
    ));
    let srv = CtlServer::bind(sock).unwrap().with_hub(hub.clone());
    tokio::spawn(srv.serve(state, voice.clone()));
    (hub, state_tx, voice)
}

async fn subscribe(sock: &Path) -> UnixStream {
    let mut c = UnixStream::connect(sock).await.unwrap();
    write_msg(&mut c, &Request::Subscribe).await.unwrap();
    c
}

fn title(ev: &Event) -> &str {
    match ev {
        Event::State { title, .. } => title,
        other => panic!("not a state: {other:?}"),
    }
}

#[tokio::test]
async fn subscribe_gets_state_first_then_updates() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let (_hub, state_tx, _voice) = server(&sock);
    // run_state publishes its first state asynchronously
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut c = subscribe(&sock).await;
    let first: Event = timeout(Duration::from_secs(2), read_msg(&mut c))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(title(&first), "first");
    state_tx.send_replace(app_state("second"));
    let next: Event = timeout(Duration::from_secs(2), read_msg(&mut c))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(title(&next), "second");
}

#[tokio::test]
async fn slow_subscriber_does_not_block_requests() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let (hub, _state_tx, _voice) = server(&sock);
    // never reads
    let _slow = subscribe(&sock).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // far more than the socket buffer holds
    for i in 0..30_000 {
        hub.publish(Event::Levels {
            mic: 0.5,
            out: 0.5,
            bass: 0.5,
        });
        if i % 100 == 0 {
            tokio::task::yield_now().await;
        }
    }
    let resp = timeout(
        Duration::from_secs(1),
        ctl::request(&sock, &Request::Status),
    )
    .await
    .expect("ctl answers while a subscriber stalls")
    .unwrap();
    assert!(matches!(resp, Response::Status { .. }));
}

#[tokio::test]
async fn dropped_subscriber_leaves_the_hub() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let (hub, _state_tx, _voice) = server(&sock);
    let c = subscribe(&sock).await;
    for _ in 0..50 {
        if hub.subscribers() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(hub.subscribers(), 1);
    drop(c);
    for _ in 0..50 {
        if hub.subscribers() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("subscriber still counted after disconnect");
}

#[tokio::test]
async fn ui_state_over_ctl() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let _s = server(&sock);
    let get = ctl::request(&sock, &Request::UiStateGet).await.unwrap();
    assert_eq!(
        get,
        Response::UiState {
            state: serde_json::Value::Null
        }
    );
    let set = Request::UiStateSet {
        state: serde_json::json!({"screen": "chats"}),
    };
    assert!(matches!(
        ctl::request(&sock, &set).await.unwrap(),
        Response::Ok { .. }
    ));
    let get = ctl::request(&sock, &Request::UiStateGet).await.unwrap();
    assert_eq!(
        get,
        Response::UiState {
            state: serde_json::json!({"screen": "chats"})
        }
    );
}

#[tokio::test]
async fn show_survives_lag() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let (hub, _state_tx, _voice) = server(&sock);
    let mut c = subscribe(&sock).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let levels = || Event::Levels {
        mic: 0.5,
        out: 0.5,
        bass: 0.5,
    };
    // stall the writer: far more than the socket buffer holds
    for i in 0..30_000 {
        hub.publish(levels());
        if i % 100 == 0 {
            tokio::task::yield_now().await;
        }
    }
    // the show is published while the subscriber is stuck, then pushed out of
    // the hub's queue by newer events
    hub.publish(Event::Show);
    for _ in 0..100 {
        hub.publish(levels());
    }
    let mut seen_show = false;
    while let Ok(Ok(ev)) = timeout(Duration::from_millis(500), read_msg::<_, Event>(&mut c)).await {
        seen_show |= ev == Event::Show;
    }
    assert!(seen_show, "Show was dropped by lag");
}
