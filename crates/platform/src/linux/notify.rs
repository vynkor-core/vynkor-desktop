//! os notifications via the freedesktop notification daemon.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use notify_rust::{Notification, Urgency};
use tracing::warn;

#[derive(Default, Clone)]
pub struct Notifier {
    // the shown popup's id: the next one replaces it instead of stacking
    last: Arc<Mutex<Option<u32>>>,
    warned: Arc<AtomicBool>,
}

impl Notifier {
    pub fn show(&self, title: &str, body: &str, critical: bool) {
        let mut n = Notification::new();
        n.appname("Vynkor")
            .summary(title)
            .body(body)
            .urgency(if critical {
                Urgency::Critical
            } else {
                Urgency::Normal
            });
        let (last, warned) = (self.last.clone(), self.warned.clone());
        // the zbus client blocks; keep it off the runtime threads
        tokio::task::spawn_blocking(move || {
            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(id) = *last {
                n.id(id);
            }
            match n.show() {
                Ok(h) => *last = Some(h.id()),
                Err(e) => {
                    if !warned.swap(true, Ordering::Relaxed) {
                        warn!(error = %e, "no notification daemon, notifications are off");
                    }
                }
            }
        });
    }
}
