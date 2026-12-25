//! what a paired device is: its system, model and time zone.
//!
//! The kernel knows the system only while the device has been connected since the kernel
//! started, and the pairing store knows none of it. So what was learned once is kept in
//! `devices.json`, and an offline phone still says what it is. The place is the city of
//! the phone's time zone: it needs no permission and no coordinates leave the phone.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::plugins_api::LiveDevice;

/// a connected phone is asked about itself this often
const ASK_EVERY: Duration = Duration::from_secs(3600);
/// a newer "last seen" alone is written to disk this often, in seconds
const SEEN_STEP: u64 = 60;
const MAX_TEXT: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Facts {
    os: String,
    os_version: String,
    model: String,
    zone: String,
    /// unix seconds
    last_seen: u64,
}

#[derive(Default)]
pub struct DeviceFacts {
    path: Option<PathBuf>,
    known: Mutex<BTreeMap<String, Facts>>,
    asked: Mutex<HashMap<String, Instant>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// text from a device: one short line
fn clean(v: &Value) -> String {
    v.as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_string()
}

fn put(slot: &mut String, new: String) -> bool {
    if new.is_empty() || *slot == new {
        return false;
    }
    *slot = new;
    true
}

impl DeviceFacts {
    pub fn open(path: PathBuf) -> DeviceFacts {
        let known = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        DeviceFacts {
            path: Some(path),
            known: Mutex::new(known),
            asked: Mutex::default(),
        }
    }

    /// what the kernel says about the connected devices
    pub fn see(&self, live: &[LiveDevice]) {
        let mut known = lock(&self.known);
        let mut changed = false;
        for d in live {
            let f = known.entry(d.device_id.clone()).or_default();
            if d.os != "unspecified" {
                changed |= put(&mut f.os, clean(&json!(d.os)));
            }
            changed |= put(&mut f.os_version, clean(&json!(d.os_version)));
            let seen = d.last_seen / 1000;
            if seen >= f.last_seen + SEEN_STEP {
                f.last_seen = seen;
                changed = true;
            }
        }
        if changed {
            self.save(&known);
        }
    }

    /// connected phones whose own answer is missing or old; each is named once per hour
    pub fn to_ask(&self, live: &[LiveDevice], now: Instant) -> Vec<String> {
        let mut asked = lock(&self.asked);
        live.iter()
            .filter(|d| d.state == "online" && d.capabilities.iter().any(|c| c == "device"))
            .filter(|d| {
                let due = asked
                    .get(&d.device_id)
                    .is_none_or(|at| now.duration_since(*at) >= ASK_EVERY);
                if due {
                    asked.insert(d.device_id.clone(), now);
                }
                due
            })
            .map(|d| d.device_id.clone())
            .collect()
    }

    /// the phone's answer to `<id>.device`
    pub fn learn(&self, id: &str, answer: &Value) {
        let (maker, model) = (clean(&answer["manufacturer"]), clean(&answer["model"]));
        let named = model.to_lowercase().starts_with(&maker.to_lowercase());
        let model = if named || model.is_empty() {
            model
        } else {
            format!("{maker} {model}")
        };
        let mut known = lock(&self.known);
        let f = known.entry(id.to_string()).or_default();
        let mut changed = put(&mut f.model, model);
        changed |= put(&mut f.zone, clean(&answer["time_zone"]));
        if changed {
            self.save(&known);
        }
    }

    /// adds what is known to the rows; a device no longer paired is forgotten
    pub fn fill(&self, rows: &mut [Value]) {
        let mut known = lock(&self.known);
        let before = known.len();
        known.retain(|id, _| rows.iter().any(|r| r["id"] == id.as_str()));
        if known.len() != before {
            self.save(&known);
        }
        for r in rows {
            let Some(f) = r["id"].as_str().and_then(|id| known.get(id)) else {
                continue;
            };
            r["os"] = json!(f.os);
            r["os_version"] = json!(f.os_version);
            r["model"] = json!(f.model);
            r["zone"] = json!(f.zone);
            if r["last_seen"].is_null() && f.last_seen > 0 {
                r["last_seen"] = json!(f.last_seen);
            }
        }
    }

    fn save(&self, known: &BTreeMap<String, Facts>) {
        let Some(path) = &self.path else { return };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(known)?)?;
            std::fs::rename(&tmp, path)
        };
        if let Err(e) = write() {
            tracing::warn!(error = %e, "cannot keep what is known about the devices");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(state: &str, last_seen: u64) -> LiveDevice {
        LiveDevice {
            device_id: "dev-1".into(),
            state: state.into(),
            last_seen,
            os: "android".into(),
            os_version: "16".into(),
            capabilities: vec!["device".into()],
        }
    }

    #[test]
    fn an_offline_phone_still_says_what_it_is_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop/devices.json");
        let f = DeviceFacts::open(path.clone());
        f.see(&[phone("online", 900_000)]);
        f.learn(
            "dev-1",
            &json!({"manufacturer": "Google", "model": "Pixel 6 Pro", "time_zone": "Asia/Tashkent"}),
        );

        let mut rows = [json!({"id": "dev-1"}), json!({"id": "dev-2"})];
        DeviceFacts::open(path.clone()).fill(&mut rows);
        assert_eq!(
            rows[0],
            json!({"id": "dev-1", "os": "android", "os_version": "16", "last_seen": 900,
                   "model": "Google Pixel 6 Pro", "zone": "Asia/Tashkent"})
        );
        assert_eq!(rows[1], json!({"id": "dev-2"}));

        // unpaired: nothing of it stays on the disk
        f.fill(&mut [json!({"id": "dev-2"})]);
        assert!(!std::fs::read_to_string(path).unwrap().contains("dev-1"));
    }

    #[test]
    fn a_phone_is_asked_once_an_hour_and_only_while_connected() {
        let f = DeviceFacts::default();
        let now = Instant::now();
        assert!(f.to_ask(&[phone("offline", 1)], now).is_empty());
        let mut old = phone("online", 1);
        old.capabilities.clear();
        assert!(f.to_ask(&[old], now).is_empty());
        assert_eq!(f.to_ask(&[phone("online", 1)], now), ["dev-1"]);
        assert!(f.to_ask(&[phone("online", 1)], now).is_empty());
        assert_eq!(f.to_ask(&[phone("online", 1)], now + ASK_EVERY).len(), 1);
    }

    #[test]
    fn the_model_does_not_repeat_the_maker_and_stays_one_line() {
        let f = DeviceFacts::default();
        f.learn(
            "a",
            &json!({"manufacturer": "samsung", "model": "Samsung\nA5"}),
        );
        f.learn("b", &json!({"model": "x".repeat(500)}));
        let mut rows = [json!({"id": "a"}), json!({"id": "b"})];
        f.fill(&mut rows);
        assert_eq!(rows[0]["model"], "SamsungA5");
        assert_eq!(rows[1]["model"].as_str().unwrap().len(), MAX_TEXT);
    }
}
