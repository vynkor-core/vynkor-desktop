//! os integration: tray, autostart, notifications, per-os paths.

use std::net::Ipv4Addr;
use std::sync::Arc;

use tokio::sync::{mpsc, watch};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod net;
pub mod trigger;

static RUSSIAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// the language of the tray menu
pub fn set_russian(on: bool) {
    RUSSIAN.store(on, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(target_os = "linux")]
pub(crate) fn words(en: &'static str, ru: &'static str) -> &'static str {
    if RUSSIAN.load(std::sync::atomic::Ordering::Relaxed) {
        ru
    } else {
        en
    }
}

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

/// how the push-to-talk shortcut is doing, for the settings
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HotkeyState {
    #[default]
    Starting,
    /// the desktop was asked for the key and may be showing its own window
    Asking,
    /// `keys` works, held or tapped
    Active,
    /// the desktop owns the key and may have picked another: `keys` in its words, or
    /// empty when it does not say
    System,
    /// `keys` works, but only starts and stops: this system cannot report a release
    TapOnly,
    /// `keys` is bound in the user's own compositor config
    InConfig,
    /// something else holds the key; `detail` says what, if known
    Taken,
    /// no way to set a key from here; `detail` is the command to bind
    Manual,
    Failed,
    Off,
}

impl HotkeyState {
    pub fn as_str(self) -> &'static str {
        match self {
            HotkeyState::Starting => "starting",
            HotkeyState::Asking => "asking",
            HotkeyState::Active => "active",
            HotkeyState::System => "system",
            HotkeyState::TapOnly => "tap_only",
            HotkeyState::InConfig => "in_config",
            HotkeyState::Taken => "taken",
            HotkeyState::Manual => "manual",
            HotkeyState::Failed => "failed",
            HotkeyState::Off => "off",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HotkeyStatus {
    pub state: HotkeyState,
    pub keys: String,
    pub detail: String,
}

pub struct Hotkey {
    pub events: mpsc::Receiver<HotkeyEvent>,
    pub status: watch::Receiver<HotkeyStatus>,
}

impl Hotkey {
    /// no shortcut here: the receivers stay quiet
    fn fixed(status: HotkeyStatus) -> Hotkey {
        Hotkey {
            events: mpsc::channel(1).1,
            status: watch::channel(status).1,
        }
    }
}

pub trait Platform: Send + Sync {
    fn set_tray(&self, health: Health, tooltip: &str);
    /// critical for a loss; each popup replaces the previous one
    fn notify(&self, title: &str, body: &str, critical: bool);
    fn tailscale_up(&self) -> bool;
    /// the tray's events; only the first call gets a live receiver
    fn tray_events(&self) -> mpsc::Receiver<TrayEvent>;
    /// the global push-to-talk shortcut; call once. It follows `trigger` (empty: no
    /// shortcut), and says in `status` how that went. `toggle`: the arguments that make
    /// this program start or stop listening, for systems that can only run a command
    fn hotkey(&self, trigger: watch::Receiver<String>, toggle: Vec<String>) -> Hotkey;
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
    fn hotkey(&self, _: watch::Receiver<String>, _: Vec<String>) -> Hotkey {
        Hotkey::fixed(HotkeyStatus {
            state: HotkeyState::Off,
            ..Default::default()
        })
    }
}
