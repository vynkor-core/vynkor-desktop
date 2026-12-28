use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::local_settings::{self, LocalSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppRole {
    #[default]
    Host,
    Client,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DesktopConfig {
    #[serde(default)]
    pub role: AppRole,
    /// ctl socket; None = $XDG_RUNTIME_DIR/vynkor-desktop/ctl.sock
    #[serde(default)]
    pub ctl_socket: Option<PathBuf>,
    /// the window binary; None = `vynkor-ui` next to this executable
    #[serde(default)]
    pub ui_binary: Option<PathBuf>,
    #[serde(default)]
    pub hotkey: HotkeyConfig,
    #[serde(default)]
    pub voice: VoiceConfig,
    #[serde(default)]
    pub assistants: crate::assistants::AssistantsConfig,
}

pub use platform::trigger::DEFAULT as DEFAULT_HOTKEY;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConfig {
    #[serde(default)]
    pub stt: SttConfig,
    #[serde(default)]
    pub tts: TtsConfig,
    /// models are dropped after this long without a turn
    #[serde(default = "default_idle_unload")]
    pub idle_unload_secs: u64,
    /// skip stt when the capture holds no speech
    #[serde(default = "default_vad")]
    pub vad: bool,
    /// minimum voiced time (ms) for a capture to count as speech
    #[serde(default = "default_vad_min_speech_ms")]
    pub vad_min_speech_ms: u64,
    /// after a tap (not a held key) a pause sends what was said
    #[serde(default = "yes")]
    pub auto_stop: bool,
    /// that pause (ms)
    #[serde(default = "default_auto_stop_ms")]
    pub auto_stop_ms: u64,
    /// listen again after each answer until nobody replies (with `auto_stop`)
    #[serde(default = "yes")]
    pub conversation: bool,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        VoiceConfig {
            stt: SttConfig::default(),
            tts: TtsConfig::default(),
            idle_unload_secs: default_idle_unload(),
            vad: default_vad(),
            vad_min_speech_ms: default_vad_min_speech_ms(),
            auto_stop: true,
            auto_stop_ms: default_auto_stop_ms(),
            conversation: true,
        }
    }
}

fn default_idle_unload() -> u64 {
    300
}

fn default_vad() -> bool {
    true
}

fn yes() -> bool {
    true
}

fn default_auto_stop_ms() -> u64 {
    1200
}

fn default_vad_min_speech_ms() -> u64 {
    200
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VoiceProvider {
    #[default]
    Sherpa,
    /// any `/v1/audio/transcriptions` and `/v1/audio/speech` server
    Openai,
}

pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// OpenAI itself, not a server that speaks its API
fn is_openai(base_url: &str) -> bool {
    url::Url::parse(base_url.trim()).is_ok_and(|u| {
        u.host_str()
            .is_some_and(|h| h.trim_end_matches('.') == "api.openai.com")
    })
}

/// what the settings field leaves behind when it is cleared
fn filled(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SttModelType {
    #[default]
    Transducer,
    Whisper,
    #[serde(rename = "sense-voice")]
    SenseVoice,
    Omnilingual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TtsModelType {
    #[default]
    Piper,
    Kokoro,
    Supertonic,
}

impl SttModelType {
    /// the worker's name for it
    pub fn engine(self) -> &'static str {
        match self {
            SttModelType::Transducer => "transducer",
            SttModelType::Whisper => "whisper",
            SttModelType::SenseVoice => "sense-voice",
            SttModelType::Omnilingual => "omnilingual",
        }
    }
}

impl TtsModelType {
    pub fn engine(self) -> &'static str {
        match self {
            TtsModelType::Piper => "piper",
            TtsModelType::Kokoro => "kokoro",
            TtsModelType::Supertonic => "supertonic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SttConfig {
    #[serde(default)]
    pub provider: VoiceProvider,
    /// set: use this dir and never download
    #[serde(default)]
    pub model_dir: Option<PathBuf>,
    /// what is in `model_dir`
    #[serde(default)]
    pub model_type: SttModelType,
    #[serde(default = "default_language")]
    pub language: String,
    /// openai: None = api.openai.com
    #[serde(default)]
    pub base_url: Option<String>,
    /// openai: None = gpt-transcribe at OpenAI, whisper-1 on other servers
    #[serde(default)]
    pub model: Option<String>,
    /// openai: the API key's name in the `secrets` plugin; None = no
    /// Authorization header (a local server)
    #[serde(default)]
    pub key_secret: Option<String>,
}

impl Default for SttConfig {
    fn default() -> Self {
        SttConfig {
            provider: VoiceProvider::default(),
            model_dir: None,
            model_type: SttModelType::default(),
            language: default_language(),
            base_url: None,
            model: None,
            key_secret: None,
        }
    }
}

impl SttConfig {
    pub fn server(&self) -> &str {
        filled(&self.base_url).unwrap_or(OPENAI_BASE_URL)
    }

    /// OpenAI shuts down whisper-1 on 2027-02-26; compatible servers know
    /// that id and not the newer ones
    pub fn server_model(&self) -> &str {
        filled(&self.model).unwrap_or(if is_openai(self.server()) {
            voice::openai_stt::OPENAI_MODEL
        } else {
            "whisper-1"
        })
    }
}

impl TtsConfig {
    /// None: no server is set, or it is OpenAI, which shuts down its
    /// `/audio/speech` models on 2027-01-06 with no replacement for that API
    pub fn server(&self) -> Option<&str> {
        filled(&self.base_url).filter(|u| !is_openai(u))
    }
}

fn default_language() -> String {
    "ru".into()
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TtsConfig {
    #[serde(default)]
    pub provider: VoiceProvider,
    /// set: use this dir and never download
    #[serde(default)]
    pub model_dir: Option<PathBuf>,
    /// what is in `model_dir`
    #[serde(default)]
    pub model_type: TtsModelType,
    /// sherpa: `sid:N` for a multi-speaker model; openai: the voice name
    /// (None = alloy)
    #[serde(default)]
    pub voice: Option<String>,
    /// openai: required, and not OpenAI itself (see `server`)
    #[serde(default)]
    pub base_url: Option<String>,
    /// openai: None = tts-1
    #[serde(default)]
    pub model: Option<String>,
    /// openai: the API key's name in the `secrets` plugin; None = no
    /// Authorization header (a local server)
    #[serde(default)]
    pub key_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct HotkeyConfig {
    /// the push-to-talk key, like `CTRL+SUPER+space`; empty: no shortcut
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

impl HotkeyConfig {
    pub fn trigger(&self) -> &str {
        self.trigger.as_deref().unwrap_or(DEFAULT_HOTKEY)
    }
}

pub struct LoadedConfig {
    pub path: PathBuf,
    pub kernel: vynkor::utils::config::Config,
    pub desktop: DesktopConfig,
    /// what `desktop.local.yaml` held, already laid over `desktop` and `kernel.bridge`
    pub local: Option<LocalSettings>,
    /// the message for the user when `desktop.local.yaml` was ignored because it is unusable
    pub local_error: Option<String>,
    /// the main config file was there (a first run has none)
    pub main_exists: bool,
}

/// no main config and no role chosen yet: nobody has set this app up
pub fn first_run(cfg: &LoadedConfig) -> bool {
    let local = cfg.local.as_ref();
    let asking = local
        .and_then(|l| l.onboarding.as_deref())
        .is_some_and(|step| ["language", "prefs", "role"].contains(&step));
    (!cfg.main_exists || asking) && local.and_then(|l| l.role).is_none()
}

/// one of [`local_settings::STEPS`]: where the setup wizard stands. An install that has a
/// config of its own never sees it
pub fn onboarding_step(cfg: &LoadedConfig) -> String {
    match cfg.local.as_ref().and_then(|l| l.onboarding.as_deref()) {
        Some(step) => step.to_string(),
        None if first_run(cfg) => "language".into(),
        None => "done".into(),
    }
}

/// what the voice runs with; None until the first-run wizard knows the language, so that
/// no model is downloaded for the wrong one
pub fn voice_input(cfg: &LoadedConfig) -> Option<VoiceInput> {
    (onboarding_step(cfg) != "language").then(|| VoiceInput {
        voice: cfg.desktop.voice.clone(),
        kernel: cfg.kernel.clone(),
    })
}

#[derive(Debug, Clone)]
pub struct VoiceInput {
    pub voice: VoiceConfig,
    /// where the API keys of speech servers come from
    pub kernel: vynkor::utils::config::Config,
}

impl VoiceInput {
    /// whether the voice would run the same way with `other`
    pub fn same(&self, other: &VoiceInput) -> bool {
        let secrets = |v: &VoiceInput| v.kernel.plugins.iter().any(|p| p.id == "secrets");
        self.voice == other.voice && secrets(self) == secrets(other)
    }
}

/// flag -> $VYN_CONFIG -> ~/.config/vyn/config.yaml
pub fn resolve_config_path(flag: Option<&Path>) -> PathBuf {
    if let Some(p) = flag {
        return p.to_path_buf();
    }
    if let Some(p) = std::env::var_os("VYN_CONFIG").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/vynkor/config.yaml")
    } else {
        home.join(".config/vyn/config.yaml")
    }
}

pub fn load(path: &Path) -> anyhow::Result<LoadedConfig> {
    let (local, err) = match local_settings::load(&local_settings::local_path(path)) {
        local_settings::Local::Absent => (None, None),
        local_settings::Local::Valid(s) => (Some(s), None),
        local_settings::Local::Invalid(e) => (None, Some(local_settings::invalid_message(&e))),
    };
    let mut cfg = load_with_local(path, local)?;
    if err.is_some() {
        cfg.local_error = err;
    }
    Ok(cfg)
}

/// `load` with the local settings given instead of read: the way to check
/// that a change fits before it is saved (`local` comes back `None` when not)
pub fn load_with_local(path: &Path, local: Option<LocalSettings>) -> anyhow::Result<LoadedConfig> {
    let main_exists = path.exists();
    let (mut kernel, desktop_doc) = if main_exists {
        let kernel = vynkor::utils::config::load_config(&path.to_string_lossy())
            .with_context(|| format!("loading kernel config {}", path.display()))?;
        let raw = std::fs::read_to_string(path)?;
        let doc: serde_yaml::Value =
            serde_yaml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
        (kernel, doc.get("desktop").cloned())
    } else {
        warn!(path = %path.display(), "config file not found, using defaults");
        (vynkor::utils::config::Config::default(), None)
    };
    let mut desktop_doc = match desktop_doc {
        Some(d @ serde_yaml::Value::Mapping(_)) => d,
        _ => serde_yaml::Value::Mapping(Default::default()),
    };
    // a kernel config written for a client (`role: client`) makes the app
    // one too unless `desktop.role` says otherwise
    if kernel.role == vynkor::utils::config::Role::Client {
        if let serde_yaml::Value::Mapping(m) = &mut desktop_doc {
            m.entry("role".into()).or_insert_with(|| "client".into());
        }
    }
    let mut desktop: DesktopConfig = serde_yaml::from_value(desktop_doc.clone())
        .with_context(|| format!("invalid `desktop:` section in {}", path.display()))?;
    let mut local = local;
    let mut local_error = None;
    if let Some(l) = &local {
        match local_settings::overlay_desktop(desktop_doc, l) {
            Ok(d) => {
                desktop = d;
                if let Some(id) = &l.device_id {
                    kernel.device_id = Some(id.clone());
                }
                if let Some(b) = &l.bridge {
                    // parse() checked it
                    kernel.bridge = serde_yaml::from_value(b.clone()).ok();
                }
            }
            Err(e) => {
                warn!(error = %e, "local settings do not fit the desktop section, ignoring them");
                local_error = Some(local_settings::invalid_message(&format!(
                    "does not fit the desktop section: {e}"
                )));
                local = None;
            }
        }
    }
    #[cfg(target_os = "macos")]
    apply_macos_paths(path, &mut kernel)?;
    add_device_plugin(&mut kernel, desktop.role)?;

    Ok(LoadedConfig {
        path: path.to_path_buf(),
        kernel,
        desktop,
        local,
        local_error,
        main_exists,
    })
}

/// what a clean installation starts with: the kernel refuses to run without a secret of its
/// own. The first-run wizard is noted next to it, as the config file alone would mean that
/// everything is set up
#[cfg(not(target_os = "macos"))]
pub fn prepare_config(path: &Path) -> anyhow::Result<()> {
    if path.exists() {
        return Ok(());
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let local = local_settings::local_path(path);
    if !local.exists() {
        let first = LocalSettings {
            onboarding: Some("language".into()),
            ..Default::default()
        };
        local_settings::save(&local, &first)?;
    }
    write_new(dir, path, &format!("jwt_secret: {}\n", new_secret()?))
}

fn new_secret() -> anyhow::Result<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use ring::rand::{SecureRandom, SystemRandom};
    let mut secret = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| anyhow::anyhow!("cannot create local authentication secret"))?;
    Ok(URL_SAFE_NO_PAD.encode(secret))
}

/// private (0600) and never over a file that is there
fn write_new(dir: &Path, path: &Path, text: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error.into()),
    }
}

/// Seed authentication for a clean installation without replacing user files.
#[cfg(target_os = "macos")]
pub fn prepare_mac_config(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    if path.exists() {
        return Ok(());
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    anyhow::ensure!(
        meta.is_dir() && meta.uid() == ipc_local::effective_uid() && meta.mode() & 0o022 == 0,
        "configuration directory must be privately writable"
    );
    let secret = new_secret()?;
    write_new(
        dir,
        path,
        &format!("jwt_secret: {secret}\nbind: 127.0.0.1\ndesktop:\n  role: client\n"),
    )
}

#[cfg(target_os = "macos")]
fn apply_macos_paths(
    path: &Path,
    kernel: &mut vynkor::utils::config::Config,
) -> anyhow::Result<()> {
    let explicit: serde_yaml::Value = if path.exists() {
        serde_yaml::from_str(&std::fs::read_to_string(path)?)?
    } else {
        serde_yaml::Value::Null
    };
    let runtime = ipc_local::runtime_dir().context("no private macOS runtime directory")?;
    let support = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for (key, value, fallback) in [
        ("data_dir", &mut kernel.data_dir, support.join("data")),
        ("log_file", &mut kernel.log_file, support.join("kernel.log")),
        ("pid_file", &mut kernel.pid_file, runtime.join("vyn.pid")),
        ("tmp_dir", &mut kernel.tmp_dir, runtime.clone()),
    ] {
        if explicit.get(key).is_none() {
            *value = fallback;
        }
    }
    if explicit.get("socket_path").is_none() {
        kernel.socket_path = runtime.join("vyn.sock").to_string_lossy().into_owned();
    }
    Ok(())
}

/// the plugin a client brings itself: always on a Mac, elsewhere when it was paired with
/// nothing else to share
fn add_device_plugin(
    kernel: &mut vynkor::utils::config::Config,
    role: AppRole,
) -> anyhow::Result<()> {
    let id = crate::device::ID;
    let mirrored = kernel
        .bridge
        .as_ref()
        .is_some_and(|b| b.mirror.iter().any(|m| m == id));
    if role != AppRole::Client || !(cfg!(target_os = "macos") || mirrored) {
        return Ok(());
    }
    kernel.plugins.retain(|plugin| plugin.id != id);
    kernel.plugins.push(vynkor::utils::config::PluginDef {
        id: id.into(),
        binary: std::env::current_exe()?.to_string_lossy().into_owned(),
        args: vec![crate::device::COMMAND.into()],
        restart: "on-failure".into(),
        max_restarts: 5,
        max_vmem_mb: Some(0),
        ..Default::default()
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // env is process-global; serialize tests that touch it
    static ENV: Mutex<()> = Mutex::new(());

    fn write(dir: &Path, yaml: &str) -> PathBuf {
        let p = dir.join("config.yaml");
        std::fs::write(&p, yaml).unwrap();
        p
    }

    #[test]
    fn kernel_config_ignores_desktop_section() {
        let d = tempdir();
        let p = write(&d, "port: 9999\ndesktop:\n  role: client\n");
        let c = load(&p).unwrap();
        assert_eq!(c.kernel.port, 9999);
        assert_eq!(c.desktop.role, AppRole::Client);
    }

    #[test]
    fn a_client_kernel_config_makes_a_client_app() {
        let d = tempdir();
        let client = "role: client\nbridge:\n  host_url: http://127.0.0.1:1\n";
        let p = write(&d, client);
        assert_eq!(load(&p).unwrap().desktop.role, AppRole::Client);
        // desktop.role still wins
        let p = write(&d, &format!("{client}desktop:\n  role: host\n"));
        assert_eq!(load(&p).unwrap().desktop.role, AppRole::Host);
    }

    #[test]
    fn desktop_section_rejects_unknown_keys() {
        let d = tempdir();
        let p = write(&d, "port: 9999\ndesktop:\n  rol: client\n");
        let err = format!("{:#}", load(&p).err().expect("must fail"));
        assert!(err.contains("rol"), "{err}");
    }

    #[test]
    fn missing_config_uses_defaults_and_names_path() {
        let d = tempdir();
        let p = d.join("nope.yaml");
        let c = load(&p).unwrap();
        assert_eq!(c.path, p);
        assert_eq!(c.desktop.role, AppRole::Host);
        assert!(c.desktop.ctl_socket.is_none());
        assert_eq!(c.desktop.hotkey.trigger(), DEFAULT_HOTKEY);
    }

    #[test]
    fn hotkey_trigger_from_config() {
        let d = tempdir();
        let p = write(&d, "desktop:\n  hotkey:\n    trigger: CTRL+F9\n");
        assert_eq!(load(&p).unwrap().desktop.hotkey.trigger(), "CTRL+F9");
    }

    #[test]
    fn voice_defaults_and_overrides() {
        let d = tempdir();
        let p = write(&d, "desktop:\n  role: host\n");
        let v = load(&p).unwrap().desktop.voice;
        assert_eq!(v.stt.language, "ru");
        assert_eq!(v.stt.model_type, SttModelType::Transducer);
        assert_eq!(v.tts.model_type, TtsModelType::Piper);
        assert!(v.stt.model_dir.is_none() && v.tts.model_dir.is_none());
        assert_eq!(v.idle_unload_secs, 300);
        assert!(v.vad);
        assert_eq!(v.vad_min_speech_ms, 200);

        let p = write(
            &d,
            "desktop:\n  voice:\n    stt: {model_dir: /m/stt, model_type: whisper, language: en}\n    \
             tts: {model_type: kokoro, voice: \"sid:3\"}\n    idle_unload_secs: 60\n    \
             vad: false\n    vad_min_speech_ms: 350\n",
        );
        let v = load(&p).unwrap().desktop.voice;
        assert_eq!(v.stt.model_dir, Some(PathBuf::from("/m/stt")));
        assert_eq!(v.stt.model_type, SttModelType::Whisper);
        assert_eq!(v.stt.language, "en");
        assert_eq!(v.tts.model_type, TtsModelType::Kokoro);
        assert_eq!(v.tts.voice.as_deref(), Some("sid:3"));
        assert_eq!(v.idle_unload_secs, 60);
        assert!(!v.vad);
        assert_eq!(v.vad_min_speech_ms, 350);

        let p = write(&d, "desktop:\n  voice:\n    stt: {provider: whisper}\n");
        assert!(load(&p).is_err(), "unknown provider must be refused");
    }

    #[test]
    fn openai_voice_settings() {
        let d = tempdir();
        let p = write(
            &d,
            "desktop:\n  voice:\n    stt: {provider: openai, model: whisper-1, key_secret: voice_openai_key}\n    \
             tts: {provider: openai, base_url: \"http://127.0.0.1:8000/v1\", voice: nova}\n",
        );
        let v = load(&p).unwrap().desktop.voice;
        assert_eq!(v.stt.provider, VoiceProvider::Openai);
        assert_eq!(v.stt.base_url, None);
        assert_eq!(v.stt.model.as_deref(), Some("whisper-1"));
        assert_eq!(v.stt.key_secret.as_deref(), Some("voice_openai_key"));
        assert_eq!(v.tts.provider, VoiceProvider::Openai);
        assert_eq!(v.tts.base_url.as_deref(), Some("http://127.0.0.1:8000/v1"));
        assert_eq!(v.tts.voice.as_deref(), Some("nova"));
        assert!(v.tts.key_secret.is_none());

        let p = write(
            &d,
            "desktop:\n  voice:\n    tts: {provider: openai, key: sk-x}\n",
        );
        assert!(
            load(&p).is_err(),
            "a key in the config file must be refused"
        );
    }

    #[test]
    fn speech_needs_a_server_that_is_not_openai() {
        let tts = |u: Option<&str>| TtsConfig {
            base_url: u.map(Into::into),
            ..Default::default()
        };
        for u in [
            None,
            Some(" "),
            Some("https://api.openai.com/v1"),
            Some("https://API.OpenAI.com.:443/v1/"),
        ] {
            assert_eq!(tts(u).server(), None, "{u:?}");
        }
        for u in [
            "http://127.0.0.1:8000/v1",
            "https://api.groq.com/openai/v1",
            "https://api.openai.com.example.org/v1",
        ] {
            assert_eq!(tts(Some(u)).server(), Some(u));
        }
    }

    #[test]
    fn recognition_model_follows_the_server() {
        let model = |u: Option<&str>, m: Option<&str>| {
            SttConfig {
                base_url: u.map(Into::into),
                model: m.map(Into::into),
                ..Default::default()
            }
            .server_model()
            .to_string()
        };
        assert_eq!(model(None, None), "gpt-transcribe");
        assert_eq!(model(Some(OPENAI_BASE_URL), None), "gpt-transcribe");
        assert_eq!(model(Some("http://127.0.0.1:8000/v1"), None), "whisper-1");
        assert_eq!(model(None, Some("whisper-1")), "whisper-1");
    }

    #[test]
    fn config_flag_beats_env() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("VYN_CONFIG", "/from/env.yaml");
        let flag = PathBuf::from("/from/flag.yaml");
        assert_eq!(resolve_config_path(Some(&flag)), flag);
        assert_eq!(resolve_config_path(None), PathBuf::from("/from/env.yaml"));
        std::env::remove_var("VYN_CONFIG");
    }

    fn tempdir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "vd-cfg-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn mac_first_run_config_is_private_and_keeps_existing_secret() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("settings/config.yaml");
    prepare_mac_config(&path).unwrap();
    let initial = std::fs::read(&path).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    prepare_mac_config(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), initial);
    let loaded = load(&path).unwrap();
    assert!(loaded
        .kernel
        .jwt_secret
        .as_ref()
        .is_some_and(|key| key.len() >= 32));
    assert_eq!(loaded.kernel.bind.as_deref(), Some("127.0.0.1"));
    assert_eq!(loaded.desktop.role, AppRole::Client);
    assert!(loaded
        .kernel
        .plugins
        .iter()
        .any(|p| p.id == crate::device::ID));
}
