//! `desktop.local.yaml`: what the app itself writes (role, hotkey, voice, the
//! bridge a pairing link produced, the setup wizard's step). It sits next to
//! the main config and is laid over it on load, so a hand-edited main file
//! keeps its comments.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::config::{AppRole, HotkeyConfig};

pub const STEPS: [&str; 8] = [
    "language", "prefs", "role", "pair", "basics", "ai", "test", "done",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<AppRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<HotkeyConfig>,
    /// merged into `desktop.voice` key by key
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<serde_yaml::Value>,
    /// replaces `desktop.assistants` whole
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistants: Option<crate::assistants::AssistantsConfig>,
    /// a kernel `bridge:` section; replaces the main config's
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge: Option<serde_yaml::Value>,
    /// the id the host minted for this device; the bridge token is bound to it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// one of [`STEPS`]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboarding: Option<String>,
}

/// next to the main config
pub fn local_path(main: &Path) -> PathBuf {
    main.with_file_name("desktop.local.yaml")
}

/// what is on disk
// read once and taken apart at once: a box would save nothing
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Local {
    Absent,
    Valid(LocalSettings),
    /// unreadable, an unknown field or a bad value: the app runs on the main
    /// config alone, says so, and never writes over the file
    Invalid(String),
}

impl Local {
    pub fn valid(self) -> Option<LocalSettings> {
        match self {
            Local::Valid(s) => Some(s),
            _ => None,
        }
    }
}

/// the text the user sees for an invalid file
pub fn invalid_message(err: &str) -> String {
    format!("desktop.local.yaml is invalid: {err} — fix or delete it")
}

pub fn load(path: &Path) -> Local {
    let raw = match std::fs::read_to_string(path) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Local::Absent,
        Err(e) => {
            warn!(path = %path.display(), error = %e, "cannot read local settings, ignoring them");
            return Local::Invalid(format!("cannot read it: {e}"));
        }
    };
    match parse(&raw) {
        Ok(s) => Local::Valid(s),
        Err(e) => {
            warn!(path = %path.display(), error = %e, "invalid local settings, ignoring the file");
            Local::Invalid(e)
        }
    }
}

fn parse(raw: &str) -> Result<LocalSettings, String> {
    let s: LocalSettings = serde_yaml::from_str(raw).map_err(|e| e.to_string())?;
    validate(&s)?;
    Ok(s)
}

/// what `load` demands of a file, for a value built in memory
pub fn validate(s: &LocalSettings) -> Result<(), String> {
    if let Some(step) = &s.onboarding {
        if !STEPS.contains(&step.as_str()) {
            return Err(format!("unknown onboarding step `{step}`"));
        }
    }
    if let Some(b) = &s.bridge {
        serde_yaml::from_value::<vynkor::utils::config::BridgeConfig>(b.clone())
            .map_err(|e| format!("bridge: {e}"))?;
    }
    Ok(())
}

/// atomic (tmp + rename), private (0600)
pub fn save(path: &Path, s: &LocalSettings) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let body =
        serde_yaml::to_string(s).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".desktop.local.{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let written = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// `over` laid on `base`: maps merge key by key, anything else is replaced
pub fn merge(base: &mut serde_yaml::Value, over: &serde_yaml::Value) {
    use serde_yaml::Value;
    match (base, over) {
        (Value::Mapping(b), Value::Mapping(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    Some(bv) => merge(bv, v),
                    None => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// the local `role`, `hotkey` and `voice` on top of the `desktop:` section
pub fn overlay_desktop(
    desktop: serde_yaml::Value,
    local: &LocalSettings,
) -> Result<crate::config::DesktopConfig, serde_yaml::Error> {
    let mut d = match desktop {
        serde_yaml::Value::Mapping(_) => desktop,
        _ => serde_yaml::Value::Mapping(Default::default()),
    };
    let mut over = serde_yaml::Mapping::new();
    if let Some(r) = &local.role {
        over.insert("role".into(), serde_yaml::to_value(r)?);
    }
    if let Some(h) = &local.hotkey {
        over.insert("hotkey".into(), serde_yaml::to_value(h)?);
    }
    if let Some(v) = &local.voice {
        over.insert("voice".into(), v.clone());
    }
    merge(&mut d, &serde_yaml::Value::Mapping(over));
    let mut d: crate::config::DesktopConfig = serde_yaml::from_value(d)?;
    if let Some(a) = &local.assistants {
        d.assistants = a.clone();
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, AppRole};
    use std::os::unix::fs::PermissionsExt;

    fn setup(main: Option<&str>, local: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.yaml");
        if let Some(m) = main {
            std::fs::write(&p, m).unwrap();
        }
        if let Some(l) = local {
            std::fs::write(local_path(&p), l).unwrap();
        }
        (d, p)
    }

    #[test]
    fn local_overrides_main_desktop_section() {
        let (_d, p) = setup(
            Some("desktop:\n  role: host\n  hotkey:\n    trigger: CTRL+F9\n  voice:\n    vad: true\n    stt: {language: ru}\n"),
            Some("role: client\nvoice:\n  stt: {language: en}\n  vad: false\n"),
        );
        let c = config::load(&p).unwrap();
        assert_eq!(c.desktop.role, AppRole::Client);
        assert_eq!(c.desktop.hotkey.trigger(), "CTRL+F9");
        assert_eq!(c.desktop.voice.stt.language, "en");
        assert!(!c.desktop.voice.vad);
        assert_eq!(c.desktop.voice.idle_unload_secs, 300);
    }

    #[test]
    fn bridge_from_local_reaches_kernel_config() {
        let (_d, p) = setup(
            Some("desktop:\n  role: client\n"),
            Some("bridge:\n  host_url: https://10.0.0.5:7777\n  token: tok\n  secret: sec\n"),
        );
        let c = config::load(&p).unwrap();
        let k = crate::kernel::kernel_config(&c);
        let b = k.bridge.expect("bridge");
        assert_eq!(b.host_url, "https://10.0.0.5:7777");
        assert_eq!(b.token.as_deref(), Some("tok"));
        assert_eq!(b.secret.as_deref(), Some("sec"));
    }

    #[test]
    fn device_id_from_local_reaches_kernel_config() {
        // the host mints the id the token is bound to; the kernel must register under it
        let (_d, p) = setup(
            Some("device_id: laptop\ndesktop:\n  role: client\n"),
            Some("device_id: dev-abc123\n"),
        );
        let c = config::load(&p).unwrap();
        assert_eq!(c.kernel.device_id.as_deref(), Some("dev-abc123"));
        // without it the main config's stays
        let (_d, p) = setup(Some("device_id: laptop\n"), Some("role: client\n"));
        assert_eq!(
            config::load(&p).unwrap().kernel.device_id.as_deref(),
            Some("laptop")
        );
    }

    #[test]
    fn broken_local_file_is_ignored_with_warning() {
        for bad in [
            "role: [unclosed",
            "rol: client\n",
            "role: robot\n",
            "onboarding: nope\n",
            "bridge: {host_url: 5, token: [x]}\n",
        ] {
            let (_d, p) = setup(
                Some("desktop:\n  role: host\n  hotkey: {trigger: F1}\n"),
                Some(bad),
            );
            assert!(matches!(load(&local_path(&p)), Local::Invalid(_)), "{bad}");
            let c = config::load(&p).unwrap();
            assert_eq!(c.desktop.role, AppRole::Host, "{bad}");
            assert_eq!(c.desktop.hotkey.trigger(), "F1");
            assert!(c.local.is_none());
        }
    }

    #[test]
    fn overlay_that_breaks_the_desktop_section_is_ignored() {
        let (_d, p) = setup(
            Some("desktop:\n  role: host\n"),
            Some("voice:\n  stt: {provider: whisper}\n"),
        );
        let c = config::load(&p).unwrap();
        assert_eq!(c.desktop.role, AppRole::Host);
        assert!(c.local.is_none());
    }

    #[test]
    fn save_is_atomic_and_private() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/desktop.local.yaml");
        let s = LocalSettings {
            role: Some(AppRole::Client),
            onboarding: Some("pair".into()),
            ..Default::default()
        };
        save(&p, &s).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(load(&p), Local::Valid(s.clone()));
        let s2 = LocalSettings {
            onboarding: Some("done".into()),
            ..s
        };
        save(&p, &s2).unwrap();
        assert_eq!(load(&p), Local::Valid(s2));
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn first_run_only_without_any_config() {
        let (_d, p) = setup(None, None);
        assert!(config::first_run(&config::load(&p).unwrap()));
        assert_eq!(
            config::onboarding_step(&config::load(&p).unwrap()),
            "language"
        );
        let (_d, p) = setup(Some("port: 9999\n"), None);
        assert!(!config::first_run(&config::load(&p).unwrap()));
        assert_eq!(config::onboarding_step(&config::load(&p).unwrap()), "done");
        let (_d, p) = setup(None, Some("role: host\nonboarding: ai\n"));
        let c = config::load(&p).unwrap();
        assert!(!config::first_run(&c));
        assert_eq!(config::onboarding_step(&c), "ai");
        let (_d, p) = setup(None, Some("onboarding: role\n"));
        assert!(config::first_run(&config::load(&p).unwrap()));
    }

    #[test]
    fn onboarding_step_persists() {
        let (_d, p) = setup(None, None);
        let lp = local_path(&p);
        let s = LocalSettings {
            role: Some(AppRole::Host),
            onboarding: Some("ai".into()),
            ..Default::default()
        };
        save(&lp, &s).unwrap();
        // the window was closed; the next start resumes at the AI step
        let c = config::load(&p).unwrap();
        assert_eq!(config::onboarding_step(&c), "ai");
        assert_eq!(c.desktop.role, AppRole::Host);
        assert_eq!(c.local.unwrap(), s);
    }
}
