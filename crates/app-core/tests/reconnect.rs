mod support;

use std::time::{Duration, Instant};

use app_core::agent_link::AgentLink;
use app_core::config::AppRole;
use app_core::ctl::{self, CtlServer};
use app_core::kernel::KernelHandle;
use app_core::status::{diagnose, LocalFacts};
use app_core::voice::VoiceHandle;
use ipc_local::{Request, Response};
use support::{client_kernel, free_port, loaded, secret};
use tokio::sync::watch;
use vynkor::bridge::BridgeStatus;

/// `ctl reconnect` makes the bridge try again now, not when its backoff ends
#[tokio::test]
async fn reconnect_skips_the_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let dead = format!("http://127.0.0.1:{}", free_port());
    let mut k = KernelHandle::start(&loaded(
        client_kernel(dir.path(), &secret(), dead, None),
        AppRole::Client,
    ))
    .await
    .unwrap();

    let sock = dir.path().join("ctl.sock");
    let link = AgentLink::spawn(
        "/nonexistent/vyn.sock".into(),
        None,
        watch::channel(BridgeStatus::Disabled).1,
    );
    let voice = VoiceHandle::text_only(link, platform::headless(), "off in tests");
    let state = diagnose(
        AppRole::Client,
        &BridgeStatus::Disabled,
        "",
        &LocalFacts {
            tailscale_up: false,
        },
    );
    let srv = CtlServer::bind(&sock)
        .unwrap()
        .with_reconnect(k.retry.clone());
    tokio::spawn(srv.serve(watch::channel(state).1, voice));

    // wait until the next attempt is far enough away to tell the difference
    let waiting = matches!(
        tokio::time::timeout(
        Duration::from_secs(60),
        k.status.wait_for(|s| {
            matches!(s, BridgeStatus::Failed { retry_in, .. } if *retry_in >= Duration::from_secs(4))
        }),
    )
    .await,
        Ok(Ok(_))
    );
    assert!(waiting, "status: {:?}", *k.status.borrow());

    let at = Instant::now();
    assert_eq!(
        ctl::request(&sock, &Request::Reconnect).await.unwrap(),
        Response::Ok {
            message: "reconnecting".into()
        }
    );
    let tried = matches!(
        tokio::time::timeout(
            Duration::from_secs(2),
            k.status
                .wait_for(|s| matches!(s, BridgeStatus::Connecting { .. })),
        )
        .await,
        Ok(Ok(_))
    );
    assert!(
        tried,
        "no attempt after {:?}: {:?}",
        at.elapsed(),
        *k.status.borrow()
    );
    k.stop().await.unwrap();
}
