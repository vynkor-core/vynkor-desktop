//! Read-only device status advertised by the bundled macOS client. The
//! embedded bridge requires at least one local capability to mirror.
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::{Plugin, VynkorError};

pub const ID: &str = "mac-desktop";
const STATUS: &str = "mac_desktop_status";

pub struct MacDevice;

/// The first line a system tool prints; None when it fails or takes too long.
async fn tool(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args).kill_on_drop(true);
    let out = tokio::time::timeout(std::time::Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `pmset -g batt`: charge in percent and whether it runs on the charger.
/// None on a Mac without a battery.
fn battery(pmset: &str) -> Option<(u8, bool)> {
    let percent = pmset
        .split_whitespace()
        .find_map(|word| word.trim_end_matches(';').strip_suffix('%')?.parse().ok())?;
    Some((percent, pmset.contains("'AC Power'")))
}

async fn status() -> serde_json::Value {
    let (name, macos, power) = tokio::join!(
        tool("/usr/sbin/scutil", &["--get", "ComputerName"]),
        tool("/usr/bin/sw_vers", &["-productVersion"]),
        tool("/usr/bin/pmset", &["-g", "batt"]),
    );
    let battery = power.as_deref().and_then(battery);
    serde_json::json!({
        "platform": "macos",
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "name": name,
        "macos_version": macos,
        "battery_percent": battery.map(|b| b.0),
        "on_charger": battery.map(|b| b.1),
    })
}

impl Plugin for MacDevice {
    fn id(&self) -> &str {
        ID
    }
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: vec![STATUS.into()],
            ..Default::default()
        }
    }

    async fn on_message(&mut self, en: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(request)) = en.payload else {
            return Ok(None);
        };
        let available = request.action == STATUS;
        let (status, data_json, error) = if available {
            (
                ActionStatus::ActionOk,
                status().await.to_string().into_bytes(),
                String::new(),
            )
        } else {
            (
                ActionStatus::ActionNotFound,
                Vec::new(),
                "unknown macOS status action".into(),
            )
        };
        Ok(Some(Envelope {
            payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                action_id: request.action_id,
                status: status as i32,
                data_json,
                error,
            })),
            ..Default::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_from_pmset() {
        let laptop = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t87%; discharging; 5:10 remaining present: true";
        assert_eq!(battery(laptop), Some((87, false)));
        let charging = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true";
        assert_eq!(battery(charging), Some((100, true)));
        assert_eq!(battery("Now drawing from 'AC Power'"), None);
    }

    #[tokio::test]
    async fn status_names_the_system() {
        let status = status().await;
        assert_eq!(status["platform"], "macos");
        assert!(status["macos_version"].is_string());
    }
}
