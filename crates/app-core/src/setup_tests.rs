//! `Setup` against a stub host: joining by link, restarting.

use ipc_local::Response;

use crate::config;
use crate::join::tests::{host, link, self_signed};
use crate::local_settings;
use crate::setup::Setup;

/// a setup whose data dir is inside the temp dir and which has one local plugin
fn setup() -> (tempfile::TempDir, Setup) {
    setup_with("plugins:\n  - {id: stub, binary: /bin/sleep}\n")
}

fn setup_with(extra: &str) -> (tempfile::TempDir, Setup) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("config.yaml");
    std::fs::write(
        &p,
        format!("data_dir: {}\n{extra}", d.path().join("data").display()),
    )
    .unwrap();
    let s = Setup::new(&config::load(&p).unwrap());
    (d, s)
}

#[tokio::test]
async fn join_saves_bridge_and_client_role() {
    let (cert, key) = self_signed();
    let (ws, _) = host(&cert, &key).await;
    let (d, s) = setup();
    let r = s.join(&link(&ws, "good", Some(&cert)), "me").await;
    assert_eq!(
        r,
        Response::Ok {
            message: "restart required".into()
        }
    );
    let saved = s.saved().unwrap();
    assert_eq!(saved.role, Some(config::AppRole::Client));
    assert_eq!(saved.onboarding.as_deref(), Some("done"));
    let cfg = config::load(&d.path().join("config.yaml")).unwrap();
    let b = crate::kernel::kernel_config(&cfg).bridge.expect("bridge");
    assert_eq!(b.host_url, ws);
    assert!(b.ca_cert_path.unwrap().exists());
    // the token is bound to the id the host minted: the kernel registers under it
    assert_eq!(
        crate::kernel::kernel_config(&cfg).device_id.as_deref(),
        Some("dev-1")
    );
    // the kernel refuses a client that mirrors nothing: this computer's plugins,
    // on a Mac only the built-in status
    let shared = if cfg!(target_os = "macos") {
        "mac-desktop"
    } else {
        "stub"
    };
    assert_eq!(b.mirror, vec![shared.to_string()]);
    // the credentials are not in what the window can read
    let Response::Settings { data } = s.settings_get() else {
        panic!()
    };
    assert!(!data.to_string().contains("DEVICE-SECRET"));
}

/// a fresh computer has no plugins, and the kernel refuses a client that mirrors nothing
#[tokio::test]
async fn a_client_with_no_plugins_shares_the_built_in_status() {
    let (cert, key) = self_signed();
    let (ws, _) = host(&cert, &key).await;
    let (d, s) = setup_with("");
    let r = s.join(&link(&ws, "good", Some(&cert)), "me").await;
    assert!(matches!(r, Response::Ok { .. }), "{r:?}");
    let kernel = config::load(&d.path().join("config.yaml")).unwrap().kernel;
    assert_eq!(kernel.bridge.unwrap().mirror, [crate::device::ID]);
    assert!(kernel.plugins.iter().any(|p| p.id == crate::device::ID));
}

#[tokio::test]
async fn failed_join_writes_nothing_and_says_why() {
    let (cert, key) = self_signed();
    let (ws, _) = host(&cert, &key).await;
    let (d, s) = setup();
    for (l, text) in [
        ("hello".to_string(), "not a Vynkor pairing link"),
        (link(&ws, "old", Some(&cert)), "expired"),
    ] {
        let Response::Error { message } = s.join(&l, "me").await else {
            panic!()
        };
        assert!(message.contains(text), "{message}");
    }
    assert!(!local_settings::local_path(&d.path().join("config.yaml")).exists());
    assert!(!d.path().join("data").exists());
}

#[tokio::test]
async fn failed_ai_apply_keeps_the_step_and_the_message() {
    let (d, s) = setup();
    let bad = serde_json::json!({"kind": "cloud", "base_url": "nope", "key": "k", "model": "m"});
    let Response::Error { message } = s.ai_apply(&bad).await else {
        panic!()
    };
    assert!(message.contains("http"), "{message}");
    let junk = serde_json::json!({"kind": "x"});
    let Response::Error { .. } = s.ai_apply(&junk).await else {
        panic!()
    };
    assert!(!local_settings::local_path(&d.path().join("config.yaml")).exists());
}

#[tokio::test]
async fn restart_request_wakes_the_main_loop() {
    let (_d, s) = setup();
    let n = s.restart_signal();
    let waiting = tokio::spawn(async move { n.notified().await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(matches!(s.request_restart(), Response::Ok { .. }));
    tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn join_and_ai_apply_refuse_to_overwrite_an_invalid_local_file() {
    let (cert, key) = self_signed();
    let (ws, hits) = host(&cert, &key).await;
    let (d, s) = setup();
    let path = local_settings::local_path(&d.path().join("config.yaml"));
    std::fs::write(&path, "rol: client\n").unwrap();
    let Response::Error { message } = s.join(&link(&ws, "good", Some(&cert)), "me").await else {
        panic!("join overwrote an invalid file")
    };
    assert!(
        message.contains("desktop.local.yaml is invalid"),
        "{message}"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no ticket spent"
    );
    let ok = serde_json::json!({"kind": "ollama", "base_url": "http://127.0.0.1:1", "model": "m"});
    let Response::Error { message } = s.ai_apply(&ok).await else {
        panic!()
    };
    assert!(
        message.contains("desktop.local.yaml is invalid"),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "rol: client\n");
}

#[tokio::test]
async fn failed_commit_leaves_no_host_certificate() {
    use std::os::unix::fs::PermissionsExt;
    let (cert, key) = self_signed();
    let (ws, _) = host(&cert, &key).await;
    let (d, s) = setup();
    std::fs::create_dir_all(d.path().join("data/desktop")).unwrap();
    // the settings cannot be saved: the config directory is read-only
    let ro = std::fs::Permissions::from_mode(0o500);
    std::fs::set_permissions(d.path(), ro).unwrap();
    let r = s.join(&link(&ws, "good", Some(&cert)), "me").await;
    std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let Response::Error { message } = &r else {
        panic!("{r:?}")
    };
    assert!(message.contains("cannot save"), "{message}");
    let leftovers: Vec<_> = std::fs::read_dir(d.path().join("data"))
        .map(|rd| rd.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default();
    let certs: Vec<_> = leftovers
        .iter()
        .flat_map(|p| walk(p))
        .filter(|p| p.to_string_lossy().contains("host-ca"))
        .collect();
    assert!(certs.is_empty(), "{certs:?}");
}

fn walk(p: &std::path::Path) -> Vec<std::path::PathBuf> {
    if p.is_dir() {
        std::fs::read_dir(p)
            .unwrap()
            .flat_map(|e| walk(&e.unwrap().path()))
            .collect()
    } else {
        vec![p.to_path_buf()]
    }
}
