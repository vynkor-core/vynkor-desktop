//! status-notifier tray icon: a coloured circle that follows the connection.

use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, ToolTip, TrayMethods};
use tokio::sync::{mpsc, watch};
use tracing::warn;

use crate::{Health, TrayEvent};

const SIZE: i32 = 22;

struct VynTray {
    health: Health,
    tooltip: String,
    events: mpsc::Sender<TrayEvent>,
}

impl ksni::Tray for VynTray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "vynkor-desktop".into()
    }

    fn title(&self) -> String {
        "Vynkor".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![circle_pixmap(SIZE, colour(self.health))]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Vynkor".into(),
            description: self.tooltip.clone(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.tooltip.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: crate::words("Open", "Открыть").into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.events.try_send(TrayEvent::Open);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: crate::words("Quit", "Выйти").into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.events.try_send(TrayEvent::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// runs until the platform is dropped; without a tray host it warns once and idles
pub async fn run(mut state: watch::Receiver<(Health, String)>, events: mpsc::Sender<TrayEvent>) {
    let (health, tooltip) = state.borrow_and_update().clone();
    let tray = VynTray {
        health,
        tooltip,
        events,
    };
    let handle = match tray.spawn().await {
        Ok(h) => h,
        Err(e) => {
            warn!(error = %e, "no system tray, the status icon is off");
            return;
        }
    };
    while state.changed().await.is_ok() {
        let (health, tooltip) = state.borrow_and_update().clone();
        handle
            .update(|t| {
                t.health = health;
                t.tooltip = tooltip;
            })
            .await;
    }
    handle.shutdown().await;
}

fn colour(h: Health) -> u32 {
    match h {
        Health::Ok => 0x4CAF50,
        Health::Connecting => 0xFFB300,
        Health::Down => 0xE53935,
    }
}

/// ARGB32, network byte order: a filled circle on transparent
fn circle_pixmap(size: i32, rgb: u32) -> Icon {
    let r = size as f32 / 2.0;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
            let inside = dx * dx + dy * dy <= (r - 1.0) * (r - 1.0);
            let argb = if inside { 0xFF00_0000 | rgb } else { 0 };
            data.extend_from_slice(&argb.to_be_bytes());
        }
    }
    Icon {
        width: size,
        height: size,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(icon: &Icon, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * icon.width + x) * 4) as usize;
        icon.data[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn circle_pixmap_has_colour_in_centre_and_transparent_corner() {
        let icon = circle_pixmap(SIZE, colour(Health::Down));
        assert_eq!(icon.data.len(), (SIZE * SIZE * 4) as usize);
        assert_eq!(px(&icon, SIZE / 2, SIZE / 2), [0xFF, 0xE5, 0x39, 0x35]);
        assert_eq!(px(&icon, 0, 0), [0, 0, 0, 0]);
        assert_eq!(px(&icon, SIZE - 1, SIZE - 1), [0, 0, 0, 0]);
    }
}
