//! System accent and color scheme from `org.freedesktop.portal.Settings`.

use std::sync::{Arc, Mutex};

use ashpd::desktop::settings::{ColorScheme, Settings};
use futures_util::StreamExt;
use tokio::sync::Notify;
use tracing::{debug, info};

use crate::palette::Rgb;
use crate::source::SystemAppearance;

#[derive(Default)]
struct Cache {
    accent: Option<Rgb>,
    dark: Option<bool>,
}

/// last values the portal reported; updated in the background
pub struct PortalAppearance {
    cache: Mutex<Cache>,
    changed: Arc<Notify>,
}

fn to_rgb(c: ashpd::desktop::Color) -> Rgb {
    let b = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb(b(c.red()), b(c.green()), b(c.blue()))
}

fn is_dark(s: ColorScheme) -> Option<bool> {
    match s {
        ColorScheme::PreferDark => Some(true),
        ColorScheme::PreferLight => Some(false),
        ColorScheme::NoPreference => None,
    }
}

impl PortalAppearance {
    /// connect to the portal; `None` (not an error) when there is no session bus or
    /// no portal, e.g. a TTY or a bare X11 session
    pub async fn connect() -> Option<Arc<Self>> {
        let settings = match Settings::new().await {
            Ok(s) => s,
            Err(e) => {
                info!(error = %e, "no desktop portal, system appearance unavailable");
                return None;
            }
        };
        let this = Arc::new(Self {
            cache: Mutex::new(Cache {
                accent: settings.accent_color().await.ok().map(to_rgb),
                dark: settings.color_scheme().await.ok().and_then(is_dark),
            }),
            changed: Arc::new(Notify::new()),
        });
        let me = this.clone();
        // the streams borrow `settings`, so they are built where it lives
        tokio::spawn(async move {
            let (mut accent, mut scheme) = match (
                settings.receive_accent_color_changed().await,
                settings.receive_color_scheme_changed().await,
            ) {
                (Ok(a), Ok(s)) => (Box::pin(a), Box::pin(s)),
                _ => {
                    debug!("portal change signals unavailable, using the values read once");
                    return;
                }
            };
            loop {
                tokio::select! {
                    Some(c) = accent.next() => me.cache.lock().unwrap().accent = Some(to_rgb(c)),
                    Some(s) = scheme.next() => me.cache.lock().unwrap().dark = is_dark(s),
                    else => return,
                }
                me.changed.notify_one();
            }
        });
        Some(this)
    }
}

impl SystemAppearance for PortalAppearance {
    fn accent(&self) -> Option<Rgb> {
        self.cache.lock().unwrap().accent
    }
    fn prefers_dark(&self) -> Option<bool> {
        self.cache.lock().unwrap().dark
    }
    fn changes(&self) -> Option<Arc<Notify>> {
        Some(self.changed.clone())
    }
}
