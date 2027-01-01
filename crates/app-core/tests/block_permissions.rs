//! a widget that asks for weather goes through a real kernel, which checks the
//! permission the plugin's own manifest names

mod support;

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::block_poll::{tick, Access, BlockInputs, Poller};
use app_core::config::AppRole;
use app_core::kernel::{kernel_config, KernelHandle};
use serde_json::json;
use support::{kernel, loaded, secret};
use theme::look_change::Files;
use vynkor::utils::config::PluginDef;
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::{Plugin, VynkorClient, VynkorError};

const NETWORK: &str = "PERMISSION_NETWORK";

/// stands in for the `weather` plugin, counts the calls that reach it
#[derive(Clone, Default)]
struct Weather(Arc<AtomicUsize>);

impl Plugin for Weather {
    fn id(&self) -> &str {
        "weather"
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: vec!["weather_now".into(), "weather_forecast".into()],
            permissions: vec![NETWORK.into()],
            ..Default::default()
        }
    }
    async fn on_message(&mut self, e: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(req)) = e.payload else {
            return Ok(None);
        };
        self.0.fetch_add(1, Ordering::SeqCst);
        let data = json!({"current": {"temperature_2m": 21.5}});
        Ok(Some(Envelope {
            payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                action_id: req.action_id,
                status: ActionStatus::ActionOk as i32,
                data_json: data.to_string().into_bytes(),
                error: String::new(),
            })),
            ..Default::default()
        }))
    }
}

struct Stand {
    kernel: KernelHandle,
    link: AgentLink,
    files: Files,
    calls: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

/// a host whose weather plugin is installed the usual way, `plugin.json` beside its binary
async fn stand() -> Stand {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("weather");
    std::fs::create_dir(&home).unwrap();
    let binary = home.join("weather");
    std::fs::write(&binary, "#!/bin/sh\nexec sleep 3600\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let action = |name: &str| json!({"name": name, "description": "x", "risk": "low", "permission": NETWORK});
    std::fs::write(
        home.join("plugin.json"),
        json!({
            "plugin_id": "weather", "version": "0.1.3", "permissions": [NETWORK],
            "kernel_compatibility_range": {"min": "0.1.0", "max": "*"},
            "binary": "weather", "events": [], "files": ["weather", "plugin.json"],
            "actions": [action("weather_now"), action("weather_forecast")],
        })
        .to_string(),
    )
    .unwrap();
    let s = secret();
    let mut kcfg = kernel(dir.path(), &s);
    kcfg.plugins = vec![PluginDef {
        id: "weather".into(),
        binary: binary.display().to_string(),
        ..Default::default()
    }];
    let cfg = loaded(kcfg, AppRole::Host);
    let kernel = KernelHandle::start(&cfg).await.unwrap();

    let fake = Weather::default();
    let (calls, sock) = (fake.0.clone(), kernel.socket_path.clone());
    let token = vynkor::auth::jwt::mint_device_token(
        s.as_bytes(),
        "weather",
        vec![NETWORK.into()],
        vec![],
        3600,
        "vynkor",
    )
    .unwrap();
    tokio::spawn(async move {
        let mac = vynkor::auth::plugin_key::plugin_mac_secret(s.as_bytes(), "weather");
        let client = VynkorClient::connect_with_secret(&sock, mac.as_bytes())
            .await
            .unwrap();
        fake.clone().serve(client, &token).await
    });
    let link = AgentLink::spawn(
        kernel.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        kernel.status.clone(),
    );
    let base = dir.path().join("vynkor");
    let files = Files::new(base.join("look.json"), base.join("theme.json"));
    Stand {
        kernel,
        link,
        files,
        calls,
        _dir: dir,
    }
}

impl Stand {
    async fn tick(&self, poller: &Mutex<Poller>) -> BlockInputs {
        let mut all = tick(poller, &self.link, &self.files, None).await;
        assert_eq!(all.len(), 1);
        all.remove(0).1
    }

    /// ticks, each with a fresh poller, until the plugin and the link are both up
    async fn settled(&self) -> BlockInputs {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let got = self.tick(&Mutex::default()).await;
            let starting = got.loading;
            if !starting || Instant::now() > end {
                return got;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[tokio::test]
async fn the_ready_made_weather_widget_gets_its_weather() {
    let s = stand().await;
    let c = blocks::Catalog::builtin();
    let w = c.get("weather").unwrap();
    blocks::origin::install(&s.files, w, "weather", None, None, "you", "Added").unwrap();
    let got = s.settled().await;
    assert_eq!(got.error, "");
    assert_eq!(got.values["temp"], json!(21.5));
    assert!(s.calls.load(Ordering::SeqCst) > 0);
    s.kernel.stop().await.unwrap();
}

#[tokio::test]
async fn a_made_widget_asks_the_person_before_the_plugin() {
    let s = stand().await;
    let code = "export component Block inherits Rectangle { in property <float> temp; }";
    let spec = r#"{"title":"Mine","sources":{"w":{"action":"weather_now","every":"15m"}},
        "fields":{"temp":{"from":"w","path":"/current/temperature_2m","type":"number"}}}"#;
    blocks::store::put(&s.files, "mine", code, spec, None, "assistant", "x").unwrap();
    for _ in 0..20 {
        let got = s.tick(&Mutex::default()).await;
        assert_eq!(got.access, Access::Ask);
        assert_eq!(got.values["temp"], json!(0.0));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(s.calls.load(Ordering::SeqCst), 0);
    blocks::access::allow(&s.files, "mine").unwrap();
    let got = s.settled().await;
    assert_eq!(
        (got.access, &got.values["temp"]),
        (Access::Open, &json!(21.5))
    );
    s.kernel.stop().await.unwrap();
}
