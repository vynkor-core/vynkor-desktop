//! os integration: tray, autostart, notifications, per-os paths.

use std::net::Ipv4Addr;
use std::sync::Arc;

use tokio::sync::mpsc;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod net;

/// connection health as the tray shows it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    Connecting,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// show the app window
    Open,
    Quit,
}

/// the push-to-talk shortcut; some backends never send `Released`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    Pressed,
    Released,
}

pub trait Platform: Send + Sync {
    fn set_tray(&self, health: Health, tooltip: &str);
    /// critical for a loss; each popup replaces the previous one
    fn notify(&self, title: &str, body: &str, critical: bool);
    fn tailscale_up(&self) -> bool;
    /// the tray's events; only the first call gets a live receiver
    fn tray_events(&self) -> mpsc::Receiver<TrayEvent>;
    /// the global push-to-talk shortcut; call once. an Err means no backend
    /// at all; a missing portal is reported inside and the receiver stays quiet
    fn hotkey(&self, trigger: &str) -> anyhow::Result<mpsc::Receiver<HotkeyEvent>>;
}

#[cfg(target_os = "linux")]
pub fn linux() -> Arc<dyn Platform> {
    linux::LinuxPlatform::start()
}

pub fn native() -> Arc<dyn Platform> {
    #[cfg(target_os = "linux")]
    return linux();
    #[cfg(target_os = "macos")]
    return macos::start();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    headless()
}

/// 100.64.0.0/10, the shared range tailscale hands out
pub fn is_cgnat(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// no tray, no notifications: tests and hosts without a desktop session
pub fn headless() -> Arc<dyn Platform> {
    Arc::new(Headless)
}

struct Headless;

impl Platform for Headless {
    fn set_tray(&self, _: Health, _: &str) {}
    fn notify(&self, _: &str, _: &str, _: bool) {}
    fn tailscale_up(&self) -> bool {
        false
    }
    fn tray_events(&self) -> mpsc::Receiver<TrayEvent> {
        // closed: a `Some(..) = recv()` select arm stays disabled
        mpsc::channel(1).1
    }
    fn hotkey(&self, _: &str) -> anyhow::Result<mpsc::Receiver<HotkeyEvent>> {
        Ok(mpsc::channel(1).1)
    }
}
