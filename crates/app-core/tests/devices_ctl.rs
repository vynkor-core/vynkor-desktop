mod support;

use std::path::Path;

use app_core::agent_link::AgentLink;
use app_core::config::AppRole;
use app_core::ctl::{self, CtlServer};
use app_core::devices::Devices;
use app_core::status::{diagnose, LocalFacts};
use app_core::voice::VoiceHandle;
use ipc_local::{Request, Response};
use support::{kernel, secret};
use tokio::sync::watch;

/// a ctl server with no kernel; `devices` only in host role
async fn bare(sock: &Path, devices: Option<Devices>) -> watch::Sender<app_core::status::AppState> {
    let link = AgentLink::spawn(
        "/nonexistent/vyn.sock".into(),
        None,
        watch::channel(vynkor::bridge::BridgeStatus::Disabled).1,
    );
    let voice = VoiceHandle::text_only(link, platform::headless(), "off in tests");
    let state = diagnose(
        AppRole::Client,
        &vynkor::bridge::BridgeStatus::Disabled,
        "",
        &LocalFacts {
            tailscale_up: false,
        },
    );
    let (tx, rx) = watch::channel(state);
    let mut srv = CtlServer::bind(sock).unwrap();
    if let Some(d) = devices {
        srv = srv.with_devices(d);
    }
    tokio::spawn(srv.serve(rx, voice));
    tx
}

#[tokio::test]
async fn client_role_refuses_device_requests() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let _tx = bare(&sock, None).await;
    for req in [
        Request::DeviceList,
        Request::DeviceRevoke { id: "d".into() },
        Request::PairStart {
            name: "x".into(),
            preset: "user".into(),
        },
        Request::PairStatus {
            ticket_id: "t".into(),
        },
    ] {
        assert_eq!(
            ctl::request(&sock, &req).await.unwrap(),
            Response::Error {
                message: "devices are managed on the host".into()
            }
        );
    }
}

#[tokio::test]
async fn host_lists_devices_over_ctl_and_reconnect_is_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let kcfg = kernel(dir.path(), &secret());
    std::fs::create_dir_all(&kcfg.data_dir).unwrap();
    let _tx = bare(&sock, Devices::open(&kcfg)).await;
    assert_eq!(
        ctl::request(&sock, &Request::DeviceList).await.unwrap(),
        Response::Devices {
            rows: vec![],
            unreadable: 0
        }
    );
    assert_eq!(
        ctl::request(&sock, &Request::Reconnect).await.unwrap(),
        Response::Error {
            message: "no host connection in host role".into()
        }
    );
    let (text, failed) = ctl::render(&Response::Devices {
        rows: vec![],
        unreadable: 2,
    });
    assert!(!failed);
    assert!(text.contains("2 entry unreadable"), "{text}");
}
