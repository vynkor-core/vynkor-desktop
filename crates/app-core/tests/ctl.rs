mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::config::{AppRole, LoadedConfig};
use app_core::ctl::{self, CtlServer};
use app_core::kernel::{kernel_config, KernelHandle};
use app_core::status::{self, diagnose, LocalFacts};
use app_core::voice::VoiceHandle;
use ipc_local::{Request, Response};
use support::{kernel, loaded, secret, serve_agent};
use tokio::sync::{mpsc, watch};
use voice::VoicePhase;

/// the app's run() minus signals and the real platform
async fn app(cfg: &LoadedConfig, sock: &Path) -> KernelHandle {
    let server = CtlServer::bind(sock).unwrap();
    let k = KernelHandle::start(cfg).await.unwrap();
    let kcfg = kernel_config(cfg);
    let link = AgentLink::spawn(
        k.socket_path.clone(),
        LinkAuth::from_kernel(&kcfg),
        k.status.clone(),
    );
    let host = status::bridge_host(&kcfg);
    let first = diagnose(
        cfg.desktop.role,
        &k.status.borrow(),
        &host,
        &LocalFacts {
            tailscale_up: false,
        },
    );
    let (tx, rx) = watch::channel(first);
    tokio::spawn(status::run_status(
        cfg.desktop.role,
        host,
        k.status.clone(),
        platform::headless(),
        tx,
    ));
    let voice = VoiceHandle::text_only(link, platform::headless(), "off in tests");
    tokio::spawn(server.serve(rx, voice));
    k
}

#[tokio::test]
async fn ctl_status_in_host_role() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("run/ctl.sock");
    let k = app(&loaded(kernel(dir.path(), &secret()), AppRole::Host), &sock).await;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&sock), 0o600);
    assert_eq!(mode(sock.parent().unwrap()), 0o700);
    assert_eq!(
        ctl::request(&sock, &Request::Status).await.unwrap(),
        Response::Status {
            role: "host".into(),
            health: "ok".into(),
            title: "Host is running".into(),
            body: String::new(),
            listening: false,
            voice: "unavailable: off in tests".into(),
        }
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn ctl_say_returns_answer() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let s = secret();
    let k = app(&loaded(kernel(dir.path(), &s), AppRole::Host), &sock).await;
    let ksock = k.socket_path.clone();
    tokio::spawn(async move { serve_agent(&ksock, &s).await });
    // no voice loop: the turn still reaches the agent, silently
    let say = Request::Say {
        text: "hi".into(),
        speak: true,
    };
    // the link and the fake agent come up asynchronously
    let mut resp = ctl::request(&sock, &say).await.unwrap();
    for _ in 0..50 {
        if matches!(&resp, Response::Turn { outcome, .. } if outcome == "answer") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        resp = ctl::request(&sock, &say).await.unwrap();
    }
    assert_eq!(
        resp,
        Response::Turn {
            outcome: "answer".into(),
            text: "ok".into(),
            goal_id: None,
            session_id: None,
        }
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn chat_send_reply_carries_session_id() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let s = secret();
    let k = app(&loaded(kernel(dir.path(), &s), AppRole::Host), &sock).await;
    let ksock = k.socket_path.clone();
    tokio::spawn(async move { serve_agent(&ksock, &s).await });
    let send = Request::ChatSend {
        session_id: Some("C1".into()),
        text: "hi".into(),
        title: None,
    };
    let mut resp = ctl::request(&sock, &send).await.unwrap();
    for _ in 0..50 {
        if matches!(&resp, Response::Turn { outcome, .. } if outcome == "answer") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        resp = ctl::request(&sock, &send).await.unwrap();
    }
    assert_eq!(
        resp,
        Response::Turn {
            outcome: "answer".into(),
            text: "ok".into(),
            goal_id: None,
            session_id: Some("S1".into()),
        }
    );
    assert_eq!(
        ctl::render(&resp),
        ("ok\nsession: S1".into(), false),
        "ctl chat prints the session"
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn resume_by_goal_id() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let s = secret();
    let k = app(&loaded(kernel(dir.path(), &s), AppRole::Host), &sock).await;
    let ksock = k.socket_path.clone();
    tokio::spawn(async move { serve_agent(&ksock, &s).await });
    let ask = Request::Resume {
        goal_id: "g2".into(),
        approve: true,
        all: false,
    };
    let mut resp = ctl::request(&sock, &ask).await.unwrap();
    for _ in 0..50 {
        if matches!(&resp, Response::Turn { outcome, .. } if outcome == "answer") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        resp = ctl::request(&sock, &ask).await.unwrap();
    }
    assert_eq!(ctl::render(&resp), ("launched".into(), false));
    let no = ctl::request(
        &sock,
        &Request::Resume {
            goal_id: "g2".into(),
            approve: false,
            all: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(ctl::render(&no), ("declined".into(), false));
    k.stop().await.unwrap();
}

/// three deletes in one request: one question at a time, or one for all of them
#[tokio::test]
async fn a_yes_for_the_whole_request_asks_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let s = secret();
    let k = app(&loaded(kernel(dir.path(), &s), AppRole::Host), &sock).await;
    let ksock = k.socket_path.clone();
    tokio::spawn(async move { serve_agent(&ksock, &s).await });
    let start = Request::ChatSend {
        session_id: None,
        text: "clean".into(),
        title: None,
    };
    let goal = |r: &Response| match r {
        Response::Turn {
            outcome, goal_id, ..
        } if outcome == "needs_confirmation" => goal_id.clone(),
        _ => None,
    };
    let mut resp = ctl::request(&sock, &start).await.unwrap();
    for _ in 0..50 {
        if goal(&resp).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        resp = ctl::request(&sock, &start).await.unwrap();
    }
    assert_eq!(goal(&resp).as_deref(), Some("g3#1"));
    let yes = |all| Request::Resume {
        goal_id: "g3#1".into(),
        approve: true,
        all,
    };
    // once: the next one is asked about
    let resp = ctl::request(&sock, &yes(false)).await.unwrap();
    assert_eq!(goal(&resp).as_deref(), Some("g3#2"));
    let resp = ctl::request(&sock, &yes(true)).await.unwrap();
    assert_eq!(ctl::render(&resp), ("all gone".into(), false));
    k.stop().await.unwrap();
}

/// a host whose voice loop sits in `phase`; returns the loop's command queue
fn idle_server(sock: &Path, phase: VoicePhase) -> mpsc::Receiver<voice::VoiceCmd> {
    let server = CtlServer::bind(sock).unwrap();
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
    let (phase_tx, phase_rx) = watch::channel(phase);
    // keep the phase alive for the test's lifetime
    std::mem::forget(phase_tx);
    let voice = VoiceHandle::ready(cmds, phase_rx, link, platform::headless());
    tokio::spawn(server.serve(watch::channel(state).1, voice));
    rx
}

#[tokio::test]
async fn ctl_status_reports_listening() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let _cmds = idle_server(&sock, VoicePhase::Listening);
    let resp = ctl::request(&sock, &Request::Status).await.unwrap();
    assert!(
        matches!(
            resp,
            Response::Status {
                listening: true,
                ..
            }
        ),
        "{resp:?}"
    );
    assert_eq!(
        ctl::render(&resp),
        ("Host is running (listening)".into(), false)
    );
}

#[tokio::test]
async fn ctl_ptt_and_confirm_reach_the_voice_loop() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let mut cmds = idle_server(&sock, VoicePhase::Speaking);
    let resp = ctl::request(&sock, &Request::Ptt { start: true })
        .await
        .unwrap();
    assert_eq!(
        resp,
        Response::Ok {
            message: "listening".into()
        }
    );
    assert!(matches!(cmds.recv().await, Some(voice::VoiceCmd::PttStart)));
    // the loop answers the confirmation
    let sock2 = sock.clone();
    let asked =
        tokio::spawn(
            async move { ctl::request(&sock2, &Request::Confirm { approve: true }).await },
        );
    match cmds.recv().await {
        Some(voice::VoiceCmd::Confirm { approve, reply, .. }) => {
            assert!(approve);
            reply.send(voice::AgentReply::Declined).unwrap();
        }
        _ => panic!("expected a confirm"),
    }
    let resp = asked.await.unwrap().unwrap();
    assert_eq!(ctl::render(&resp), ("declined".into(), false));
    // status names the phase
    let resp = ctl::request(&sock, &Request::Status).await.unwrap();
    assert_eq!(
        ctl::render(&resp),
        ("Host is running (voice: speaking)".into(), false)
    );
}

#[tokio::test]
async fn ctl_ptt_before_voice_is_ready_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let server = CtlServer::bind(&sock).unwrap();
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
    let voice = VoiceHandle::text_only(link, platform::headless(), "no microphone");
    tokio::spawn(server.serve(watch::channel(state).1, voice));
    let resp = ctl::request(&sock, &Request::Ptt { start: true })
        .await
        .unwrap();
    assert_eq!(
        ctl::render(&resp),
        (
            "voice is not ready: unavailable: no microphone".into(),
            true
        )
    );
}

#[tokio::test]
async fn live_socket_is_not_stolen() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let _cmds = idle_server(&sock, VoicePhase::Idle);
    let err = CtlServer::bind(&sock).err().expect("second bind must fail");
    assert!(
        format!("{err:#}").contains("another vynkor-desktop is serving"),
        "{err:#}"
    );
    // the first app still answers
    assert!(matches!(
        ctl::request(&sock, &Request::Status).await.unwrap(),
        Response::Status { .. }
    ));
}

#[tokio::test]
async fn stale_socket_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
    assert!(sock.exists());
    let _cmds = idle_server(&sock, VoicePhase::Idle);
    assert!(matches!(
        ctl::request(&sock, &Request::Status).await.unwrap(),
        Response::Status { .. }
    ));
}

#[tokio::test]
async fn shared_socket_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
    let err = CtlServer::bind(&shared.join("ctl.sock"))
        .err()
        .expect("world-writable dir must be refused");
    assert!(
        format!("{err:#}").contains("not writable by others"),
        "{err:#}"
    );
}

#[tokio::test]
async fn dropped_server_removes_socket() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    drop(CtlServer::bind(&sock).unwrap());
    assert!(!sock.exists());
}

#[test]
fn ctl_without_app_names_path() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let cfg = dir.path().join("config.yaml");
    std::fs::write(
        &cfg,
        format!("desktop:\n  ctl_socket: {}\n", sock.display()),
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_vynkor-desktop"))
        .args(["--config", cfg.to_str().unwrap(), "ctl", "status"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&format!(
            "vynkor-desktop is not running (no socket at {})",
            sock.display()
        )),
        "{err}"
    );
}

#[tokio::test]
async fn secret_set_value_not_in_ctl_response() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let s = secret();
    let k = app(&loaded(kernel(dir.path(), &s), AppRole::Host), &sock).await;
    let fake = support::FakeSecrets::default();
    let (ksock, f) = (k.socket_path.clone(), fake.clone());
    tokio::spawn(async move { support::serve_secrets(&ksock, &s, f).await });
    let req = Request::SecretSet {
        name: "voice_openai_key".into(),
        value: "sk-very-secret".into(),
    };
    // the link and the fake plugin come up in the background
    let mut resp = ctl::request(&sock, &req).await.unwrap();
    for _ in 0..50 {
        if matches!(resp, Response::Ok { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        resp = ctl::request(&sock, &req).await.unwrap();
    }
    assert_eq!(
        resp,
        Response::Ok {
            message: "stored voice_openai_key".into()
        }
    );
    assert_eq!(
        fake.vault
            .lock()
            .unwrap()
            .get("voice_openai_key")
            .map(String::as_str),
        Some("sk-very-secret")
    );
    k.stop().await.unwrap();
}

#[tokio::test]
async fn request_within_gives_up_on_a_socket_that_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ctl.sock");
    let l = tokio::net::UnixListener::bind(&sock).unwrap();
    // accepts, reads nothing, answers nothing
    tokio::spawn(async move {
        let mut held = vec![];
        while let Ok((c, _)) = l.accept().await {
            held.push(c);
        }
    });
    let e = ctl::request_within(&sock, &Request::OpenWindow, Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(matches!(
        e.downcast_ref::<ctl::CtlError>(),
        Some(ctl::CtlError::TimedOut(_))
    ));
    assert_eq!(
        e.to_string(),
        format!(
            "another vynkor-desktop is running but not responding (socket {})",
            sock.display()
        )
    );
    // no socket at all is a different answer
    let gone = dir.path().join("none.sock");
    let e = ctl::request_within(&gone, &Request::OpenWindow, Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(matches!(
        e.downcast_ref::<ctl::CtlError>(),
        Some(ctl::CtlError::NotRunning(_))
    ));
}
