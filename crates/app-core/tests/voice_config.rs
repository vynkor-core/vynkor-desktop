mod support;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::config::{AppRole, VoiceConfig, VoiceProvider};
use app_core::kernel::{kernel_config, KernelHandle};
use app_core::voice::{build_providers, Engines, SecretsKeySource, VoiceStatus};
use support::{kernel, loaded, secret, serve_secrets, FakeSecrets};
use tokio::sync::watch;
use voice::openai::KeySource;
use voice::{SttProvider, TtsProvider};
use vynkor::bridge::BridgeStatus;
use vynkor::utils::config::{Config, PluginDef};

/// a link to nowhere: openai sides without a key never use it
fn idle_link() -> AgentLink {
    let (_, status) = watch::channel(BridgeStatus::Disabled);
    AgentLink::spawn("/nonexistent/vyn.sock".into(), None, status)
}

/// an url nothing listens on
fn closed_url() -> String {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    format!("http://127.0.0.1:{port}/v1")
}

async fn build(
    cfg: &VoiceConfig,
    kernel: &Config,
    worker: anyhow::Result<PathBuf>,
) -> anyhow::Result<(Arc<dyn SttProvider>, Arc<dyn TtsProvider>)> {
    let worker = worker.map_err(|e| e.to_string());
    let find = move || worker.clone().map_err(anyhow::Error::msg);
    let (status, _) = watch::channel(VoiceStatus::Preparing(None));
    let root = tempfile::tempdir().unwrap();
    let engines = Engines {
        worker: &find,
        models_root: root.path(),
        status: &status,
    };
    build_providers(cfg, &idle_link(), kernel, &engines).await
}

async fn stt_error(stt: Arc<dyn SttProvider>) -> String {
    tokio::task::spawn_blocking(move || {
        let s = stt.start("ru")?;
        s.finish()
    })
    .await
    .unwrap()
    .map(|t| panic!("no server, yet heard {t}"))
    .unwrap_or_else(|e: anyhow::Error| format!("{e:#}"))
}

async fn tts_error(tts: Arc<dyn TtsProvider>) -> String {
    tokio::task::spawn_blocking(move || tts.synthesize("Привет.", &mut |_| true))
        .await
        .unwrap()
        .map(|_| panic!("no server, yet spoke"))
        .unwrap_or_else(|e| format!("{e:#}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_selection_per_side() {
    let no_worker = || Err(anyhow::anyhow!("speech engine not installed: /x"));
    let url = closed_url();

    // openai on both sides needs no worker and no models
    let mut cfg = VoiceConfig::default();
    cfg.stt.provider = VoiceProvider::Openai;
    cfg.stt.base_url = Some(url.clone());
    cfg.tts.provider = VoiceProvider::Openai;
    cfg.tts.base_url = Some(url.clone());
    let (stt, tts) = build(&cfg, &Config::default(), no_worker()).await.unwrap();
    assert!(stt_error(stt)
        .await
        .starts_with(&format!("stt openai: POST {url}/audio/transcriptions")),);
    assert!(tts_error(tts)
        .await
        .starts_with(&format!("tts openai: POST {url}/audio/speech")));

    // sherpa stt + openai tts: the worker is required again
    cfg.stt.provider = VoiceProvider::Sherpa;
    cfg.stt.model_dir = Some("/m/stt".into());
    let e = build(&cfg, &Config::default(), no_worker())
        .await
        .err()
        .expect("no worker");
    assert_eq!(format!("{e:#}"), "speech engine not installed: /x");
    let (stt, tts) = build(&cfg, &Config::default(), Ok("/nonexistent/worker".into()))
        .await
        .unwrap();
    assert!(stt_error(stt)
        .await
        .starts_with("could not start the speech recognition worker"),);
    assert!(tts_error(tts).await.starts_with("tts openai: "));
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_speech_is_refused_and_recognition_stays() {
    let mut cfg = VoiceConfig::default();
    cfg.stt.provider = VoiceProvider::Openai;
    cfg.stt.base_url = Some(closed_url());
    cfg.tts.provider = VoiceProvider::Openai;
    for url in [None, Some("https://api.openai.com/v1".to_string())] {
        cfg.tts.base_url = url;
        let (stt, tts) = build(&cfg, &Config::default(), Ok("/w".into()))
            .await
            .unwrap();
        assert!(tts_error(tts).await.contains("On this computer"));
        assert!(stt_error(stt).await.starts_with("stt openai: POST"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn key_secret_without_secrets_plugin_is_an_error() {
    let mut cfg = VoiceConfig::default();
    cfg.stt.provider = VoiceProvider::Openai;
    cfg.tts.provider = VoiceProvider::Openai;
    cfg.tts.key_secret = Some("voice_openai_key".into());
    let e = build(&cfg, &Config::default(), Ok("/w".into()))
        .await
        .err()
        .expect("must fail");
    assert_eq!(
        format!("{e:#}"),
        "voice: key_secret is set but the secrets plugin is not configured"
    );
    let kernel = Config {
        plugins: vec![PluginDef {
            id: "secrets".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(build(&cfg, &kernel, Ok("/w".into())).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_key_source_caches_and_refreshes() {
    let dir = tempfile::tempdir().unwrap();
    let s = secret();
    let cfg = loaded(kernel(dir.path(), &s), AppRole::Host);
    let k = KernelHandle::start(&cfg).await.unwrap();
    let fake = FakeSecrets::default();
    fake.vault
        .lock()
        .unwrap()
        .insert("voice_openai_key".into(), "sk-1".into());
    let (sock, s2, f) = (k.socket_path.clone(), s.clone(), fake.clone());
    tokio::spawn(async move { serve_secrets(&sock, &s2, f).await });
    let link = AgentLink::spawn(
        k.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        k.status.clone(),
    );

    let keys = Arc::new(SecretsKeySource::new(link.clone(), "voice_openai_key"));
    let key = |refresh| {
        let keys = keys.clone();
        async move {
            tokio::task::spawn_blocking(move || keys.key(refresh))
                .await
                .unwrap()
        }
    };
    // the link and the fake plugin come up in the background
    let deadline = Instant::now() + Duration::from_secs(10);
    let first = loop {
        match key(false).await {
            Ok(k) => break k,
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => panic!("{e:#}"),
        }
    };
    assert_eq!(first.as_deref(), Some("sk-1"));
    let gets = fake.gets.load(Ordering::SeqCst);
    // cached: the vault is not asked again
    assert_eq!(key(false).await.unwrap().as_deref(), Some("sk-1"));
    assert_eq!(fake.gets.load(Ordering::SeqCst), gets);
    // a rotated key shows only on refresh
    link.secret_set("voice_openai_key", "sk-2").await.unwrap();
    assert_eq!(key(false).await.unwrap().as_deref(), Some("sk-1"));
    assert_eq!(key(true).await.unwrap().as_deref(), Some("sk-2"));
    assert_eq!(fake.gets.load(Ordering::SeqCst), gets + 1);

    let missing = SecretsKeySource::new(link, "nope");
    let e = tokio::task::spawn_blocking(move || missing.key(false))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "no API key `nope` — set it with `vynkor-desktop ctl secret set nope`"
    );
    k.stop().await.unwrap();
}
