//! a rule on an event nobody allowed stays silent and fires after the yes: a real kernel
//! with the real `automations` and `database` plugins

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::automations;
use app_core::config;
use app_core::kernel::{kernel_config, KernelHandle};
use app_core::settings_actions::{handle, EVENT_ALLOW};
use app_core::setup::Setup;
use ipc_local::Request;
use serde_json::json;
use support::{free_port, secret};
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::{Plugin, VynkorClient, VynkorError};

const NOTIFY: &str = "PERMISSION_NOTIFY";
const NETWORK: &str = "PERMISSION_NETWORK";
const EVENT: &str = "plugin.presence.arrived";

/// stands in for `notify`: counts what would pop up on the screen
#[derive(Clone, Default)]
struct Notes(Arc<AtomicUsize>);

impl Plugin for Notes {
    fn id(&self) -> &str {
        "notify"
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: vec!["notify_send".into(), "web_get".into()],
            permissions: vec![NOTIFY.into(), NETWORK.into()],
            ..Default::default()
        }
    }
    async fn on_message(&mut self, e: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(req)) = e.payload else {
            return Ok(None);
        };
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Some(Envelope {
            payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                action_id: req.action_id,
                status: ActionStatus::ActionOk as i32,
                data_json: b"{}".to_vec(),
                error: String::new(),
            })),
            ..Default::default()
        }))
    }
}

async fn client(sock: &str, secret: &str, id: &str) -> VynkorClient {
    let mac = vynkor::auth::plugin_key::plugin_mac_secret(secret.as_bytes(), id);
    VynkorClient::connect_with_secret(sock, mac.as_bytes())
        .await
        .unwrap()
}

fn token(secret: &str, id: &str, permissions: &[&str]) -> String {
    vynkor::auth::jwt::mint_device_token(
        secret.as_bytes(),
        id,
        permissions.iter().map(|p| p.to_string()).collect(),
        vec![],
        3600,
        "vynkor",
    )
    .unwrap()
}

/// `VYN_TEST_PLUGINS`: a directory with `automations/` and `database/` as the store lays
/// them out, `plugin.json` beside the program
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the real plugins: VYN_TEST_PLUGINS=<dir>"]
async fn an_allowed_event_fires_the_rule() {
    let plugins = std::env::var("VYN_TEST_PLUGINS").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (d, key) = (dir.path(), secret());
    std::fs::create_dir(d.join("plugins.d")).unwrap();
    let drop_in = |id: &str, binary: &Path, env: &str| {
        let text = format!("id: {id}\nbinary: {}\n{env}", binary.display());
        std::fs::write(d.join(format!("plugins.d/{id}.yaml")), text).unwrap();
    };
    let real = |id: &str| Path::new(&plugins).join(id).join(id);
    drop_in("automations", &real("automations"), "");
    let store = d.join("db");
    std::fs::create_dir(&store).unwrap();
    let env = format!("env:\n- DATABASE_PLUGIN_DATA_DIR={}\n", store.display());
    drop_in("database", &real("database"), &env);
    // the fake ones are known to the kernel by their manifests only
    for (id, permissions, actions) in [
        (
            "notify",
            vec![NOTIFY, NETWORK],
            json!([{"name": "notify_send", "description": "x", "risk": "low", "permission": NOTIFY},
                {"name": "web_get", "description": "x", "risk": "low", "permission": NETWORK}]),
        ),
        ("presence", vec!["PERMISSION_EVENT_PUBLISH"], json!([])),
    ] {
        let home = d.join(id);
        std::fs::create_dir(&home).unwrap();
        let binary = home.join(id);
        std::fs::write(&binary, "#!/bin/sh\nexec sleep 3600\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            home.join("plugin.json"),
            json!({"plugin_id": id, "version": "0.1.0", "permissions": permissions,
                "kernel_compatibility_range": {"min": "0.1.0", "max": "*"},
                "binary": id, "events": [], "files": [id, "plugin.json"], "actions": actions})
            .to_string(),
        )
        .unwrap();
        drop_in(id, &binary, "");
    }
    let main = d.join("config.yaml");
    let at = d.display();
    std::fs::write(
        &main,
        format!(
            "port: {}\ntls: false\njwt_secret: \"{key}\"\npid_file: {at}/vyn.pid\n\
             socket_path: {at}/vyn.sock\ndata_dir: {at}/data\n",
            free_port()
        ),
    )
    .unwrap();

    let cfg = config::load(&main).unwrap();
    let kernel = KernelHandle::start(&cfg).await.unwrap();
    let setup = Setup::new(&cfg).with_plugins_reload(kernel.reload.clone());
    let sock = kernel.socket_path.clone();
    let notes = Notes::default();
    let hits = notes.0.clone();
    let c = client(&sock, &key, "notify").await;
    let t = token(&key, "notify", &[NOTIFY, NETWORK]);
    tokio::spawn(async move { notes.clone().serve(c, &t).await });
    let mut presence = client(&sock, &key, "presence").await;
    presence
        .register_with_token(
            "presence",
            PluginManifest {
                permissions: vec!["PERMISSION_EVENT_PUBLISH".into()],
                ..Default::default()
            },
            &token(&key, "presence", &["PERMISSION_EVENT_PUBLISH"]),
        )
        .await
        .unwrap();
    let link = AgentLink::spawn(
        sock,
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        kernel.status.clone(),
    );
    let rule = json!({"name": "home", "trigger": {"event_type": EVENT},
        "action": {"target_action": "notify_send", "params_json": {"title": "Somebody is home"}}});
    let mut made = Err(String::new());
    for _ in 0..50 {
        made = link.call_action("rule_set", rule.clone()).await;
        if made.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let made: serde_json::Value = serde_json::from_slice(&made.unwrap()).unwrap();
    assert!(made["warning"].is_string(), "{made}");

    for _ in 0..3 {
        presence.publish_event("arrived", b"{}", 0).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0, "nobody allowed it yet");

    let p = json!({ "event_type": EVENT }).to_string();
    handle(&setup, "agent", EVENT_ALLOW, p.as_bytes()).unwrap();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        presence.publish_event("arrived", b"{}", 0).await.unwrap();
        if hits.load(Ordering::SeqCst) > 0 {
            break;
        }
    }
    let why = link
        .call_action("rule_history", json!({"id": made["id"]}))
        .await
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    assert!(hits.load(Ordering::SeqCst) > 0, "{why:?}");

    // the same on the page of the settings
    let page = |req: Request| {
        let (link, setup) = (&link, &setup);
        async move { automations::handle(link, Some(setup), &req).await.unwrap() }
    };
    let id = made["id"].as_str().unwrap().to_string();
    let seen = page(Request::AutomationHistory { id: id.clone() }).await;
    assert_eq!(seen["rules"][0]["heard"], true, "{seen}");
    assert_eq!(seen["history"]["id"], made["id"], "{seen}");
    assert_eq!(
        seen["history"]["fires"][0]["outcome"], "dispatched",
        "{seen}"
    );
    let left = json!({"trigger": {"event_type": "plugin.presence.left"},
        "action": {"target_action": "notify_send", "params_json": {"title": "Bye"}}});
    link.call_action("rule_set", left).await.unwrap();
    let seen = page(Request::AutomationsGet).await;
    assert_eq!(seen["rules"][0]["heard"], false, "{seen}");
    let event = "plugin.presence.left".to_string();
    let seen = page(Request::AutomationEventAllow { event }).await;
    assert_eq!(seen["rules"][0]["heard"], true, "{seen}");
    // the plugin is back by now, or comes back in a moment
    let mut off = Err(String::new());
    for _ in 0..40 {
        let req = Request::AutomationEnable {
            id: id.clone(),
            enabled: false,
        };
        off = automations::handle(&link, Some(&setup), &req).await;
        if off.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert_eq!(off.unwrap()["rules"][1]["enabled"], false);
    let seen = page(Request::AutomationRemove { id }).await;
    assert_eq!(seen["total"], 1, "{seen}");

    // a rule that goes to the internet: silent until the yes to it, and after it is taken back
    let web = json!({"trigger": {"event_type": EVENT},
        "action": {"target_action": "web_get", "params_json": {"url": "http://a"}}});
    let made = link.call_action("rule_set", web).await.unwrap();
    let made: serde_json::Value = serde_json::from_slice(&made).unwrap();
    assert!(made["needs_approval"].is_string(), "{made}");
    let id = made["id"].as_str().unwrap().to_string();
    let mut fires = async |want: bool, why: &str| {
        let before = hits.load(Ordering::SeqCst);
        for _ in 0..if want { 40 } else { 6 } {
            presence.publish_event("arrived", b"{}", 0).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            if hits.load(Ordering::SeqCst) > before {
                break;
            }
        }
        assert_eq!(hits.load(Ordering::SeqCst) > before, want, "{why}");
    };
    fires(false, "nobody said yes").await;
    let seen = page(Request::AutomationsGet).await;
    let rule = &seen["rules"][0];
    assert_eq!(rule["needs"], json!([NETWORK]), "{seen}");
    assert_eq!(
        (&rule["approved"], &rule["approvable"]),
        (&json!(false), &json!(true))
    );
    let key = rule["approval_key"].as_str().unwrap().to_string();
    let other = Request::AutomationApprove {
        id: id.clone(),
        key: "0123".into(),
    };
    assert!(automations::handle(&link, Some(&setup), &other)
        .await
        .is_err());
    let yes = Request::AutomationApprove {
        id: id.clone(),
        key,
    };
    let seen = page(yes).await;
    assert_eq!(seen["rules"][0]["approved"], true, "{seen}");
    fires(true, "the rule was allowed").await;
    page(Request::AutomationDisapprove { id }).await;
    fires(false, "the yes was taken back").await;
    kernel.stop().await.unwrap();
}
