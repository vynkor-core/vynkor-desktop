//! the `desktop` plugin connection to the embedded kernel. One task owns the
//! SDK client and is its only reader; calls are multiplexed by action id, so
//! a cancel can overtake a running turn. `AgentLink` is a cheap
//! channel-fronted handle to it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{info, warn};
use vynkor::bridge::BridgeStatus;
use vynkor::utils::config::Config;
use vynkor_sdk::proto::{
    envelope, ActionRequest, ActionResponse, ActionStatus, AudioCodec, AudioStreamChunk, Envelope,
    Ping, PluginManifest, Pong,
};
use vynkor_sdk::{VynkorClient, VynkorError};

pub const PLUGIN_ID: &str = "desktop";

/// secrets: the voice API keys live in the `secrets` plugin, read as `desktop`.
/// network: for the widgets' weather; which widget may use it is checked in `block_poll`
const PERMISSIONS: [&str; 5] = [
    "PERMISSION_AUDIO_STREAM",
    "PERMISSION_IPC_SEND",
    "PERMISSION_EVENT_PUBLISH",
    "PERMISSION_SECRETS",
    "PERMISSION_NETWORK",
];
/// where the microphone goes while a name is awaited
const EARS: &str = "speech";
const NAME_HEARD: &str = "plugin.speech.stt_name_heard";
/// no conversation has this id
const NEW_SESSION: &str = "new";
const CALL_TIMEOUT_MS: u32 = 120_000;
const TOKEN_TTL_SECS: u64 = 86_400;
const PING_EVERY: Duration = Duration::from_secs(5);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum TurnOutcome {
    Answer { goal_id: String, text: String },
    NeedsConfirmation { goal_id: String, tool: String },
    Declined { goal_id: String },
    Cancelled { goal_id: String },
    Failed { message: String },
}

/// credentials for a secured kernel. No Debug: it holds the master secret.
#[derive(Clone)]
pub struct LinkAuth {
    secret: String,
    audience: String,
}

impl LinkAuth {
    /// None when the kernel runs without auth (`allow_no_auth`, no `jwt_secret`).
    pub fn from_kernel(cfg: &Config) -> Option<LinkAuth> {
        let secret = cfg.jwt_secret.clone()?;
        let audience = cfg
            .jwt_audience
            .clone()
            .unwrap_or_else(|| "vynkor".to_string());
        Some(LinkAuth { secret, audience })
    }
}

/// who typed or spoke the turn; the agent files it under `source`. Both belong
/// to the same `voice` conversation of this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSource {
    Voice,
    Ctl,
}

impl TurnSource {
    fn label(self) -> &'static str {
        match self {
            TurnSource::Voice => "voice",
            TurnSource::Ctl => "ctl",
        }
    }
}

struct Call {
    action: String,
    params: Vec<u8>,
    reply: oneshot::Sender<Result<ActionResponse, String>>,
}

/// the `speech` plugin heard one of the names it was given
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct NameHeard {
    pub stream_id: u32,
    pub name: String,
    /// how much sound of the stream it had searched by then
    pub at_ms: u64,
    /// where in it the name ended; plugins before 0.2.9 do not say
    #[serde(default)]
    pub end_ms: Option<u64>,
}

/// a piece of the microphone for the `speech` plugin
struct Sound {
    stream_id: u32,
    pcm: Vec<u8>,
}

/// what passes through the link besides calls
struct Side {
    sound: mpsc::Receiver<Sound>,
    names: tokio::sync::broadcast::Sender<NameHeard>,
    learned: tokio::sync::broadcast::Sender<Vec<String>>,
}

/// the agent picked up facts from a conversation
const REMEMBERED: &str = "plugin.agent.remembered";

#[derive(Clone)]
pub struct AgentLink {
    tx: mpsc::Sender<Call>,
    sound: mpsc::Sender<Sound>,
    names: tokio::sync::broadcast::Sender<NameHeard>,
    learned: tokio::sync::broadcast::Sender<Vec<String>>,
    connected: Arc<AtomicBool>,
    status: watch::Receiver<BridgeStatus>,
    /// chats session of each assistant's conversation, from its last goal_start reply
    sessions: Arc<Mutex<HashMap<String, String>>>,
    /// one turn at a time, so two concurrent turns cannot open two sessions
    turn_gate: Arc<tokio::sync::Mutex<()>>,
    /// runs after every finished turn (the history sync wants to know)
    turn_hook: Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>,
    /// `cancel_key` of the chat turn in flight, for `cancel_chat`
    chat_key: Arc<Mutex<Option<String>>>,
    /// answers the actions the `desktop` plugin declares (`look_*`)
    provider: Arc<OnceLock<ActionHandler>>,
    /// actions the person allowed for good: their question is answered here
    always: crate::access::Always,
    /// `(goal, tool)` the person said yes to until that goal is over
    whole: Arc<Mutex<Vec<(String, String)>>>,
}

/// goals are short: older ones are over
const WHOLE_MAX: usize = 16;
/// the number of steps a goal may take, so its questions end before this
const SETTLE_MAX: usize = 64;

/// the goal in an approval reference `<goal>#<step>`
fn goal_of(reference: &str) -> &str {
    reference.split('#').next().unwrap_or_default()
}

/// runs one action another plugin asked the desktop for, `(caller, action, params)`: the
/// reply's `data_json` or an error. The kernel names the caller, no plugin can lie about it
pub type ActionHandler = Box<dyn Fn(&str, &str, &[u8]) -> Result<Vec<u8>, String> + Send + Sync>;

/// a fresh `cancel_key` per chat turn: unique within this process and across restarts
fn next_cancel_key() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("app-{}-{t}-{n}", std::process::id())
}

impl AgentLink {
    pub fn spawn(
        socket_path: String,
        auth: Option<LinkAuth>,
        status: watch::Receiver<BridgeStatus>,
    ) -> AgentLink {
        let (tx, rx) = mpsc::channel(16);
        let connected = Arc::new(AtomicBool::new(false));
        let provider: Arc<OnceLock<ActionHandler>> = Arc::default();
        let (sound, sound_rx) = mpsc::channel(64);
        let names = tokio::sync::broadcast::channel(8).0;
        let learned = tokio::sync::broadcast::channel(8).0;
        tokio::spawn(link_task(
            socket_path,
            auth,
            rx,
            connected.clone(),
            provider.clone(),
            Side {
                sound: sound_rx,
                names: names.clone(),
                learned: learned.clone(),
            },
        ));
        AgentLink {
            tx,
            sound,
            names,
            learned,
            connected,
            status,
            sessions: Arc::default(),
            turn_gate: Arc::default(),
            turn_hook: Arc::default(),
            chat_key: Arc::default(),
            provider,
            always: Default::default(),
            whole: Default::default(),
        }
    }

    /// yes to every further `tool` of the goal in `reference`, until it is over
    pub fn allow_whole(&self, reference: &str, tool: &str) {
        let mut all = self.whole.lock().unwrap_or_else(|e| e.into_inner());
        if all.len() >= WHOLE_MAX {
            all.remove(0);
        }
        all.push((goal_of(reference).to_string(), tool.to_string()));
    }

    fn is_whole(&self, reference: &str, tool: &str) -> bool {
        self.whole
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(g, t)| g == goal_of(reference) && t == tool)
    }

    pub fn always(&self) -> crate::access::Always {
        self.always.clone()
    }

    fn is_always(&self, tool: &str) -> bool {
        self.always
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(tool)
    }

    /// says yes to what the person allowed for good or for this goal, as many times as
    /// the goal asks
    async fn settle(&self, mut out: TurnOutcome) -> TurnOutcome {
        for _ in 0..SETTLE_MAX {
            match &out {
                TurnOutcome::NeedsConfirmation { goal_id, tool }
                    if self.is_always(tool) || self.is_whole(goal_id, tool) =>
                {
                    info!(%tool, "allowed before, no question");
                    out = self.answer(goal_id, true).await;
                }
                _ => break,
            }
        }
        out
    }

    /// register what answers the declared actions; set once, later calls are ignored
    pub fn on_action(
        &self,
        handler: impl Fn(&str, &str, &[u8]) -> Result<Vec<u8>, String> + Send + Sync + 'static,
    ) {
        let _ = self.provider.set(Box::new(handler));
    }

    /// register what runs after each turn that got a reply; set once, later calls are ignored
    pub fn on_turn(&self, hook: impl Fn() + Send + Sync + 'static) {
        let _ = self.turn_hook.set(Box::new(hook));
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// the next turn starts a new chat session if `id` is a remembered one
    /// (the session was deleted)
    pub fn forget_session(&self, id: &str) {
        self.sessions().retain(|_, s| s != id);
    }

    /// the facts the agent picks up from now on
    pub fn learned(&self) -> tokio::sync::broadcast::Receiver<Vec<String>> {
        self.learned.subscribe()
    }

    /// up to date with the names heard from now on
    pub fn names_heard(&self) -> tokio::sync::broadcast::Receiver<NameHeard> {
        self.names.subscribe()
    }

    /// 16 kHz mono for a stream `stt_listen_start` opened; dropped when the link is busy
    /// (false), sound is of no use later
    pub fn send_sound(&self, stream_id: u32, samples: &[f32]) -> bool {
        let pcm = samples
            .iter()
            .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
            .collect();
        let sound = Sound { stream_id, pcm };
        self.sound.try_send(sound).is_ok()
    }

    /// a turn from the app is the user's own request: goal_start directly.
    pub async fn turn(&self, text: &str, source: TurnSource) -> TurnOutcome {
        self.turn_with(text, source, None).await
    }

    /// the same as one of the person's assistants, in its own conversation
    pub async fn turn_with(
        &self,
        text: &str,
        source: TurnSource,
        who: Option<&crate::assistants::Assistant>,
    ) -> TurnOutcome {
        if let Some(down) = self.host_down() {
            return down;
        }
        let _turn = self.turn_gate.lock().await;
        let mut params = serde_json::json!({
            "goal": text,
            "kind": "voice",
            "source": source.label(),
        });
        let slot = who.map(|a| a.id.clone()).unwrap_or_default();
        {
            let sessions = self.sessions();
            if let Some(id) = sessions.get(&slot) {
                params["session_id"] = id.clone().into();
            } else if who.is_some() || !sessions.is_empty() {
                // without an id the turn would go on with the latest spoken conversation,
                // which is another assistant's; an unknown one opens a new conversation
                params["session_id"] = NEW_SESSION.into();
            }
        }
        if let Some(a) = who {
            params["persona"] = serde_json::json!({"name": a.name, "character": a.character});
            if let Some(ai) = &a.ai {
                params["agent_id"] = ai.clone().into();
            }
        }
        match self.call_classified("goal_start", params).await {
            Ok(data) => {
                match session_of(&data) {
                    Some(id) => self.sessions().insert(slot, id),
                    None => self.sessions().remove(&slot),
                };
                if let Some(hook) = self.turn_hook.get() {
                    hook();
                }
                self.settle(outcome(&data)).await
            }
            Err(e) => {
                // the agent refused the turn (maybe it does not know the session
                // any more): start afresh next time. A transport failure says
                // nothing about the session.
                if let CallError::Remote(_) = e {
                    self.sessions().remove(&slot);
                }
                failed(e.message())
            }
        }
    }

    /// a turn is about to come: the agent opens its connection to the model.
    /// An older agent does not know the call, and that is fine.
    pub async fn prepare(&self, who: Option<&crate::assistants::Assistant>) {
        if self.host_down().is_some() {
            return;
        }
        let mut params = serde_json::json!({});
        if let Some(ai) = who.and_then(|a| a.ai.as_ref()) {
            params["agent_id"] = ai.clone().into();
        }
        if let Err(e) = self.call_classified("goal_prepare", params).await {
            tracing::debug!("the agent did not get ready ahead: {}", e.message());
        }
    }

    /// client role: the agent lives on the host, so a down bridge would only
    /// surface as a 120s timeout
    fn host_down(&self) -> Option<TurnOutcome> {
        let status = self.status.borrow().clone();
        if matches!(
            status,
            BridgeStatus::Connected { .. } | BridgeStatus::Disabled
        ) {
            return None;
        }
        Some(failed(format!("host not connected: {status:?}")))
    }

    /// a typed turn into the chat `session_id` (a new chat when `None`). Takes the same
    /// turn gate as `turn` but leaves the voice conversation's session alone. Returns the
    /// session the agent answered in.
    pub async fn chat_turn(
        &self,
        text: &str,
        session_id: Option<&str>,
    ) -> (TurnOutcome, Option<String>) {
        if let Some(down) = self.host_down() {
            return (down, None);
        }
        let _turn = self.turn_gate.lock().await;
        let key = next_cancel_key();
        let mut params = serde_json::json!({
            "goal": text,
            "kind": "chat",
            "source": "app",
            "cancel_key": key,
        });
        if let Some(id) = session_id {
            params["session_id"] = id.into();
        }
        *self.chat_key_slot() = Some(key);
        let result = self.call_classified("goal_start", params).await;
        *self.chat_key_slot() = None;
        match result {
            Ok(data) => {
                if let Some(hook) = self.turn_hook.get() {
                    hook();
                }
                (self.settle(outcome(&data)).await, session_of(&data))
            }
            Err(e) => (failed(e.message()), None),
        }
    }

    fn chat_key_slot(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.chat_key.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// stops the chat turn in flight; `false` when none is running (or the agent
    /// had nothing under its key). The pending `chat_turn` then returns `Cancelled`.
    pub async fn cancel_chat(&self) -> Result<bool, String> {
        let Some(key) = self.chat_key_slot().clone() else {
            return Ok(false);
        };
        let data = self
            .call("goal_cancel", serde_json::json!({ "cancel_key": key }))
            .await
            .map_err(|e| format!("goal_cancel: {e}"))?;
        let v: serde_json::Value = serde_json::from_slice(&data)
            .map_err(|e| format!("goal_cancel: unreadable response: {e}"))?;
        Ok(v["cancelled"].as_bool().unwrap_or(false))
    }

    pub async fn resume(&self, goal_id: &str, approve: bool) -> TurnOutcome {
        let out = self.answer(goal_id, approve).await;
        self.settle(out).await
    }

    async fn answer(&self, goal_id: &str, approve: bool) -> TurnOutcome {
        let (id, approval_step) = goal_id
            .rsplit_once('#')
            .and_then(|(id, step)| Some((id, step.parse::<u32>().ok()?)))
            .map_or((goal_id, None), |(id, step)| (id, Some(step)));
        self.goal(
            "goal_resume",
            serde_json::json!({ "id": id, "approve": approve, "approval_step": approval_step }),
        )
        .await
    }

    /// None: no secret by that name in the desktop's vault
    pub async fn secret_get(&self, name: &str) -> anyhow::Result<Option<String>> {
        let data = self
            .call("secret_get", serde_json::json!({ "name": name }))
            .await
            .map_err(|e| anyhow::anyhow!("secret_get {name}: {e}"))?;
        #[derive(Deserialize)]
        struct Found {
            found: bool,
            value: Option<String>,
        }
        let f: Found = serde_json::from_slice(&data)
            .map_err(|e| anyhow::anyhow!("secret_get {name}: unreadable response: {e}"))?;
        Ok(f.value.filter(|_| f.found))
    }

    pub async fn secret_set(&self, name: &str, value: &str) -> anyhow::Result<()> {
        self.call(
            "secret_set",
            serde_json::json!({ "name": name, "value": value }),
        )
        .await
        .map(drop)
        .map_err(|e| anyhow::anyhow!("secret_set {name}: {e}"))
    }

    /// a `chats` action on the host (through the bridge in the client role)
    pub async fn chats(
        &self,
        action: &'static str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, CallError> {
        let data = self.call_classified(action, params).await?;
        serde_json::from_slice(&data)
            .map_err(|e| CallError::Remote(format!("{action}: unreadable response: {e}")))
    }

    /// run any plugin action through the kernel: the answer's `data_json`, or the error
    pub async fn call_action(
        &self,
        action: &str,
        params: serde_json::Value,
    ) -> Result<Vec<u8>, String> {
        self.call(action, params).await
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    async fn goal(&self, action: &'static str, params: serde_json::Value) -> TurnOutcome {
        match self.call(action, params).await {
            Ok(data) => outcome(&data),
            Err(e) => failed(e),
        }
    }

    /// the response data of a successful action; Err: the kernel's or the
    /// plugin's error
    async fn call(&self, action: &str, params: serde_json::Value) -> Result<Vec<u8>, String> {
        self.call_classified(action, params)
            .await
            .map_err(CallError::into_message)
    }

    /// like `call`, telling a failed delivery from the plugin's own error
    async fn call_classified(
        &self,
        action: &str,
        params: serde_json::Value,
    ) -> Result<Vec<u8>, CallError> {
        let (reply, rx) = oneshot::channel();
        let call = Call {
            action: action.to_string(),
            params: params.to_string().into_bytes(),
            reply,
        };
        if self.tx.send(call).await.is_err() {
            return Err(CallError::Transport("kernel link stopped".into()));
        }
        let resp = rx
            .await
            .map_err(|_| CallError::Transport("kernel link dropped".into()))?
            .map_err(CallError::Transport)?;
        if resp.status != ActionStatus::ActionOk as i32 {
            return Err(CallError::Remote(resp.error));
        }
        Ok(resp.data_json)
    }
}

/// why a call to the kernel or a plugin failed
#[derive(Debug, Clone, PartialEq)]
pub enum CallError {
    /// the request or its answer did not make it
    Transport(String),
    /// the plugin or kernel answered with an error
    Remote(String),
}

impl CallError {
    fn message(&self) -> String {
        match self {
            CallError::Transport(m) | CallError::Remote(m) => m.clone(),
        }
    }
    fn into_message(self) -> String {
        self.message()
    }
    pub fn is_transport(&self) -> bool {
        matches!(self, CallError::Transport(_))
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl From<CallError> for String {
    fn from(e: CallError) -> String {
        e.into_message()
    }
}

fn failed(message: impl Into<String>) -> TurnOutcome {
    TurnOutcome::Failed {
        message: message.into(),
    }
}

async fn link_task(
    socket_path: String,
    auth: Option<LinkAuth>,
    mut rx: mpsc::Receiver<Call>,
    connected: Arc<AtomicBool>,
    provider: Arc<OnceLock<ActionHandler>>,
    mut side: Side,
) {
    let mut backoff = BACKOFF_MIN;
    loop {
        match connect(&socket_path, auth.as_ref()).await {
            Ok(mut client) => {
                info!(plugin = PLUGIN_ID, "kernel link up");
                connected.store(true, Ordering::SeqCst);
                backoff = BACKOFF_MIN;
                let dropped = serve(&mut client, &mut rx, &provider, &mut side).await;
                connected.store(false, Ordering::SeqCst);
                match dropped {
                    Some(e) => warn!(error = %e, "kernel link dropped"),
                    None => return, // every AgentLink handle is gone
                }
            }
            Err(e) => warn!(error = %e, retry_in = ?backoff, "kernel link connect failed"),
        }
        // calls made while down fail now instead of waiting out the backoff
        let wait = tokio::time::sleep(backoff);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                call = rx.recv() => match call {
                    Some(c) => {
                        let _ = c.reply.send(Err("kernel link not connected".into()));
                    }
                    None => return,
                },
            }
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

async fn connect(socket_path: &str, auth: Option<&LinkAuth>) -> anyhow::Result<VynkorClient> {
    let manifest = PluginManifest {
        permissions: PERMISSIONS.iter().map(|p| p.to_string()).collect(),
        actions: crate::look_actions::ACTIONS
            .iter()
            .chain(crate::block_actions::ACTIONS.iter())
            .chain(crate::settings_actions::ACTIONS.iter())
            .map(|a| a.to_string())
            .collect(),
        action_specs: crate::look_actions::specs()
            .into_iter()
            .chain(crate::block_actions::specs())
            .chain(crate::settings_actions::specs())
            .collect(),
        ipc_targets: vec![EARS.into()],
        ..Default::default()
    };
    let (mut client, token) = match auth {
        Some(a) => {
            // the MAC key the supervisor would hand a spawned `desktop` as
            // VYN_JWT_SECRET; the token is re-minted on every connect
            let mac = vynkor::auth::plugin_key::plugin_mac_secret(a.secret.as_bytes(), PLUGIN_ID);
            let token = vynkor::auth::jwt::mint_device_token(
                a.secret.as_bytes(),
                PLUGIN_ID,
                PERMISSIONS.iter().map(|p| p.to_string()).collect(),
                vec![EARS.into()],
                TOKEN_TTL_SECS,
                &a.audience,
            )
            .map_err(|e| anyhow::anyhow!("minting the desktop token: {e}"))?;
            let client = VynkorClient::connect_with_secret(socket_path, mac.as_bytes()).await?;
            (client, token)
        }
        None => (VynkorClient::connect(socket_path).await?, String::new()),
    };
    let ack = client
        .register_full(PLUGIN_ID, env!("CARGO_PKG_VERSION"), manifest, &token)
        .await?;
    if !ack.accepted {
        anyhow::bail!("kernel rejected the desktop plugin: {}", ack.reject_reason);
    }
    Ok(client)
}

/// serve calls until the connection drops (Some(reason)) or every handle is gone (None).
struct Pending {
    action: String,
    reply: oneshot::Sender<Result<ActionResponse, String>>,
    deadline: tokio::time::Instant,
}

/// answer a request routed to the desktop plugin
fn provide(provider: &OnceLock<ActionHandler>, req: &ActionRequest) -> ActionResponse {
    let outcome = match provider.get() {
        Some(h) => h(&req.caller_plugin_id, &req.action, &req.params_json),
        None => Err("the desktop app is still starting".into()),
    };
    info!(action = %req.action, caller = %req.caller_plugin_id, ok = outcome.is_ok(), "desktop action");
    match outcome {
        Ok(data_json) => ActionResponse {
            action_id: req.action_id.clone(),
            status: ActionStatus::ActionOk as i32,
            data_json,
            error: String::new(),
        },
        Err(error) => ActionResponse {
            action_id: req.action_id.clone(),
            status: ActionStatus::ActionError as i32,
            data_json: Vec::new(),
            error,
        },
    }
}

fn fail_all(pending: &mut HashMap<String, Pending>, why: &str) {
    for (_, p) in pending.drain() {
        let _ = p.reply.send(Err(why.into()));
    }
}

/// The single reader of the connection. Calls are multiplexed by action id,
/// so a long `goal_start` never blocks a `goal_cancel` sent behind it.
async fn serve(
    client: &mut VynkorClient,
    rx: &mut mpsc::Receiver<Call>,
    provider: &OnceLock<ActionHandler>,
    side: &mut Side,
) -> Option<String> {
    if let Err(e) = client
        .subscribe(vec![NAME_HEARD.into(), REMEMBERED.into()])
        .await
    {
        warn!(error = %e, "names will not be heard");
    }
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut sweep = tokio::time::interval(Duration::from_millis(250));
    let mut pending: HashMap<String, Pending> = HashMap::new();
    let mut seq: u64 = 0;
    loop {
        tokio::select! {
            call = rx.recv() => {
                let Some(call) = call else {
                    fail_all(&mut pending, "kernel link closed");
                    return None;
                };
                seq += 1;
                let action_id = format!("desk-{}-{seq}", std::process::id());
                let env = Envelope {
                    payload: Some(envelope::Payload::ActionRequest(ActionRequest {
                        action_id: action_id.clone(),
                        action: call.action.clone(),
                        params_json: call.params,
                        timeout_ms: CALL_TIMEOUT_MS,
                        streaming: false,
                        ..Default::default()
                    })),
                    ..Default::default()
                };
                match client.send("kernel", env).await {
                    Ok(()) => {
                        let deadline = tokio::time::Instant::now()
                            + Duration::from_millis(u64::from(CALL_TIMEOUT_MS));
                        pending.insert(action_id, Pending { action: call.action, reply: call.reply, deadline });
                    }
                    Err(e) if is_drop(&e) => {
                        let _ = call.reply.send(Err("kernel link dropped".into()));
                        fail_all(&mut pending, "kernel link dropped");
                        return Some(e.to_string());
                    }
                    Err(e) => {
                        let _ = call.reply.send(Err(e.to_string()));
                    }
                }
            }
            Some(s) = side.sound.recv() => {
                let chunk = AudioStreamChunk {
                    stream_id: s.stream_id,
                    codec: AudioCodec::PcmS16le as i32,
                    sample_rate: voice::pcm::STT_RATE,
                    channels: 1,
                    data: s.pcm,
                    ..Default::default()
                };
                if let Err(e) = client.send_audio_chunk(EARS, chunk).await {
                    if is_drop(&e) {
                        fail_all(&mut pending, "kernel link dropped");
                        return Some(e.to_string());
                    }
                }
            }
            env = client.recv() => {
                let env = match env {
                    Ok(env) => env,
                    Err(e) => {
                        fail_all(&mut pending, "kernel link dropped");
                        return Some(e.to_string());
                    }
                };
                match env.payload {
                    Some(envelope::Payload::ActionResponse(resp)) => {
                        if let Some(p) = pending.remove(&resp.action_id) {
                            let _ = p.reply.send(Ok(resp));
                        }
                    }
                    Some(envelope::Payload::ActionStreamAbort(abort)) => {
                        if let Some(p) = pending.remove(&abort.action_id) {
                            let _ = p.reply.send(Err(format!("stream aborted: {}", abort.reason)));
                        }
                    }
                    Some(envelope::Payload::Error(err)) => {
                        // not tied to an action id: blame the only call in flight
                        let msg = format!("kernel error: {} ({})", err.message, err.details);
                        if pending.len() == 1 {
                            fail_all(&mut pending, &msg);
                        } else {
                            warn!(error = %msg, in_flight = pending.len(), "kernel error frame");
                        }
                    }
                    Some(envelope::Payload::ActionRequest(req)) => {
                        let reply = Envelope {
                            payload: Some(envelope::Payload::ActionResponse(provide(provider, &req))),
                            ..Default::default()
                        };
                        if let Err(e) = client.send("kernel", reply).await {
                            if is_drop(&e) {
                                fail_all(&mut pending, "kernel link dropped");
                                return Some(e.to_string());
                            }
                        }
                    }
                    Some(envelope::Payload::Event(ev)) => {
                        if ev.event_type == REMEMBERED {
                            #[derive(Deserialize)]
                            struct Remembered {
                                facts: Vec<String>,
                            }
                            if let Ok(r) = serde_json::from_slice::<Remembered>(&ev.payload_json) {
                                let _ = side.learned.send(r.facts);
                            }
                        }
                        if ev.event_type == NAME_HEARD {
                            match serde_json::from_slice::<NameHeard>(&ev.payload_json) {
                                Ok(n) => {
                                    let _ = side.names.send(n);
                                }
                                Err(e) => warn!(error = %e, "unreadable name event"),
                            }
                        }
                        let _ = client.ack_event(&ev.event_id).await;
                    }
                    Some(envelope::Payload::Ping(p)) => {
                        let pong = Envelope {
                            payload: Some(envelope::Payload::Pong(Pong {
                                original_timestamp: p.timestamp,
                                server_timestamp: unix_millis(),
                            })),
                            ..Default::default()
                        };
                        let _ = client.send("kernel", pong).await;
                    }
                    _ => {} // pongs and unrelated traffic
                }
            }
            _ = ping.tick() => {
                // also notices a restarted kernel while idle (the send fails,
                // or the read side ends)
                let env = Envelope {
                    payload: Some(envelope::Payload::Ping(Ping { timestamp: unix_millis() })),
                    ..Default::default()
                };
                if let Err(e) = client.send("kernel", env).await {
                    if is_drop(&e) {
                        fail_all(&mut pending, "kernel link dropped");
                        return Some(e.to_string());
                    }
                }
            }
            _ = sweep.tick() => {
                let now = tokio::time::Instant::now();
                let expired: Vec<String> = pending
                    .iter()
                    .filter(|(_, p)| p.deadline <= now)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in expired {
                    if let Some(p) = pending.remove(&id) {
                        let _ = p.reply.send(Err(format!(
                            "{} got no answer in {}s",
                            p.action,
                            CALL_TIMEOUT_MS / 1000
                        )));
                    }
                }
            }
        }
    }
}

fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// transport or integrity failures end the connection; kernel errors
/// (unknown target, denied) and timeouts are per-call.
fn is_drop(e: &VynkorError) -> bool {
    match e {
        VynkorError::Timeout | VynkorError::PermissionDenied(_) => false,
        VynkorError::Internal(m) => m.contains("MAC"),
        _ => true,
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct GoalSummary {
    id: String,
    status: String,
    final_answer: String,
    pending_tool: String,
    error: String,
    session_id: Option<String>,
    #[serde(default)]
    approval_step: Option<u32>,
}

/// absent or null (old agent, chats down): the conversation is not tracked
fn session_of(data: &[u8]) -> Option<String> {
    serde_json::from_slice::<GoalSummary>(data)
        .ok()?
        .session_id
        .filter(|s| !s.is_empty())
}

fn outcome(data: &[u8]) -> TurnOutcome {
    let goal: GoalSummary = match serde_json::from_slice(data) {
        Ok(g) => g,
        Err(e) => return failed(format!("unreadable agent response: {e}")),
    };
    match goal.status.as_str() {
        "completed" => TurnOutcome::Answer {
            goal_id: goal.id,
            text: goal.final_answer,
        },
        "needs_confirmation" => TurnOutcome::NeedsConfirmation {
            goal_id: match goal.approval_step {
                Some(step) => format!("{}#{step}", goal.id),
                None => goal.id,
            },
            tool: goal.pending_tool,
        },
        "declined" => TurnOutcome::Declined { goal_id: goal.id },
        "cancelled" => TurnOutcome::Cancelled { goal_id: goal.id },
        _ if !goal.error.is_empty() => failed(goal.error),
        other => failed(format!("goal ended with status {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(action: &str) -> ActionRequest {
        ActionRequest {
            action_id: "a1".into(),
            action: action.into(),
            params_json: b"{}".to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn the_window_may_do_all_its_widgets_may_ask_for() {
        for action in blocks::SOURCES {
            if let Some(p) = blocks::access::source_permission(action) {
                assert!(PERMISSIONS.contains(&p), "{action} needs {p}");
            }
        }
    }

    #[test]
    fn provide_answers_with_the_handler_or_says_not_ready() {
        let p: OnceLock<ActionHandler> = OnceLock::new();
        let r = provide(&p, &req("look_get"));
        assert_eq!(r.status, ActionStatus::ActionError as i32);
        assert!(r.error.contains("starting"), "{}", r.error);
        let _ = p.set(Box::new(|_, action, _| match action {
            "look_get" => Ok(b"{\"ok\":true}".to_vec()),
            _ => Err("unknown".into()),
        }));
        let r = provide(&p, &req("look_get"));
        assert_eq!(
            (r.action_id.as_str(), r.status),
            ("a1", ActionStatus::ActionOk as i32)
        );
        assert_eq!(r.data_json, b"{\"ok\":true}");
        let r = provide(&p, &req("look_paint"));
        assert_eq!(r.status, ActionStatus::ActionError as i32);
        assert_eq!(r.error, "unknown");
    }
    #[test]
    fn parked_outcome_carries_the_specific_approval_reference() {
        let parked = outcome(
            br#"{"id":"g2","status":"needs_confirmation","pending_tool":"mock","approval_step":7}"#,
        );
        assert!(
            matches!(parked, TurnOutcome::NeedsConfirmation { goal_id, .. } if goal_id == "g2#7")
        );
        let old = outcome(br#"{"id":"g2","status":"needs_confirmation","pending_tool":"mock"}"#);
        assert!(matches!(old, TurnOutcome::NeedsConfirmation { goal_id, .. } if goal_id == "g2"));
    }
}
