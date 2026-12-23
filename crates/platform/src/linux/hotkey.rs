//! the global push-to-talk shortcut: the GlobalShortcuts portal on wayland,
//! an x11 key grab otherwise. no evdev, no root, no `input` group.

use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use super::notify::Notifier;
use crate::HotkeyEvent;

/// host (unsandboxed) apps must name themselves to the portal (since
/// xdg-desktop-portal 1.20 GlobalShortcuts refuses them otherwise); compositors key binds by it.
/// the portal resolves it through `<APP_ID>.desktop`
pub const APP_ID: &str = "io.github.vynkor_core.Vynkor";
const PTT_ID: &str = "ptt";
const PTT_DESCRIPTION: &str = "Talk to Vynkor";
const UNAVAILABLE: &str = "Global hotkey unavailable: GlobalShortcuts portal refused or not found";
const MIN_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Backend {
    Portal,
    X11,
    None,
}

/// wayland wins: under XWayland an x11 grab only sees x11 windows
pub(crate) fn select_backend(wayland_display: Option<&str>, x11_display: Option<&str>) -> Backend {
    let set = |v: Option<&str>| v.is_some_and(|s| !s.is_empty());
    if set(wayland_display) {
        Backend::Portal
    } else if set(x11_display) {
        Backend::X11
    } else {
        Backend::None
    }
}

/// the shortcuts spec names the super key LOGO
fn portal_trigger(trigger: &str) -> String {
    trigger
        .split('+')
        .map(|t| match t.to_ascii_uppercase().as_str() {
            "SUPER" | "META" => "LOGO".to_string(),
            _ => t.to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

pub(crate) fn start(
    trigger: &str,
    notifier: Notifier,
) -> anyhow::Result<mpsc::Receiver<HotkeyEvent>> {
    let env = |k| std::env::var(k).ok();
    let (tx, rx) = mpsc::channel(16);
    match select_backend(env("WAYLAND_DISPLAY").as_deref(), env("DISPLAY").as_deref()) {
        Backend::Portal => {
            tokio::spawn(run_portal(portal_trigger(trigger), tx, notifier));
        }
        Backend::X11 => start_x11(trigger, tx)?,
        Backend::None => bail!("no graphical session (neither WAYLAND_DISPLAY nor DISPLAY is set)"),
    }
    Ok(rx)
}

/// binds the shortcut and keeps it bound: a lost session (portal restart)
/// is re-created with backoff; each loss is logged once
async fn run_portal(trigger: String, tx: mpsc::Sender<HotkeyEvent>, notifier: Notifier) {
    let mut delay = MIN_RETRY;
    let (mut ever_bound, mut reported) = (false, false);
    loop {
        let mut bound = false;
        let err = match portal_session(&trigger, &tx, &mut bound).await {
            // the app stopped listening
            Ok(()) => return,
            Err(e) => e,
        };
        if bound {
            ever_bound = true;
            reported = false;
            delay = MIN_RETRY;
        }
        if reported {
            debug!(error = %format!("{err:#}"), "hotkey portal retry failed");
        } else if ever_bound {
            warn!(error = %format!("{err:#}"), "hotkey portal session lost, reconnecting");
        } else {
            warn!(error = %format!("{err:#}"), "{UNAVAILABLE}");
            notifier.show(
                "Global hotkey unavailable",
                "The push-to-talk shortcut could not be bound. \
                 Check that your desktop's portal is installed; details are in the app log.",
                false,
            );
        }
        reported = true;
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = tx.closed() => return,
        }
        delay = (delay * 2).min(MAX_RETRY);
    }
}

/// Ok only when the receiver is gone; any portal trouble is an Err
async fn portal_session(
    trigger: &str,
    tx: &mpsc::Sender<HotkeyEvent>,
    bound: &mut bool,
) -> anyhow::Result<()> {
    // a fresh connection per attempt: the portal ties the app id to the
    // connection, even a failed registration, and forgets it on a restart
    let conn = ashpd::zbus::Connection::session()
        .await
        .context("connecting to the session bus")?;
    ashpd::register_host_app_with_connection(conn.clone(), APP_ID.parse()?)
        .await
        .context("registering the app id")?;
    let portal = GlobalShortcuts::with_connection(conn)
        .await
        .context("connecting")?;
    let session = portal
        .create_session(Default::default())
        .await
        .context("creating a session")?;
    let shortcut = NewShortcut::new(PTT_ID, PTT_DESCRIPTION).preferred_trigger(trigger);
    portal
        .bind_shortcuts(&session, &[shortcut], None, Default::default())
        .await
        .and_then(|r| r.response())
        .context("binding the shortcut")?;
    let mut activated = portal.receive_activated().await?;
    let mut deactivated = portal.receive_deactivated().await?;
    let mut closed = session.receive_closed().await?;
    let mut owner = portal.receive_owner_changed().await?;
    *bound = true;
    info!(%trigger, "push-to-talk shortcut bound via the GlobalShortcuts portal");
    loop {
        let ev = tokio::select! {
            Some(a) = activated.next() => (a.shortcut_id() == PTT_ID).then_some(HotkeyEvent::Pressed),
            Some(d) = deactivated.next() => (d.shortcut_id() == PTT_ID).then_some(HotkeyEvent::Released),
            _ = closed.next() => bail!("the portal closed the session"),
            Some(None) = owner.next() => bail!("the portal left the bus"),
            _ = tx.closed() => return Ok(()),
            else => bail!("the portal signal streams ended"),
        };
        if let Some(ev) = ev {
            if tx.send(ev).await.is_err() {
                return Ok(());
            }
        }
    }
}

/// the grab lives on its own thread for the whole run; registration errors
/// come back here so a bad trigger fails the call
fn start_x11(trigger: &str, tx: mpsc::Sender<HotkeyEvent>) -> anyhow::Result<()> {
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

    let hotkey: HotKey = trigger
        .parse()
        .map_err(|e| anyhow!("bad hotkey trigger {trigger:?}: {e}"))?;
    let (ready_tx, ready) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("hotkey-x11".into())
        .spawn(move || {
            let manager = match GlobalHotKeyManager::new() {
                Ok(m) => m,
                Err(e) => return ready_tx.send(Err(anyhow!("x11 hotkey manager: {e}"))),
            };
            if let Err(e) = manager.register(hotkey) {
                return ready_tx.send(Err(anyhow!("grabbing {hotkey}: {e}")));
            }
            let _ = ready_tx.send(Ok(()));
            while let Ok(ev) = GlobalHotKeyEvent::receiver().recv() {
                if ev.id() != hotkey.id() {
                    continue;
                }
                let ev = match ev.state() {
                    HotKeyState::Pressed => HotkeyEvent::Pressed,
                    HotKeyState::Released => HotkeyEvent::Released,
                };
                if tx.blocking_send(ev).is_err() {
                    break;
                }
            }
            Ok(())
        })?;
    ready
        .recv()
        .map_err(|_| anyhow!("x11 hotkey thread died"))??;
    info!(%trigger, "push-to-talk shortcut grabbed on x11");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_backend_prefers_portal_on_wayland() {
        assert_eq!(
            select_backend(Some("wayland-1"), Some(":0")),
            Backend::Portal
        );
        assert_eq!(select_backend(Some("wayland-1"), None), Backend::Portal);
    }

    #[test]
    fn select_backend_x11_only() {
        assert_eq!(select_backend(None, Some(":0")), Backend::X11);
        assert_eq!(select_backend(Some(""), Some(":0")), Backend::X11);
    }

    #[test]
    fn select_backend_none_without_a_display() {
        assert_eq!(select_backend(None, None), Backend::None);
        assert_eq!(select_backend(Some(""), Some("")), Backend::None);
    }

    #[test]
    fn portal_trigger_names_super_logo() {
        assert_eq!(portal_trigger("SUPER+ALT+space"), "LOGO+ALT+space");
        assert_eq!(portal_trigger("ctrl+meta+F9"), "ctrl+LOGO+F9");
    }

    #[test]
    fn app_id_is_valid() {
        assert!(APP_ID.parse::<ashpd::AppID>().is_ok());
    }

    #[test]
    fn default_trigger_parses_for_x11() {
        assert!("SUPER+ALT+space"
            .parse::<global_hotkey::hotkey::HotKey>()
            .is_ok());
    }
}
