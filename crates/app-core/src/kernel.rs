//! the embedded kernel task: `vynkor::embed::run` in the configured role,
//! with its bridge status and a shutdown handle.

use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use tokio::net::UnixStream;
use tokio::sync::{oneshot, watch, Notify};
use tokio::task::{JoinError, JoinHandle};
use vynkor::bridge::{BridgeStatus, TransportKind};
use vynkor::embed::{InstanceLock, InstanceLockError};
use vynkor::utils::config::{Config, Role};

use crate::config::{AppRole, LoadedConfig};

const READY_TIMEOUT: Duration = Duration::from_secs(10);
const READY_POLL: Duration = Duration::from_millis(50);

pub struct KernelHandle {
    pub status: watch::Receiver<BridgeStatus>,
    /// `notify_waiters()` makes the bridge reconnect now instead of waiting out its backoff
    pub retry: Arc<Notify>,
    /// `notify_one()` makes the kernel re-read its config and start, stop or
    /// restart the plugins whose drop-ins changed (store install/remove)
    pub reload: Arc<Notify>,
    pub socket_path: String,
    shutdown: Option<oneshot::Sender<()>>,
    // None once exited() has observed the end: a finished JoinHandle must not be polled again
    task: Option<JoinHandle<anyhow::Result<()>>>,
}

/// the kernel config the app runs: `desktop.role` decides the kernel role,
/// so one file cannot say host in one place and client in another.
pub fn kernel_config(cfg: &LoadedConfig) -> Config {
    let mut k = cfg.kernel.clone();
    k.role = match cfg.desktop.role {
        AppRole::Host => Role::Host,
        AppRole::Client => Role::Client,
    };
    k
}

impl KernelHandle {
    /// spawn the kernel and wait until its socket accepts connections. The
    /// instance lock is not pre-checked (acquire + drop would race); a second
    /// instance surfaces as the task's `InstanceLockError`, or as the same
    /// error from the port probe when it also holds the gateway port.
    pub async fn start(cfg: &LoadedConfig) -> anyhow::Result<KernelHandle> {
        let kcfg = kernel_config(cfg);
        check_gateway_port(&kcfg)?;
        let socket_path = kcfg.socket_path.clone();
        let initial = match kcfg.role {
            Role::Host => BridgeStatus::Disabled,
            Role::Client => BridgeStatus::Connecting {
                transport: TransportKind::Direct,
            },
        };
        let (status_tx, status) = watch::channel(initial);
        let (shutdown, shutdown_rx) = oneshot::channel::<()>();
        let retry = Arc::new(Notify::new());
        let reload = Arc::new(Notify::new());
        let mut task = tokio::spawn(vynkor::embed::run_with(
            kcfg,
            async {
                let _ = shutdown_rx.await;
            },
            vynkor::embed::EmbedOptions {
                bridge_status: Some(status_tx),
                bridge_retry: Some(retry.clone()),
                plugins_reload: Some(reload.clone()),
            },
        ));

        let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
        loop {
            // sleep first: a lock or config error ends the task on its first
            // poll, before a live sibling kernel's socket could look like ours
            tokio::time::sleep(READY_POLL).await;
            if task.is_finished() {
                let err = joined(task.await)
                    .err()
                    .unwrap_or_else(|| anyhow!("kernel stopped before it became ready"));
                return Err(err);
            }
            if UnixStream::connect(&socket_path).await.is_ok() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = shutdown.send(());
                let _ = (&mut task).await;
                return Err(anyhow!(
                    "kernel did not become ready in {}s",
                    READY_TIMEOUT.as_secs()
                ));
            }
        }
        Ok(KernelHandle {
            status,
            retry,
            reload,
            socket_path,
            shutdown: Some(shutdown),
            task: Some(task),
        })
    }

    /// graceful stop: signal shutdown, wait for the kernel (lock released, pid file gone).
    pub async fn stop(mut self) -> anyhow::Result<()> {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        match self.task.take() {
            Some(task) => joined(task.await),
            None => Ok(()),
        }
    }

    /// resolves when the kernel ends on its own; cancel-safe for `select!`.
    pub async fn exited(&mut self) -> anyhow::Result<()> {
        let Some(task) = self.task.as_mut() else {
            return Ok(());
        };
        let r = joined(task.await);
        self.task = None;
        r
    }
}

/// the kernel logs a failed gateway bind and keeps running without one
/// (orchestrator api_task), so probe the port first to fail with a usable error.
fn check_gateway_port(kcfg: &Config) -> anyhow::Result<()> {
    let ip = kcfg.bind.as_deref().unwrap_or("0.0.0.0");
    let addr = format!("{ip}:{}", kcfg.port);
    let Err(e) = std::net::TcpListener::bind(&addr) else {
        return Ok(());
    };
    // a kernel already running on this config holds the port too; that is
    // the actionable error (acquire + drop only on this failure path)
    if let Err(lock @ InstanceLockError::AlreadyRunning { .. }) =
        InstanceLock::acquire(&kcfg.pid_file)
    {
        return Err(lock.into());
    }
    Err(anyhow!("gateway port {addr} is unavailable: {e}"))
}

fn joined(r: Result<anyhow::Result<()>, JoinError>) -> anyhow::Result<()> {
    r.map_err(|e| anyhow!("kernel task failed: {e}"))?
}
