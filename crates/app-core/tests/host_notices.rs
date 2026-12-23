//! a notification shown on the host reaches a paired computer over the bridge

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::config::AppRole;
use app_core::history::sync::Notifier;
use app_core::host_notices::HostNotices;
use app_core::kernel::{kernel_config, KernelHandle};
use serde_json::{json, Value};
use support::{client_kernel, kernel, loaded, secret, token};
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::{Plugin, VynkorClient, VynkorError};

/// the feed of the `notify` plugin, one entry per number
#[derive(Clone, Default)]
struct FakeNotify {
    shown: Arc<Mutex<Vec<&'static str>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Plugin for FakeNotify {
    fn id(&self) -> &str {
        "notify"
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: vec!["notify_feed".into()],
            ..Default::default()
        }
    }
    async fn on_message(&mut self, e: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(req)) = e.payload else {
            return Ok(None);
        };
        let p: Value = serde_json::from_slice(&req.params_json).unwrap();
        let after = p["after"].as_str().unwrap().to_string();
        self.asked.lock().unwrap().push(after.clone());
        let shown = self.shown.lock().unwrap();
        let from = match after.split_once('-') {
            Some((_, n)) => n.parse().unwrap(),
            None => shown.len(),
        };
        let list: Vec<Value> = shown[from..]
            .iter()
            .map(|t| json!({"id": "1-1", "created_at_ms": 1, "title": "Reminder", "message": t}))
            .collect();
        let data =
            json!({"cursor": format!("1-{}", shown.len()), "more": 0, "notifications": list});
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

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..300 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn a_reminder_on_the_host_is_shown_here_once() {
    let (hdir, cdir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let hs = secret();
    let host_cfg = kernel(hdir.path(), &hs);
    let host_url = format!("http://127.0.0.1:{}", host_cfg.port);
    std::fs::create_dir_all(&host_cfg.data_dir).unwrap();
    // the weakest device there is: no grants, no PERMISSION_NOTIFY
    let device = vynkor::auth::device_store::DeviceStore::new(&host_cfg.data_dir, &hs)
        .issue("laptop", "laptop", 3600, None)
        .unwrap();
    let host = KernelHandle::start(&loaded(host_cfg, AppRole::Host))
        .await
        .unwrap();
    let fake = FakeNotify::default();
    fake.shown.lock().unwrap().push("old");
    let (sock, hs2, mut plugin) = (host.socket_path.clone(), hs.clone(), fake.clone());
    tokio::spawn(async move {
        let mac = vynkor::auth::plugin_key::plugin_mac_secret(hs2.as_bytes(), "notify");
        let client = VynkorClient::connect_with_secret(&sock, mac.as_bytes())
            .await
            .unwrap();
        plugin.serve(client, &token(&hs2, "notify")).await
    });
    let cfg = loaded(
        client_kernel(
            cdir.path(),
            &secret(),
            host_url,
            Some((token(&hs, "laptop"), device)),
        ),
        AppRole::Client,
    );
    let client = KernelHandle::start(&cfg).await.unwrap();
    let link = AgentLink::spawn(
        client.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        client.status.clone(),
    );
    until("desktop link", || link.is_connected()).await;
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let show: Notifier = {
        let seen = seen.clone();
        Arc::new(move |t: &str, b: &str| seen.lock().unwrap().push((t.into(), b.into())))
    };
    let mut notices = HostNotices::open(cdir.path().join("place.json"), "host");
    notices.every = Duration::from_millis(100);
    tokio::spawn(notices.run(link, client.status.clone(), show));

    until("the first question", || {
        !fake.asked.lock().unwrap().is_empty()
    })
    .await;
    fake.shown.lock().unwrap().push("Tea is ready");
    until("the reminder", || !seen.lock().unwrap().is_empty()).await;
    let asked = fake.asked.lock().unwrap().len();
    until("two more questions", || {
        fake.asked.lock().unwrap().len() > asked + 1
    })
    .await;
    assert_eq!(
        *seen.lock().unwrap(),
        [("Reminder".to_string(), "Tea is ready".to_string())]
    );
    client.stop().await.unwrap();
    host.stop().await.unwrap();
}
