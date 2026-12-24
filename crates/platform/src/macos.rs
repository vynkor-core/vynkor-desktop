//! The menu bar, the global shortcut and notifications belong to the Cocoa
//! launcher that started this process: AppKit wants them on a main thread and
//! macOS ties their permissions to the app bundle.
//!
//! The launcher reads one JSON object per line from our stdout, after
//! [`PREFIX`]; anything else printed there is ignored. It answers through the
//! ctl socket, like any other client.

use std::{
    io::Write,
    process::{Command, Stdio},
    sync::Arc,
};
use tokio::sync::{mpsc, watch};

use crate::{trigger::Trigger, Health, Hotkey, HotkeyState, HotkeyStatus, Platform, TrayEvent};

pub(super) fn start() -> Arc<dyn Platform> {
    if std::env::var_os(LAUNCHER_ENV).is_some() {
        std::thread::spawn(stop_with_launcher);
    }
    Arc::new(MacPlatform)
}

/// Set by the launcher; without it nobody reads our stdout.
const LAUNCHER_ENV: &str = "VYNKOR_MAC_LAUNCHER";
const PREFIX: &str = "@vynkor ";

/// The line that shows `health` and `text` in the menu.
fn tray_line(health: Health, text: &str) -> String {
    let health = match health {
        Health::Ok => "ok",
        Health::Connecting => "connecting",
        Health::Down => "down",
    };
    format!(
        "{PREFIX}{}",
        serde_json::json!({ "health": health, "text": text })
    )
}

fn shortcut_line(trigger: &str) -> String {
    format!("{PREFIX}{}", serde_json::json!({ "shortcut": trigger }))
}

/// A launcher that crashed cannot stop us, and the next one could not adopt a
/// core it did not start. macOS has no parent-death signal, so look.
fn stop_with_launcher() {
    use nix::{sys::signal, unistd};
    let launcher = unistd::getppid();
    while unistd::getppid() == launcher {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    tracing::warn!("the launcher is gone, stopping");
    let _ = signal::kill(unistd::getpid(), signal::Signal::SIGTERM);
}

fn tell_launcher(line: &str) {
    if std::env::var_os(LAUNCHER_ENV).is_none() {
        return;
    }
    let mut out = std::io::stdout().lock();
    // a launcher that is gone has no menu to update
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

struct MacPlatform;

impl Platform for MacPlatform {
    fn set_tray(&self, health: Health, text: &str) {
        tell_launcher(&tray_line(health, text));
    }

    fn notify(&self, title: &str, body: &str, _: bool) {
        let Some(launcher) = std::env::current_exe()
            .ok()
            .map(|p| p.with_file_name("VynkorLauncher"))
        else {
            return;
        };
        if !launcher.is_file() {
            return;
        }
        let payload = serde_json::json!({"title":title, "body":body}).to_string();
        tokio::task::spawn_blocking(move || {
            let result = (|| -> anyhow::Result<()> {
                let mut child = Command::new(launcher)
                    .arg("--deliver-notification")
                    .stdin(Stdio::piped())
                    .spawn()?;
                let write = child
                    .stdin
                    .take()
                    .expect("piped stdin")
                    .write_all(payload.as_bytes());
                let status = child.wait()?;
                write?;
                anyhow::ensure!(status.success(), "notification helper exited with {status}");
                Ok(())
            })();
            if let Err(error) = result {
                tracing::debug!(%error, "macOS notification unavailable");
            }
        });
    }

    fn tailscale_up(&self) -> bool {
        crate::net::tailscale_up()
    }

    fn tray_events(&self) -> mpsc::Receiver<TrayEvent> {
        mpsc::channel(1).1
    }

    fn hotkey(&self, mut trigger: watch::Receiver<String>, _: Vec<String>) -> Hotkey {
        // the launcher registers it and sends push-to-talk over the ctl socket
        let (tx, status) = watch::channel(HotkeyStatus::default());
        tokio::spawn(async move {
            loop {
                let text = trigger.borrow_and_update().clone();
                let (state, detail) = match Trigger::parse(&text) {
                    _ if text.is_empty() => (HotkeyState::Off, String::new()),
                    Ok(_) => (HotkeyState::Active, String::new()),
                    Err(e) => (HotkeyState::Failed, e),
                };
                // an unknown key makes the launcher let go of the old one
                tell_launcher(&shortcut_line(&text));
                tx.send_replace(HotkeyStatus {
                    state,
                    keys: text,
                    detail,
                });
                if trigger.changed().await.is_err() {
                    return;
                }
            }
        });
        Hotkey {
            events: mpsc::channel(1).1,
            status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_lines_stay_on_one_line() {
        let line = tray_line(Health::Down, "No answer\n\"host\"");
        assert_eq!(line.lines().count(), 1);
        let v: serde_json::Value =
            serde_json::from_str(line.strip_prefix(PREFIX).unwrap()).unwrap();
        assert_eq!(v["health"], "down");
        assert_eq!(v["text"], "No answer\n\"host\"");
        assert_eq!(
            shortcut_line("SUPER+ALT+space"),
            "@vynkor {\"shortcut\":\"SUPER+ALT+space\"}"
        );
    }
}
