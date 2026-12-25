//! shared integration-test fixtures: temp kernel configs and a fake `agent`.
#![allow(dead_code)] // each test binary uses a different subset

use std::net::TcpListener;
use std::path::Path;

use app_core::config::{AppRole, DesktopConfig, LoadedConfig};
use vynkor::utils::config::{BridgeConfig, Config, PluginDef};
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::{Plugin, VynkorClient, VynkorError};

/// An ephemeral port no other test in this binary was given. The listener is
/// dropped before the kernel binds, so two parallel tests could otherwise get
/// the same port and one kernel fail with "gateway port … unavailable".
pub fn free_port() -> u16 {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static GIVEN: OnceLock<Mutex<HashSet<u16>>> = OnceLock::new();
    let given = GIVEN.get_or_init(Default::default);
    loop {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        if given.lock().unwrap().insert(port) {
            return port;
        }
    }
}

/// 32 random bytes as hex; never a real `~/.config/vyn` secret
pub fn secret() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    (0..4)
        .map(|_| {
            let mut h = RandomState::new().build_hasher();
            h.write_u8(0);
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// a secured, plaintext-gateway kernel confined to `dir`
pub fn kernel(dir: &Path, secret: &str) -> Config {
    Config {
        port: free_port(),
        tls: false,
        allow_no_auth: false,
        jwt_secret: Some(secret.to_string()),
        pid_file: dir.join("vyn.pid"),
        socket_path: dir.join("vyn.sock").display().to_string(),
        data_dir: dir.join("data"),
        plugins: vec![],
        ..Default::default()
    }
}

/// client kernel bridged to `host_url`; a client needs one real mirrored plugin
pub fn client_kernel(
    dir: &Path,
    secret: &str,
    host_url: String,
    bridge_auth: Option<(String, String)>,
) -> Config {
    let (token, host_secret) = bridge_auth.unzip();
    Config {
        device_id: Some("laptop".into()),
        plugins: vec![PluginDef {
            id: "stub".into(),
            binary: "/bin/sleep".into(),
            args: vec!["3600".into()],
            ..Default::default()
        }],
        bridge: Some(BridgeConfig {
            host_url,
            token,
            secret: host_secret,
            mirror: vec!["stub".into()],
            ..Default::default()
        }),
        ..kernel(dir, secret)
    }
}

pub fn loaded(kernel: Config, role: AppRole) -> LoadedConfig {
    LoadedConfig {
        path: "/nonexistent/config.yaml".into(),
        kernel,
        desktop: DesktopConfig {
            role,
            ..Default::default()
        },
        local: None,
        local_error: None,
        main_exists: true,
    }
}

pub fn token(secret: &str, id: &str) -> String {
    vynkor::auth::jwt::mint_device_token(
        secret.as_bytes(),
        id,
        vec![
            "PERMISSION_IPC_SEND".into(),
            "PERMISSION_EVENT_PUBLISH".into(),
        ],
        vec![],
        3600,
        "vynkor",
    )
    .unwrap()
}

/// stands in for the agent plugin: goal_start answers "ok", except the goal
/// "confirm", which halts on `launcher.launch_app`; goal_resume finishes it.
/// Records every request's params; goal_start replies carry `session_id`
/// "S1" unless `session_reply` says otherwise.
#[derive(Clone)]
pub struct FakeAgent {
    pub calls: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    /// Some(v): `session_id: v` in the goal_start reply (v may be null); None: field absent
    pub session_reply: std::sync::Arc<std::sync::Mutex<Option<serde_json::Value>>>,
    /// milliseconds every goal_start takes
    pub delay_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Default for FakeAgent {
    fn default() -> Self {
        FakeAgent {
            calls: Default::default(),
            session_reply: std::sync::Arc::new(std::sync::Mutex::new(Some(serde_json::json!(
                "S1"
            )))),
            delay_ms: Default::default(),
        }
    }
}

impl FakeAgent {
    /// params of every goal_start received so far
    pub fn starts(&self) -> Vec<serde_json::Value> {
        self.calls.lock().unwrap().clone()
    }
}

impl Plugin for FakeAgent {
    fn id(&self) -> &str {
        "agent"
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: vec!["goal_start".into(), "goal_resume".into(), "goal_get".into()],
            permissions: vec!["PERMISSION_IPC_SEND".into()],
            ..Default::default()
        }
    }
    async fn on_message(&mut self, e: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(req)) = e.payload else {
            return Ok(None);
        };
        let params: serde_json::Value =
            serde_json::from_slice(&req.params_json).unwrap_or_default();
        if req.action == "goal_start" {
            self.calls.lock().unwrap().push(params.clone());
        }
        let session = self.session_reply.lock().unwrap().clone();
        let delay = self.delay_ms.load(std::sync::atomic::Ordering::SeqCst);
        if req.action == "goal_start" && delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        if req.action == "goal_start" && params["goal"] == "boom" {
            return Ok(Some(Envelope {
                payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                    action_id: req.action_id,
                    status: ActionStatus::ActionError as i32,
                    data_json: Vec::new(),
                    error: "agent exploded".into(),
                })),
                ..Default::default()
            }));
        }
        let data = match (req.action.as_str(), params["goal"].as_str()) {
            ("goal_start", Some("confirm")) => serde_json::json!({
                "id": "g2", "status": "needs_confirmation", "pending_tool": "launcher.launch_app"
            }),
            // deletes three tasks, each with its own question
            ("goal_start", Some("clean")) => deletes(1),
            ("goal_get", _) => serde_json::json!({"found": true, "goal": {"id": "g3", "steps": [
                {"n": 1, "kind": "halt_confirm",
                 "detail": {"tool": "task_delete", "params": {"id": "1"}}}]}}),
            ("goal_resume", _) if params["id"] == "g3" && params["approve"] == true => {
                match params["approval_step"].as_u64() {
                    Some(n) if n < 3 => deletes(n + 1),
                    _ => serde_json::json!({
                        "id": "g3", "status": "completed", "final_answer": "all gone"}),
                }
            }
            ("goal_start", _) => {
                let mut v =
                    serde_json::json!({"id": "g1", "status": "completed", "final_answer": "ok"});
                if let Some(sid) = session {
                    v["session_id"] = sid;
                }
                v
            }
            ("goal_resume", _) if params["approve"] == true => serde_json::json!({
                "id": params["id"], "status": "completed", "final_answer": "launched"
            }),
            _ => serde_json::json!({"id": params["id"], "status": "declined"}),
        };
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

fn deletes(step: u64) -> serde_json::Value {
    serde_json::json!({"id": "g3", "status": "needs_confirmation",
        "pending_tool": "task_delete", "approval_step": step})
}

/// run the fake agent on a secured kernel until the kernel goes away
pub async fn serve_agent(socket_path: &str, secret: &str) -> Result<(), VynkorError> {
    serve_fake_agent(socket_path, secret, FakeAgent::default()).await
}

pub async fn serve_fake_agent(
    socket_path: &str,
    secret: &str,
    mut fake: FakeAgent,
) -> Result<(), VynkorError> {
    let mac = vynkor::auth::plugin_key::plugin_mac_secret(secret.as_bytes(), "agent");
    let client = VynkorClient::connect_with_secret(socket_path, mac.as_bytes()).await?;
    fake.serve(client, &token(secret, "agent")).await
}

/// stands in for the `secrets` plugin: one vault, counts secret_get calls
#[derive(Clone, Default)]
pub struct FakeSecrets {
    pub vault: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    pub gets: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Plugin for FakeSecrets {
    fn id(&self) -> &str {
        "secrets"
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: vec!["secret_get".into(), "secret_set".into()],
            permissions: vec!["PERMISSION_IPC_SEND".into()],
            ..Default::default()
        }
    }
    async fn on_message(&mut self, e: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(req)) = e.payload else {
            return Ok(None);
        };
        let p: serde_json::Value = serde_json::from_slice(&req.params_json).unwrap_or_default();
        let name = p["name"].as_str().unwrap_or_default().to_string();
        let mut vault = self.vault.lock().unwrap();
        let data = match req.action.as_str() {
            "secret_set" => {
                vault.insert(name, p["value"].as_str().unwrap_or_default().into());
                serde_json::json!({"stored": true})
            }
            _ => {
                self.gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                match vault.get(&name) {
                    Some(v) => serde_json::json!({"found": true, "value": v}),
                    None => serde_json::json!({"found": false}),
                }
            }
        };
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

/// run `fake` as the secrets plugin on a secured kernel
pub async fn serve_secrets(
    socket_path: &str,
    secret: &str,
    mut fake: FakeSecrets,
) -> Result<(), VynkorError> {
    let mac = vynkor::auth::plugin_key::plugin_mac_secret(secret.as_bytes(), "secrets");
    let client = VynkorClient::connect_with_secret(socket_path, mac.as_bytes()).await?;
    fake.serve(client, &token(secret, "secrets")).await
}

/// in-memory state of the fake `chats` plugin
#[derive(Default)]
pub struct ChatsState {
    pub rev: i64,
    /// (rev, change) in rev order; `change` has the `chat_sync` element shape
    pub log: Vec<(i64, serde_json::Value)>,
    /// fail the Nth (1-based) chat_sync call counted from now; 0 = never
    pub fail_on_call: usize,
    pub sync_calls: usize,
    /// every chat_sync fails
    pub fail_all: bool,
    /// chat_search answers with an error
    pub search_error: bool,
    /// a host that fell behind `since_rev` answers a lower rev without `reset`
    pub omit_reset: bool,
    pub since_seen: Vec<i64>,
    /// every non-sync request: (action, params)
    pub calls: Vec<(String, serde_json::Value)>,
    /// `review_pending` in every chat_sync reply
    pub review_pending: bool,
    /// what `chat_review_get` answers (`None` = `{"review": null}`)
    pub review: Option<serde_json::Value>,
    /// the host `chats` is too old for the review actions
    pub review_missing: bool,
    /// `chat_review_get` calls seen
    pub review_gets: usize,
}

impl ChatsState {
    fn push(&mut self, mut change: serde_json::Value) {
        self.rev += 1;
        change["rev"] = self.rev.into();
        self.log.push((self.rev, change));
    }
    pub fn add_session(&mut self, id: &str) {
        self.push(serde_json::json!({"op":"session","session":{
            "id": id, "kind":"voice","source":"voice","title": format!("title {id}"),
            "started_at": 1000, "last_at": 1000, "turns": 0}}));
    }
    pub fn add_turn(&mut self, session: &str, id: &str, seq: i64) {
        self.push(serde_json::json!({"op":"turn","turn":{
            "id": id, "session_id": session, "seq": seq, "at": 1000 + seq,
            "user_text": format!("q {id}"), "answer_text": format!("a {id}"), "status":"ok"}}));
    }
    pub fn push_raw_turn(&mut self, session: &str, id: &str, seq: i64, q: &str, a: &str) {
        self.push(serde_json::json!({"op":"turn","turn":{
            "id": id, "session_id": session, "seq": seq, "at": 1000 + seq,
            "user_text": q, "answer_text": a, "status":"ok"}}));
    }
    /// a session change that carries a tier (the host drops the turns of `summary` ones)
    pub fn add_tiered_session(&mut self, id: &str, tier: &str, turns: i64) {
        self.push(serde_json::json!({"op":"session","session":{
            "id": id, "kind":"voice","source":"voice","title": format!("title {id}"),
            "summary": "short summary", "tier": tier,
            "started_at": 1000, "last_at": 1000, "turns": turns}}));
    }
    pub fn delete_session(&mut self, id: &str) {
        self.push(serde_json::json!({"op":"delete","id": id}));
    }
}

/// stands in for the `chats` plugin: only `chat_sync`
#[derive(Clone, Default)]
pub struct FakeChats {
    pub state: std::sync::Arc<std::sync::Mutex<ChatsState>>,
}

impl Plugin for FakeChats {
    fn id(&self) -> &str {
        "chats"
    }
    fn manifest(&self) -> PluginManifest {
        PluginManifest {
            actions: [
                "chat_sync",
                "chat_sessions_list",
                "chat_session_read",
                "chat_search",
                "chat_delete",
                "chat_review_get",
                "chat_review_apply",
            ]
            .map(String::from)
            .to_vec(),
            permissions: vec!["PERMISSION_IPC_SEND".into()],
            ..Default::default()
        }
    }
    async fn on_message(&mut self, e: Envelope) -> Result<Option<Envelope>, VynkorError> {
        let Some(envelope::Payload::ActionRequest(req)) = e.payload else {
            return Ok(None);
        };
        let p: serde_json::Value = serde_json::from_slice(&req.params_json).unwrap_or_default();
        let since = p["since_rev"].as_i64().unwrap_or(0);
        let limit = p["limit"].as_u64().unwrap_or(500) as usize;
        let mut st = self.state.lock().unwrap();
        if req.action != "chat_sync" {
            st.calls.push((req.action.clone(), p.clone()));
            if req.action.starts_with("chat_review_") {
                if req.action == "chat_review_get" {
                    st.review_gets += 1;
                }
                if st.review_missing {
                    return Ok(Some(Envelope {
                        payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                            action_id: req.action_id,
                            status: ActionStatus::ActionError as i32,
                            data_json: Vec::new(),
                            error: format!("action not found: {}", req.action),
                        })),
                        ..Default::default()
                    }));
                }
            }
            if req.action == "chat_search" && st.search_error {
                return Ok(Some(Envelope {
                    payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                        action_id: req.action_id,
                        status: ActionStatus::ActionError as i32,
                        data_json: Vec::new(),
                        error: "invalid params: bad query".into(),
                    })),
                    ..Default::default()
                }));
            }
            let data = match req.action.as_str() {
                "chat_sessions_list" => serde_json::json!({"sessions": [{
                    "id": "s1", "kind": "voice", "title": "Weather", "last_at": 1_700_000_000,
                    "started_at": 1_700_000_000, "turns": 2}], "next_before": "1700000000:s1"}),
                "chat_session_read" => serde_json::json!({"session": {"id": "s1"}, "turns": []}),
                "chat_review_get" => serde_json::json!({"review": st.review.clone()}),
                "chat_review_apply" => {
                    serde_json::json!({"deleted": 2, "compressed": 1, "skipped": 0, "rev": st.rev})
                }
                "chat_search" => serde_json::json!({"hits": [{
                    "session_id": "s1", "at": 1_700_000_000, "snippet": "host hit", "score": 1}]}),
                _ => {
                    let id = p["id"].as_str().unwrap_or_default().to_string();
                    let known = st
                        .log
                        .iter()
                        .any(|(_, c)| c["session"]["id"] == id.as_str());
                    if known {
                        st.delete_session(&id);
                    }
                    serde_json::json!({"rev": st.rev, "deleted": known})
                }
            };
            return Ok(Some(Envelope {
                payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                    action_id: req.action_id,
                    status: ActionStatus::ActionOk as i32,
                    data_json: data.to_string().into_bytes(),
                    error: String::new(),
                })),
                ..Default::default()
            }));
        }
        st.sync_calls += 1;
        st.since_seen.push(since);
        let (status, data, error) = if st.fail_all
            || (st.fail_on_call != 0 && st.sync_calls == st.fail_on_call)
        {
            (
                ActionStatus::ActionError,
                serde_json::json!({}),
                "boom".to_string(),
            )
        } else if since > st.rev {
            (
                ActionStatus::ActionOk,
                serde_json::json!({"changes": [], "rev": st.rev, "more": false, "reset": !st.omit_reset,
                                   "review_pending": st.review_pending}),
                String::new(),
            )
        } else {
            let rest: Vec<_> = st.log.iter().filter(|(r, _)| *r > since).collect();
            let page: Vec<_> = rest.iter().take(limit).collect();
            let more = rest.len() > page.len();
            let rev = page.last().map(|(r, _)| *r).unwrap_or(st.rev);
            let changes: Vec<_> = page.iter().map(|(_, c)| c.clone()).collect();
            (
                ActionStatus::ActionOk,
                serde_json::json!({"changes": changes, "rev": rev, "more": more,
                                   "reset": false, "review_pending": st.review_pending}),
                String::new(),
            )
        };
        Ok(Some(Envelope {
            payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                action_id: req.action_id,
                status: status as i32,
                data_json: data.to_string().into_bytes(),
                error,
            })),
            ..Default::default()
        }))
    }
}

pub async fn serve_chats(
    socket_path: &str,
    secret: &str,
    mut fake: FakeChats,
) -> Result<(), VynkorError> {
    let mac = vynkor::auth::plugin_key::plugin_mac_secret(secret.as_bytes(), "chats");
    let client = VynkorClient::connect_with_secret(socket_path, mac.as_bytes()).await?;
    fake.serve(client, &token(secret, "chats")).await
}

/// an agent that only answers a hung `goal_start` once `goal_cancel` names its
/// `cancel_key`, the way the real agent does. Raw loop: one reader that can
/// send two replies for one request.
pub async fn serve_cancellable_agent(socket_path: &str, secret: &str) -> Result<(), VynkorError> {
    let mac = vynkor::auth::plugin_key::plugin_mac_secret(secret.as_bytes(), "agent");
    let mut client = VynkorClient::connect_with_secret(socket_path, mac.as_bytes()).await?;
    let manifest = PluginManifest {
        actions: vec!["goal_start".into(), "goal_cancel".into()],
        permissions: vec!["PERMISSION_IPC_SEND".into()],
        ..Default::default()
    };
    client
        .register_full("agent", "1.0.0", manifest, &token(secret, "agent"))
        .await?;
    let reply = |action_id: String, data: serde_json::Value| Envelope {
        payload: Some(envelope::Payload::ActionResponse(ActionResponse {
            action_id,
            status: ActionStatus::ActionOk as i32,
            data_json: data.to_string().into_bytes(),
            error: String::new(),
        })),
        ..Default::default()
    };
    // cancel_key -> action id of the goal_start waiting on it
    let mut hung: std::collections::HashMap<String, String> = Default::default();
    loop {
        let env = client.recv().await?;
        let Some(envelope::Payload::ActionRequest(req)) = env.payload else {
            continue;
        };
        let p: serde_json::Value = serde_json::from_slice(&req.params_json).unwrap_or_default();
        let key = p["cancel_key"].as_str().unwrap_or_default().to_string();
        match req.action.as_str() {
            "goal_start" => {
                hung.insert(key, req.action_id);
            }
            "goal_cancel" => {
                let found = hung.remove(&key);
                if let Some(start_id) = &found {
                    let r = reply(
                        start_id.clone(),
                        serde_json::json!({"id": "g9", "status": "cancelled"}),
                    );
                    client.send("kernel", r).await?;
                }
                let r = reply(
                    req.action_id,
                    serde_json::json!({"cancelled": found.is_some(), "ids": []}),
                );
                client.send("kernel", r).await?;
            }
            _ => {}
        }
    }
}
