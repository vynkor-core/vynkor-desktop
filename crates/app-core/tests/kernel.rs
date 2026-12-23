mod support;

use std::path::Path;
use std::time::Duration;

use app_core::config::AppRole;
use app_core::kernel::{kernel_config, KernelHandle};
use support::{client_kernel, free_port, kernel, loaded, secret};
use vynkor::bridge::{BridgeFailure, BridgeStatus};
use vynkor::embed::InstanceLockError;

#[tokio::test]
async fn host_role_starts_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let k = KernelHandle::start(&loaded(kernel(dir.path(), &secret()), AppRole::Host))
        .await
        .unwrap();
    assert_eq!(*k.status.borrow(), BridgeStatus::Disabled);
    assert!(Path::new(&k.socket_path).exists());
    let pid = dir.path().join("vyn.pid");
    assert!(pid.exists());
    k.stop().await.unwrap();
    assert!(!pid.exists());
}

#[tokio::test]
async fn client_role_reports_bridge_status() {
    let dir = tempfile::tempdir().unwrap();
    let dead = format!("http://127.0.0.1:{}", free_port());
    // desktop.role decides: the kernel section alone says host
    let mut cfg = client_kernel(dir.path(), &secret(), dead, None);
    cfg.role = vynkor::utils::config::Role::Host;
    let mut k = KernelHandle::start(&loaded(cfg, AppRole::Client))
        .await
        .unwrap();
    let failed = tokio::time::timeout(
        Duration::from_secs(10),
        k.status.wait_for(|s| {
            matches!(
                s,
                BridgeStatus::Failed {
                    kind: BridgeFailure::Unreachable,
                    ..
                }
            )
        }),
    )
    .await
    .is_ok();
    assert!(failed, "status: {:?}", *k.status.borrow());
    k.stop().await.unwrap();
}

#[test]
fn desktop_role_overrides_kernel_role() {
    use vynkor::utils::config::Role;
    let dir = tempfile::tempdir().unwrap();
    let mut k = kernel(dir.path(), &secret());
    k.role = Role::Host;
    assert_eq!(
        kernel_config(&loaded(k.clone(), AppRole::Client)).role,
        Role::Client
    );
    k.role = Role::Client;
    assert_eq!(kernel_config(&loaded(k, AppRole::Host)).role, Role::Host);
}

#[tokio::test]
async fn second_instance_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = loaded(kernel(dir.path(), &secret()), AppRole::Host);
    let first = KernelHandle::start(&cfg).await.unwrap();
    // same config (port taken too) and same pid file on a free port: both
    // must name the running kernel, not the port
    let mut other_port = loaded(cfg.kernel.clone(), AppRole::Host);
    other_port.kernel.port = free_port();
    for second in [&cfg, &other_port] {
        let err = KernelHandle::start(second)
            .await
            .err()
            .expect("second kernel must be refused");
        assert!(
            matches!(
                err.downcast_ref::<InstanceLockError>(),
                Some(InstanceLockError::AlreadyRunning { .. })
            ),
            "{err:#}"
        );
        // the loser must not take the winner's pid file with it
        assert!(dir.path().join("vyn.pid").exists());
    }
    first.stop().await.unwrap();
}

#[tokio::test]
async fn kernel_error_propagates() {
    let dir = tempfile::tempdir().unwrap();
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let mut cfg = kernel(dir.path(), &secret());
    cfg.port = port;
    let err = match KernelHandle::start(&loaded(cfg, AppRole::Host)).await {
        Err(e) => e,
        Ok(mut k) => tokio::time::timeout(Duration::from_secs(10), k.exited())
            .await
            .expect("kernel kept running on a taken port")
            .expect_err("kernel exited cleanly on a taken port"),
    };
    let msg = format!("{err:#}");
    assert!(msg.contains(&port.to_string()), "{msg}");
}

#[tokio::test]
async fn shutdown_removes_pid_file() {
    let dir = tempfile::tempdir().unwrap();
    let dead = format!("http://127.0.0.1:{}", free_port());
    let k = KernelHandle::start(&loaded(
        client_kernel(dir.path(), &secret(), dead, None),
        AppRole::Client,
    ))
    .await
    .unwrap();
    let pid = dir.path().join("vyn.pid");
    assert!(pid.exists());
    tokio::time::timeout(Duration::from_secs(10), k.stop())
        .await
        .expect("stop hung")
        .unwrap();
    assert!(!pid.exists());
    // the lock is free again
    let again = KernelHandle::start(&loaded(
        client_kernel(dir.path(), &secret(), "http://127.0.0.1:1".into(), None),
        AppRole::Client,
    ))
    .await
    .unwrap();
    again.stop().await.unwrap();
}
