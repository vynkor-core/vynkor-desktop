//! the global push-to-talk shortcut. Every desktop has its own way in, and none
//! of them needs evdev, root or the `input` group:
//!
//! - Hyprland: the GlobalShortcuts portal reports the key, and the app binds it
//!   itself over Hyprland's socket, because the portal there ignores the key
//! - other Wayland desktops with that portal (KDE, GNOME 48 and later): the portal
//! - GNOME before 48 (Ubuntu 22.04 and 24.04, Debian 12): a custom shortcut in
//!   GNOME's own settings that runs `ctl ptt toggle`; it cannot be held
//! - X11: a key grab
//! - anything else: the command to bind by hand, shown in the settings

mod gnome;
mod hyprland;
mod portal;
mod x11;

use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

use super::notify::Notifier;
use crate::trigger::Trigger;
use crate::{Hotkey, HotkeyEvent, HotkeyState, HotkeyStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Hyprland,
    Wayland,
    X11,
    None,
}

/// wayland wins: under XWayland an x11 grab only sees x11 windows
fn select_backend(env: impl Fn(&str) -> Option<String>) -> Backend {
    let set = |k| env(k).is_some_and(|v| !v.is_empty());
    match (set("WAYLAND_DISPLAY"), set("DISPLAY")) {
        (true, _) if set("HYPRLAND_INSTANCE_SIGNATURE") => Backend::Hyprland,
        (true, _) => Backend::Wayland,
        (false, true) => Backend::X11,
        (false, false) => Backend::None,
    }
}

/// what every backend works with
struct Ctx {
    /// runs `ctl ptt toggle`, for systems that can only run a command
    toggle: Vec<String>,
    tx: mpsc::Sender<HotkeyEvent>,
    status: watch::Sender<HotkeyStatus>,
    notifier: Notifier,
}

impl Ctx {
    fn set(&self, state: HotkeyState, keys: &str, detail: &str) {
        let next = HotkeyStatus {
            state,
            keys: keys.into(),
            detail: detail.into(),
        };
        self.status.send_if_modified(|cur| {
            if *cur == next {
                return false;
            }
            match next.state {
                HotkeyState::Failed | HotkeyState::Taken => {
                    warn!(
                        state = next.state.as_str(),
                        keys, detail, "push-to-talk shortcut"
                    )
                }
                _ => info!(
                    state = next.state.as_str(),
                    keys, detail, "push-to-talk shortcut"
                ),
            }
            *cur = next;
            true
        });
    }

    /// no way in: the user binds the command
    fn manual(&self) {
        self.set(HotkeyState::Manual, "", &shell_line(&self.toggle));
    }
}

/// for a shell or a compositor's config
fn shell_line(argv: &[String]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:@,".contains(c);
    argv.iter()
        .map(|a| match !a.is_empty() && a.chars().all(plain) {
            true => a.clone(),
            false => format!("'{}'", a.replace('\'', r"'\''")),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn start(
    mut trigger: watch::Receiver<String>,
    toggle: Vec<String>,
    notifier: Notifier,
) -> Hotkey {
    let backend = select_backend(|k| std::env::var(k).ok());
    let (tx, events) = mpsc::channel(16);
    let (status_tx, status) = watch::channel(HotkeyStatus::default());
    let ctx = Ctx {
        toggle,
        tx,
        status: status_tx,
        notifier,
    };
    tokio::spawn(async move {
        loop {
            let text = trigger.borrow_and_update().clone();
            if text.is_empty() {
                if backend == Backend::Wayland {
                    gnome::remove().await;
                }
                ctx.set(HotkeyState::Off, "", "");
                if trigger.changed().await.is_err() {
                    return;
                }
                continue;
            }
            ctx.set(HotkeyState::Starting, "", "");
            // each returns once `trigger` changed and its own key is let go
            match (Trigger::parse(&text), backend) {
                (Err(e), _) => {
                    ctx.set(HotkeyState::Failed, "", &e);
                    let _ = trigger.changed().await;
                }
                (Ok(t), Backend::Hyprland) => hyprland::run(&t, &ctx, &mut trigger).await,
                (Ok(t), Backend::Wayland) => portal::run(&t, &ctx, &mut trigger).await,
                (Ok(t), Backend::X11) => x11::run(&t, &ctx, &mut trigger).await,
                (Ok(_), Backend::None) => {
                    ctx.manual();
                    let _ = trigger.changed().await;
                }
            }
            if trigger.has_changed().is_err() || ctx.tx.is_closed() {
                return;
            }
        }
    });
    Hotkey { events, status }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(vars: &[(&str, &str)]) -> Backend {
        select_backend(|k| {
            let v = vars.iter().find(|v| v.0 == k)?;
            Some(v.1.to_string())
        })
    }

    #[test]
    fn the_session_decides_the_backend() {
        let hypr = ("HYPRLAND_INSTANCE_SIGNATURE", "abc");
        let (wl, x) = (("WAYLAND_DISPLAY", "wayland-1"), ("DISPLAY", ":0"));
        assert_eq!(backend(&[wl, x, hypr]), Backend::Hyprland);
        assert_eq!(backend(&[wl, x]), Backend::Wayland);
        assert_eq!(backend(&[wl]), Backend::Wayland);
        assert_eq!(backend(&[x]), Backend::X11);
        assert_eq!(backend(&[("WAYLAND_DISPLAY", ""), x]), Backend::X11);
        assert_eq!(backend(&[]), Backend::None);
        // a variable left over from another session
        assert_eq!(backend(&[x, hypr]), Backend::X11);
    }

    #[test]
    fn the_command_survives_a_shell() {
        let line = shell_line(&["/opt/my app/vynkor".into(), "ctl".into(), "it's".into()]);
        assert_eq!(line, r"'/opt/my app/vynkor' ctl 'it'\''s'");
    }
}
