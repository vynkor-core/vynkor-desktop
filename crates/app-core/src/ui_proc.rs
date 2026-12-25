//! starts and watches the `vynkor-ui` process. The window unloads itself when
//! it has been hidden for a while; here we only make sure `open` ends with
//! exactly one live window.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use ipc_local::Event;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::ui_events::{UiHub, WindowOpener};

const UI_BINARY: &str = "vynkor-ui";
/// a window younger than this may simply not have subscribed yet
const STARTUP_GRACE: Duration = Duration::from_secs(5);
/// a window that broke sooner than this would only break again
const WORKED_FOR: Duration = Duration::from_secs(20);

/// the override from the config, else `vynkor-ui` next to this executable
pub fn locate_ui_binary(cfg_override: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = cfg_override {
        return Some(p.to_path_buf());
    }
    let exe = std::env::current_exe().ok()?;
    #[cfg(target_os = "macos")]
    if let Some(contents) = exe.parent().and_then(Path::parent) {
        let bundled = contents.join("Helpers/Vynkor UI.app/Contents/MacOS/vynkor-ui");
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    let p = exe.with_file_name(format!("{UI_BINARY}{}", std::env::consts::EXE_SUFFIX));
    p.is_file().then_some(p)
}

struct Running {
    child: Child,
    started: Instant,
}

pub struct UiProcess {
    binary: Option<PathBuf>,
    socket: PathBuf,
    grace: Duration,
    running: Mutex<Option<Running>>,
}

impl UiProcess {
    pub fn new(binary: Option<PathBuf>, socket: PathBuf) -> UiProcess {
        UiProcess {
            binary,
            socket,
            grace: STARTUP_GRACE,
            running: Mutex::new(None),
        }
    }

    /// how long a fresh window may take to subscribe (tests)
    pub fn with_grace(mut self, grace: Duration) -> UiProcess {
        self.grace = grace;
        self
    }

    /// the live window's pid, if any
    pub async fn pid(&self) -> Option<u32> {
        let mut g = self.running.lock().await;
        let r = g.as_mut()?;
        match r.child.try_wait() {
            Ok(None) => r.child.id(),
            _ => None,
        }
    }

    /// opens the window again when it broke in the middle of work; one the user closed
    /// ends well and stays closed. True if it was opened
    async fn revive(&self, hub: &UiHub, worked_for: Duration) -> bool {
        {
            let mut g = self.running.lock().await;
            let Some(r) = g.as_mut() else { return false };
            let status = match r.child.try_wait() {
                Ok(Some(s)) if !s.success() => s,
                _ => return false,
            };
            let long_enough = r.started.elapsed() >= worked_for;
            *g = None;
            if !long_enough {
                warn!(%status, "the window broke right after its start");
                return false;
            }
            warn!(%status, "the window broke, opening it again");
        }
        match self.open(hub).await {
            Ok(()) => true,
            Err(e) => {
                warn!(error = %format!("{e:#}"), "cannot open the window again");
                false
            }
        }
    }

    /// looks after the window for as long as the app runs
    pub async fn keep(&self, hub: &UiHub) {
        let mut every = tokio::time::interval(Duration::from_secs(1));
        loop {
            every.tick().await;
            self.revive(hub, WORKED_FOR).await;
        }
    }

    /// ends the window; true if one was live. Before the app replaces itself:
    /// a window left over reconnects too late to be found, and a second one opens
    pub async fn stop(&self) -> bool {
        let Some(mut r) = self.running.lock().await.take() else {
            return false;
        };
        let live = matches!(r.child.try_wait(), Ok(None));
        if live {
            let _ = r.child.start_kill();
            let _ = r.child.wait().await;
        }
        live
    }

    /// a live window that is subscribed gets `Show`; a window still starting is
    /// left alone; anything else (dead, hung, never subscribed) is replaced
    pub async fn open(&self, hub: &UiHub) -> anyhow::Result<()> {
        let binary = self.binary.as_ref().ok_or_else(|| {
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "the executable".into());
            anyhow!("{UI_BINARY} not found next to {exe}; set desktop.ui_binary")
        })?;
        let mut g = self.running.lock().await;
        if let Some(r) = g.as_mut() {
            // try_wait reaps a child that already exited
            if matches!(r.child.try_wait(), Ok(None)) {
                if hub.subscribers() > 0 {
                    hub.publish(Event::Show);
                    return Ok(());
                }
                if r.started.elapsed() < self.grace {
                    return Ok(());
                }
                warn!("the window never subscribed, replacing it");
                let _ = r.child.start_kill();
                let _ = r.child.wait().await;
            }
            *g = None;
        }
        // a window that outlived a restart is subscribed but not our child:
        // it reconnects by itself, so ask it to show instead of spawning a second
        if hub.subscribers() > 0 {
            hub.publish(Event::Show);
            return Ok(());
        }
        let mut command = Command::new(binary);
        // where it broke, if it does
        if std::env::var_os("RUST_BACKTRACE").is_none() {
            command.env("RUST_BACKTRACE", "1");
        }
        let child = command
            .arg("--socket")
            .arg(&self.socket)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", binary.display()))?;
        info!(pid = ?child.id(), "window started");
        *g = Some(Running {
            child,
            started: Instant::now(),
        });
        Ok(())
    }
}

#[async_trait::async_trait]
impl WindowOpener for UiProcess {
    async fn open(&self, hub: &UiHub) -> anyhow::Result<()> {
        UiProcess::open(self, hub).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("fake-ui");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn proc(bin: PathBuf) -> UiProcess {
        UiProcess::new(Some(bin), "/nonexistent/ctl.sock".into())
    }

    #[tokio::test]
    async fn open_twice_spawns_once() {
        let dir = tempfile::tempdir().unwrap();
        let ui = proc(script(dir.path(), "exec sleep 30"));
        let hub = UiHub::new();
        ui.open(&hub).await.unwrap();
        let pid = ui.pid().await.unwrap();

        // still starting: nothing new
        ui.open(&hub).await.unwrap();
        assert_eq!(ui.pid().await, Some(pid));

        // subscribed: the second open asks it to show itself
        let mut rx = hub.subscribe();
        ui.open(&hub).await.unwrap();
        assert_eq!(ui.pid().await, Some(pid));
        assert_eq!(rx.recv().await.unwrap(), Event::Show);
    }

    #[tokio::test]
    async fn open_with_live_subscriber_and_no_child_shows_instead_of_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let ui = proc(script(dir.path(), "exec sleep 30"));
        let hub = UiHub::new();
        // a window adopted from before a restart: subscribed, but not our child
        let mut rx = hub.subscribe();
        ui.open(&hub).await.unwrap();
        assert_eq!(ui.pid().await, None, "nothing spawned");
        assert_eq!(rx.recv().await.unwrap(), Event::Show);
    }

    #[tokio::test]
    async fn a_broken_window_comes_back_a_closed_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let hub = UiHub::new();
        let ended = |ui: UiProcess| async move {
            ui.open(&UiHub::new()).await.unwrap();
            while ui.pid().await.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            ui
        };
        let broken = ended(proc(script(dir.path(), "exit 101"))).await;
        assert!(broken.revive(&hub, Duration::ZERO).await);
        while broken.pid().await.is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // right after its start: not in a circle
        assert!(!broken.revive(&hub, Duration::from_secs(60)).await);
        assert!(!broken.revive(&hub, Duration::ZERO).await);
        let closed = ended(proc(script(dir.path(), "exit 0"))).await;
        assert!(!closed.revive(&hub, Duration::ZERO).await);
    }

    #[tokio::test]
    async fn hung_window_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let ui = proc(script(dir.path(), "exec sleep 30")).with_grace(Duration::ZERO);
        let hub = UiHub::new();
        ui.open(&hub).await.unwrap();
        let old = ui.pid().await.unwrap();
        ui.open(&hub).await.unwrap();
        let new = ui.pid().await.unwrap();
        assert_ne!(old, new);
        assert!(
            !Path::new(&format!("/proc/{old}")).exists(),
            "old one reaped"
        );
    }

    #[tokio::test]
    async fn dead_child_is_respawned_and_reaped() {
        let dir = tempfile::tempdir().unwrap();
        // the first run exits at once, later ones stay
        let flag = dir.path().join("ran");
        let ui = proc(script(
            dir.path(),
            &format!(
                "if [ -e {0} ]; then exec sleep 30; fi; touch {0}; exit 1",
                flag.display()
            ),
        ));
        let hub = UiHub::new();
        ui.open(&hub).await.unwrap();
        let dead = ui
            .running
            .lock()
            .await
            .as_ref()
            .unwrap()
            .child
            .id()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(ui.pid().await, None, "exited child is not live");
        ui.open(&hub).await.unwrap();
        let live = ui.pid().await.unwrap();
        assert_ne!(dead, live);
        assert!(!Path::new(&format!("/proc/{dead}")).exists(), "no zombie");
    }

    #[tokio::test]
    async fn stop_ends_the_window_and_says_whether_there_was_one() {
        let dir = tempfile::tempdir().unwrap();
        let ui = proc(script(dir.path(), "exec sleep 30"));
        assert!(!ui.stop().await, "nothing to stop");
        ui.open(&UiHub::new()).await.unwrap();
        let pid = ui.pid().await.unwrap();
        assert!(ui.stop().await);
        assert_eq!(ui.pid().await, None);
        assert!(!Path::new(&format!("/proc/{pid}")).exists(), "reaped");
        assert!(!ui.stop().await);
    }

    #[test]
    fn locate_prefers_override() {
        let p = Path::new("/somewhere/vynkor-ui");
        assert_eq!(locate_ui_binary(Some(p)), Some(p.to_path_buf()));
    }

    #[tokio::test]
    async fn missing_binary_reports_error() {
        let ui = UiProcess::new(None, "/x".into());
        let err = ui.open(&UiHub::new()).await.unwrap_err().to_string();
        assert!(err.contains("vynkor-ui not found next to"), "{err}");
        assert!(err.contains("desktop.ui_binary"), "{err}");
    }
}
