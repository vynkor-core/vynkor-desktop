use std::path::Path;
use std::sync::{Arc, Mutex};

use app_core::agent_link::AgentLink;
use app_core::config::AppRole;
use app_core::ctl::{self, CtlServer};
use app_core::plugins_api::{ApiError, Control, PluginRow, PluginsBackend, Scope};
use app_core::status::{diagnose, LocalFacts};
use app_core::voice::VoiceHandle;
use ipc_local::{Request, Response};
use tokio::sync::{mpsc, watch};
use voice::VoicePhase;

/// answers from a table; the host's side can be made to fail
#[derive(Default)]
struct Fake {
    host_error: Option<ApiError>,
    calls: Mutex<Vec<String>>,
}

fn row(id: &str, device: &str) -> PluginRow {
    PluginRow {
        id: id.into(),
        state: "registered".into(),
        device_id: device.into(),
        permissions: vec![],
        failure: None,
    }
}

#[async_trait::async_trait]
impl PluginsBackend for Fake {
    async fn list(&self, scope: Scope) -> Result<Vec<PluginRow>, ApiError> {
        match (scope, &self.host_error) {
            (Scope::Host, Some(e)) => Err(e.clone()),
            (Scope::Host, None) => Ok(vec![row("remote", "host")]),
            (Scope::Local, _) => Ok(vec![row("agent", "local"), row("chats", "local")]),
        }
    }
    async fn logs(&self, scope: Scope, id: &str, lines: u32) -> Result<Vec<String>, ApiError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("logs {} {id} {lines}", scope.as_str()));
        Ok(vec!["a".into(), "b".into()])
    }
    async fn control(&self, scope: Scope, id: &str, op: Control) -> Result<(), ApiError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{} {} {id}", op.as_str(), scope.as_str()));
        Ok(())
    }
}

fn server(sock: &Path, backend: Fake) -> (Arc<Fake>, mpsc::Receiver<voice::VoiceCmd>) {
    let backend = Arc::new(backend);
    let link = AgentLink::spawn(
        "/nonexistent/vyn.sock".into(),
        None,
        watch::channel(vynkor::bridge::BridgeStatus::Disabled).1,
    );
    let state = diagnose(
        AppRole::Host,
        &vynkor::bridge::BridgeStatus::Disabled,
        "",
        &LocalFacts {
            tailscale_up: false,
        },
    );
    let (cmds, rx) = mpsc::channel(4);
    let (phase_tx, phase_rx) = watch::channel(VoicePhase::Idle);
    std::mem::forget(phase_tx);
    let voice = VoiceHandle::ready(cmds, phase_rx, link, platform::headless());
    let srv = CtlServer::bind(sock).unwrap().with_plugins(backend.clone());
    tokio::spawn(srv.serve(watch::channel(state).1, voice));
    (backend, rx)
}

#[tokio::test]
async fn list_local_and_host() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let _k = server(&sock, Fake::default());
    for (scope, ids) in [("local", vec!["agent", "chats"]), ("host", vec!["remote"])] {
        let r = ctl::request(
            &sock,
            &Request::PluginList {
                scope: scope.into(),
            },
        )
        .await
        .unwrap();
        let Response::Plugins { scope: s, rows } = r else {
            panic!("{r:?}")
        };
        assert_eq!(s, scope);
        let got: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(got, ids);
    }
}

#[tokio::test]
async fn error_text_reaches_ctl() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let _k = server(
        &sock,
        Fake {
            host_error: Some(ApiError::Forbidden {
                grant: "plugins.view",
            }),
            ..Fake::default()
        },
    );
    let r = ctl::request(
        &sock,
        &Request::PluginList {
            scope: "host".into(),
        },
    )
    .await
    .unwrap();
    let Response::Error { message } = &r else {
        panic!("{r:?}")
    };
    assert!(message.contains("--add plugins.view"), "{message}");
    assert!(ctl::render(&r).1, "an error exits non-zero");

    // junk scopes and ops are refused before the backend sees them
    let r = ctl::request(&sock, &Request::PluginList { scope: "x".into() })
        .await
        .unwrap();
    assert!(matches!(r, Response::Error { .. }));
    let r = ctl::request(
        &sock,
        &Request::PluginControl {
            scope: "local".into(),
            id: "agent".into(),
            action: "explode".into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(r, Response::Error { .. }));
}

#[tokio::test]
async fn logs_and_control_reach_the_backend() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let (fake, _rx) = server(&sock, Fake::default());
    let r = ctl::request(
        &sock,
        &Request::PluginLogs {
            scope: "local".into(),
            id: "agent".into(),
            lines: 200,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        r,
        Response::Lines {
            lines: vec!["a".into(), "b".into()]
        }
    );
    let r = ctl::request(
        &sock,
        &Request::PluginControl {
            scope: "host".into(),
            id: "chats".into(),
            action: "restart".into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(r, Response::Ok { .. }), "{r:?}");
    assert_eq!(
        *fake.calls.lock().unwrap(),
        ["logs local agent 200", "restart host chats"]
    );
}

#[tokio::test]
async fn without_a_backend_plugins_are_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let srv = CtlServer::bind(&sock).unwrap();
    let link = AgentLink::spawn(
        "/nonexistent/vyn.sock".into(),
        None,
        watch::channel(vynkor::bridge::BridgeStatus::Disabled).1,
    );
    let state = diagnose(
        AppRole::Host,
        &vynkor::bridge::BridgeStatus::Disabled,
        "",
        &LocalFacts {
            tailscale_up: false,
        },
    );
    let voice = VoiceHandle::text_only(link, platform::headless(), "off");
    tokio::spawn(srv.serve(watch::channel(state).1, voice));
    let r = ctl::request(
        &sock,
        &Request::PluginList {
            scope: "local".into(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(r, Response::Error { .. }), "{r:?}");
}
