//! linux backend for the platform layer.

mod desktop_entry;
mod hotkey;
mod notify;
mod tray;

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};

use crate::{Health, Hotkey, Platform, TrayEvent};

/// host (unsandboxed) apps must name themselves to the portal (since
/// xdg-desktop-portal 1.20 GlobalShortcuts refuses them otherwise); compositors key binds by it.
/// the portal resolves it through `<APP_ID>.desktop`
pub const APP_ID: &str = "io.github.vynkor_core.Vynkor";

pub struct LinuxPlatform {
    tray: watch::Sender<(Health, String)>,
    events: Mutex<Option<mpsc::Receiver<TrayEvent>>>,
    notifier: notify::Notifier,
}

impl LinuxPlatform {
    /// spawns the tray task; needs a tokio runtime
    pub fn start() -> Arc<dyn Platform> {
        // the app menu entry; the hotkey portal also resolves the app id by it
        if let Err(e) = desktop_entry::ensure_desktop_entry() {
            tracing::warn!(error = %format!("{e:#}"), "cannot write the menu entry");
        }
        let (tray, state) = watch::channel((Health::Connecting, String::new()));
        let (events_tx, events) = mpsc::channel(4);
        tokio::spawn(tray::run(state, events_tx));
        Arc::new(LinuxPlatform {
            tray,
            events: Mutex::new(Some(events)),
            notifier: notify::Notifier::default(),
        })
    }
}

impl Platform for LinuxPlatform {
    fn set_tray(&self, health: Health, tooltip: &str) {
        // called on every status tick: only a real change reaches d-bus
        let next = (health, tooltip.to_string());
        self.tray.send_if_modified(|cur| {
            let changed = *cur != next;
            *cur = next;
            changed
        });
    }

    fn notify(&self, title: &str, body: &str, critical: bool) {
        self.notifier.show(title, body, critical);
    }

    fn tailscale_up(&self) -> bool {
        crate::net::tailscale_up()
    }

    fn tray_events(&self) -> mpsc::Receiver<TrayEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_else(|| mpsc::channel(1).1)
    }

    fn hotkey(&self, trigger: watch::Receiver<String>, mut toggle: Vec<String>) -> Hotkey {
        // desktops keep the command: it must outlive an AppImage's mount
        match desktop_entry::launcher_exe() {
            Ok(exe) => toggle.insert(0, exe.to_string_lossy().into_owned()),
            Err(_) => toggle.insert(0, "vynkor-desktop".into()),
        }
        hotkey::start(trigger, toggle, self.notifier.clone())
    }
}
