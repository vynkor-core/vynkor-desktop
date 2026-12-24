//! Read-only status of this computer, built in. The embedded bridge requires at
//! least one local capability to mirror, and a fresh client has no other plugin.
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::{Plugin, VynkorError};

#[cfg(target_os = "macos")]
pub const ID: &str = "mac-desktop";
#[cfg(target_os = "macos")]
const STATUS: &str = "mac_desktop_status";
#[cfg(not(target_os = "macos"))]
pub const ID: &str = "linux-desktop";
#[cfg(not(target_os = "macos"))]
const STATUS: &str = "linux_desktop_status";
/// the app's own subcommand that runs it
pub const COMMAND: &str = "device-plugin";

pub struct Device;

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
/// `pmset -g batt`: charge in percent and whether it runs on the charger.
/// None on a Mac without a battery.
fn battery(pmset: &str) -> Option<(u8, bool)> {
    let percent = pmset
        .split_whitespace()
        .find_map(|word| word.trim_end_matches(';').strip_suffix('%')?.parse().ok())?;
    Some((percent, pmset.contains("'AC Power'")))
}

#[cfg(target_os = "macos")]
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

/// one trimmed line of a small system file
#[cfg(not(target_os = "macos"))]
fn line(path: impl AsRef<std::path::Path>) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(not(target_os = "macos"))]
async fn status() -> serde_json::Value {
    let os = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| os_name(&t));
    let supplies = std::fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten();
    // the computer's own battery, not a mouse's
    let battery = supplies
        .map(|e| e.path())
        .find(|p| {
            line(p.join("type")).as_deref() == Some("Battery")
                && line(p.join("scope")).as_deref() != Some("Device")
        })
        .and_then(|p| {
            let percent: u8 = line(p.join("capacity"))?.parse().ok()?;
            Some((percent, line(p.join("status"))? != "Discharging"))
        });
    serde_json::json!({
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "name": line("/proc/sys/kernel/hostname"),
        "os_version": os,
        "battery_percent": battery.map(|b| b.0),
        "on_charger": battery.map(|b| b.1),
    })
}

/// `PRETTY_NAME` of `/etc/os-release`
#[cfg(not(target_os = "macos"))]
fn os_name(os_release: &str) -> Option<String> {
    let name = os_release
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
    Some(name.trim_matches('"').to_string())
}

impl Plugin for Device {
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
                "unknown status action".into(),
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

    #[cfg(target_os = "macos")]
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
        assert_eq!(status["platform"], std::env::consts::OS);
        assert!(status["name"].is_string());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn name_from_os_release() {
        let arch = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n";
        assert_eq!(os_name(arch).as_deref(), Some("Arch Linux"));
        assert_eq!(os_name("ID=x\n"), None);
    }
}
