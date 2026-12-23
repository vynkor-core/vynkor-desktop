use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{process::Command, sync::Notify};

use crate::{Rgb, SystemAppearance};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Look {
    dark: bool,
    accent: Option<Rgb>,
}

pub(super) struct MacAppearance {
    look: Mutex<Look>,
    changed: Arc<Notify>,
}

impl MacAppearance {
    pub(super) async fn start() -> Arc<Self> {
        let appearance = Arc::new(Self {
            look: Mutex::new(read_look().await.unwrap_or_default()),
            changed: Arc::new(Notify::new()),
        });
        let weak = Arc::downgrade(&appearance);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let Some(appearance) = weak.upgrade() else {
                    break;
                };
                if let Some(look) = read_look().await {
                    if std::mem::replace(&mut *appearance.look(), look) != look {
                        appearance.changed.notify_one();
                    }
                }
            }
        });
        appearance
    }
}

impl MacAppearance {
    fn look(&self) -> std::sync::MutexGuard<'_, Look> {
        self.look.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The colours of System Settings > Appearance. No value means "Multicolour",
/// where every app keeps its own accent.
fn accent(value: &str) -> Option<Rgb> {
    let (r, g, b) = match value.trim() {
        "-1" => (0x8c, 0x8c, 0x8c),
        "0" => (0xff, 0x52, 0x57),
        "1" => (0xf7, 0x82, 0x1b),
        "2" => (0xff, 0xc6, 0x00),
        "3" => (0x62, 0xba, 0x46),
        "4" => (0x00, 0x7a, 0xff),
        "5" => (0xa5, 0x50, 0xa7),
        "6" => (0xf7, 0x4f, 0x9e),
        _ => return None,
    };
    Some(Rgb(r, g, b))
}

async fn read_look() -> Option<Look> {
    let (style, colour) = tokio::join!(
        read_default("AppleInterfaceStyle"),
        read_default("AppleAccentColor")
    );
    Some(Look {
        dark: style? == "Dark",
        accent: accent(&colour?),
    })
}

/// A global preference; empty when it is not set.
async fn read_default(key: &str) -> Option<String> {
    let mut cmd = Command::new("/usr/bin/defaults");
    cmd.args(["read", "-g", key]).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(1), cmd.output())
        .await
        .ok()?
        .ok()?;
    Some(if output.status.success() {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    } else {
        String::new()
    })
}

impl SystemAppearance for MacAppearance {
    fn accent(&self) -> Option<Rgb> {
        self.look().accent
    }
    fn prefers_dark(&self) -> Option<bool> {
        Some(self.look().dark)
    }
    fn changes(&self) -> Option<Arc<Notify>> {
        Some(self.changed.clone())
    }
}
