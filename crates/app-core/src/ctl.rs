//! the ctl socket: `vynkor-desktop ctl status|say|ptt|confirm|secret` against a running app.
//! one request -> one response per connection.

use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context};
use ipc_local::{read_msg, write_msg, Event, Request, Response};
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, watch};
use tracing::debug;

use voice::{AgentReply, VoicePhase};

use crate::config::{AppRole, DesktopConfig};
use crate::devices::{Devices, CLIENT_REFUSAL};
use crate::history::query::Source;
use crate::plugins_api::{self, PluginsBackend};
use crate::setup::Setup;
use crate::status::{AppState, Health};
use crate::ui_events::{UiHub, WindowOpener};
use crate::voice::{VoiceHandle, VoiceStatus};

/// `desktop.ctl_socket`, else `$XDG_RUNTIME_DIR/vynkor-desktop/ctl.sock`.
/// no /tmp fallback: another user could pre-create the path there
pub fn socket_path(cfg: &DesktopConfig) -> anyhow::Result<PathBuf> {
    if let Some(p) = &cfg.ctl_socket {
        return Ok(p.clone());
    }
    ipc_local::default_socket()
        .ok_or_else(|| anyhow!("no private runtime directory — set desktop.ctl_socket"))
}

/// the bound socket; removes its file on drop
pub struct CtlServer {
    listener: UnixListener,
    path: PathBuf,
    history: Option<Arc<Source>>,
    hub: Arc<UiHub>,
    opener: Option<Arc<dyn WindowOpener>>,
    devices: Option<Arc<Devices>>,
    plugins: Option<Arc<dyn PluginsBackend>>,
    setup: Option<Arc<Setup>>,
    reconnect: Option<Arc<tokio::sync::Notify>>,
    blocks: Option<Arc<BlockCtl>>,
}

/// what the free block requests act on
pub struct BlockCtl {
    pub link: crate::agent_link::AgentLink,
    pub files: theme::look_change::Files,
    pub refresher: crate::block_poll::Refresher,
}

impl CtlServer {
    /// a live socket (another app answers on it) is an error; a stale file is replaced
    pub fn bind(path: &Path) -> anyhow::Result<CtlServer> {
        if let Some(dir) = path.parent() {
            if !dir.exists() {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
            // a dir someone else owns or can write to (e.g. pre-created in /tmp)
            // could swap the socket under us
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::symlink_metadata(dir)?;
            if !meta.is_dir()
                || meta.uid() != ipc_local::effective_uid()
                || meta.mode() & 0o022 != 0
            {
                bail!(
                    "{} must be owned by you and not writable by others",
                    dir.display()
                );
            }
        }
        if path.exists() {
            if std::os::unix::net::UnixStream::connect(path).is_ok() {
                bail!(
                    "another vynkor-desktop is serving {} — set desktop.ctl_socket for a second instance",
                    path.display()
                );
            }
            std::fs::remove_file(path)
                .with_context(|| format!("removing stale {}", path.display()))?;
        }
        let listener =
            UnixListener::bind(path).with_context(|| format!("binding {}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(CtlServer {
            listener,
            path: path.to_path_buf(),
            history: None,
            hub: Arc::new(UiHub::new()),
            opener: None,
            devices: None,
            plugins: None,
            setup: None,
            reconnect: None,
            blocks: None,
        })
    }

    /// what the `Device*` and `Pair*` requests act on (host role); without it they are refused
    pub fn with_devices(mut self, devices: impl Into<Arc<Devices>>) -> CtlServer {
        self.devices = Some(devices.into());
        self
    }

    /// what the plugin requests talk to; without it they fail
    pub fn with_plugins(mut self, backend: Arc<dyn PluginsBackend>) -> CtlServer {
        self.plugins = Some(backend);
        self
    }

    /// what `Reconnect` wakes: the kernel bridge's retry (client role); without
    /// it the request is an error
    pub fn with_reconnect(mut self, retry: Arc<tokio::sync::Notify>) -> CtlServer {
        self.reconnect = Some(retry);
        self
    }

    /// what the settings, join, AI wizard and restart requests act on
    pub fn with_setup(mut self, setup: Arc<Setup>) -> CtlServer {
        self.setup = Some(setup);
        self
    }

    /// what `BlockPress` and `BlockRemove` act on; without it they fail
    pub fn with_blocks(mut self, blocks: BlockCtl) -> CtlServer {
        self.blocks = Some(Arc::new(blocks));
        self
    }

    /// the hub `Subscribe` connections read from (default: a private one)
    pub fn with_hub(mut self, hub: Arc<UiHub>) -> CtlServer {
        self.hub = hub;
        self
    }

    /// what `OpenWindow` does; without it the request is acknowledged and nothing opens
    pub fn with_opener(mut self, opener: Arc<dyn WindowOpener>) -> CtlServer {
        self.opener = Some(opener);
        self
    }

    /// where `ctl history` reads from; without it those requests fail
    pub fn with_history(mut self, source: Source) -> CtlServer {
        self.history = Some(Arc::new(source));
        self
    }

    pub async fn serve(self, state: watch::Receiver<AppState>, voice: VoiceHandle) {
        loop {
            let (conn, _) = match self.listener.accept().await {
                Ok(c) => c,
                Err(e) => {
                    // e.g. out of fds: back off instead of spinning
                    debug!(error = %e, "ctl accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            };
            let (state, voice) = (state.clone(), voice.clone());
            let history = self.history.clone();
            let (hub, opener) = (self.hub.clone(), self.opener.clone());
            let devices = self.devices.clone();
            let plugins = self.plugins.clone();
            let setup = self.setup.clone();
            let reconnect = self.reconnect.clone();
            let blocks = self.blocks.clone();
            tokio::spawn(async move {
                if let Err(e) = handle(
                    conn, state, voice, history, hub, opener, devices, plugins, setup, reconnect,
                    blocks,
                )
                .await
                {
                    debug!(error = %e, "ctl connection failed");
                }
            });
        }
    }
}

impl Drop for CtlServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// phones tell their model and time zone in the background; the next list shows it
fn ask_phones(
    facts: &Arc<crate::device_facts::DeviceFacts>,
    live: &[crate::plugins_api::LiveDevice],
    voice: &VoiceHandle,
) {
    for id in facts.to_ask(live, std::time::Instant::now()) {
        let (facts, voice) = (facts.clone(), voice.clone());
        tokio::spawn(async move {
            let action = format!("{id}.device");
            let call = voice.link().call_action(&action, serde_json::json!({}));
            match tokio::time::timeout(std::time::Duration::from_secs(10), call).await {
                Ok(Ok(data)) => {
                    if let Ok(v) = serde_json::from_slice(&data) {
                        facts.learn(&id, &v);
                    }
                }
                Ok(Err(e)) => debug!(error = %e, "a phone did not say what it is"),
                Err(_) => debug!("a phone did not say what it is in time"),
            }
        });
    }
}

fn is_critical(setup: Option<&Setup>, tool: &str) -> bool {
    setup.is_some_and(|s| s.is_critical(tool))
}

/// «for the whole request»: the same action in this goal needs no further question. What
/// is allowed is read from the goal itself, and a critical action is asked every time
async fn allow_whole(voice: &VoiceHandle, setup: Option<&Setup>, goal_id: &str) {
    match crate::approval_history::pending_tool(voice.link(), goal_id).await {
        Ok(tool) if is_critical(setup, &tool) => {
            tracing::info!(%tool, "a critical action is allowed one at a time")
        }
        Ok(tool) => voice.link().allow_whole(goal_id, &tool),
        Err(e) => tracing::warn!(error = %e, "only this step is allowed"),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle(
    mut conn: UnixStream,
    state: watch::Receiver<AppState>,
    voice: VoiceHandle,
    history: Option<Arc<Source>>,
    hub: Arc<UiHub>,
    opener: Option<Arc<dyn WindowOpener>>,
    devices: Option<Arc<Devices>>,
    plugins: Option<Arc<dyn PluginsBackend>>,
    setup: Option<Arc<Setup>>,
    reconnect: Option<Arc<tokio::sync::Notify>>,
    blocks: Option<Arc<BlockCtl>>,
) -> std::io::Result<()> {
    let resp = match read_msg::<_, Request>(&mut conn).await {
        Ok(Request::BlockPress { id, button }) => match &blocks {
            Some(b) => {
                match crate::block_poll::press(&b.link, &b.files, &b.refresher.poller, &id, &button)
                    .await
                {
                    Ok(()) => {
                        b.refresher.pressed();
                        // a browser says «paused» a moment after it was told to
                        let later = b.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                            later.refresher.pressed();
                        });
                        Response::Ok {
                            message: "done".into(),
                        }
                    }
                    Err(message) => Response::Error { message },
                }
            }
            None => Response::Error {
                message: "blocks are not available here".into(),
            },
        },
        Ok(Request::SettingsUndo { id }) => {
            let done = match &setup {
                Some(s) => s.settings_undo(id),
                None => Err("settings are not available".into()),
            };
            match done {
                Ok(e) => {
                    hub.publish(crate::settings_actions::event(e, true));
                    Response::Ok {
                        message: "undone".into(),
                    }
                }
                Err(message) => Response::Error { message },
            }
        }
        Ok(Request::BlockAllow { id }) => match &blocks {
            Some(b) => match blocks::access::allow(&b.files, &id) {
                Ok(()) => {
                    b.refresher.wake.notify_one();
                    Response::Ok {
                        message: "allowed".into(),
                    }
                }
                Err(message) => Response::Error { message },
            },
            None => Response::Error {
                message: "blocks are not available here".into(),
            },
        },
        Ok(Request::BlockAdd { preset }) => match &blocks {
            Some(b) => {
                blocks::lang::follow(&b.files);
                let id = crate::block_actions::free_id(&b.files, &preset);
                match crate::block_actions::add(&b.files, &preset, &id, None, None, "you", None) {
                    Ok(e) => {
                        hub.publish(ipc_local::Event::Look {
                            id: e.id,
                            summary: e.summary.clone(),
                            undone: false,
                        });
                        b.refresher.wake.notify_one();
                        Response::Ok { message: e.summary }
                    }
                    Err(message) => Response::Error { message },
                }
            }
            None => Response::Error {
                message: "blocks are not available here".into(),
            },
        },
        Ok(Request::BlockRefresh { id }) => match &blocks {
            Some(b) => match b.refresher.refresh(id.as_deref()) {
                Ok(n) => Response::Ok {
                    message: format!("refreshing {n} source(s)"),
                },
                Err(message) => Response::Error { message },
            },
            None => Response::Error {
                message: "blocks are not available here".into(),
            },
        },
        Ok(Request::BlockUpdate { id, keep }) => match &blocks {
            Some(b) => {
                blocks::lang::follow(&b.files);
                let catalog = blocks::Catalog::load(&b.files);
                let done = if keep {
                    blocks::origin::keep(&b.files, &catalog, &id).map(|()| None)
                } else {
                    blocks::origin::update(&b.files, &catalog, &id, "you").map(Some)
                };
                match done {
                    Ok(None) => Response::Ok {
                        message: "kept".into(),
                    },
                    Ok(Some(e)) => {
                        hub.publish(ipc_local::Event::Look {
                            id: e.id,
                            summary: e.summary.clone(),
                            undone: false,
                        });
                        b.refresher.wake.notify_one();
                        Response::Ok { message: e.summary }
                    }
                    Err(message) => Response::Error { message },
                }
            }
            None => Response::Error {
                message: "blocks are not available here".into(),
            },
        },
        Ok(Request::BlockRemove { id }) => match &blocks {
            Some(b) => {
                blocks::lang::follow(&b.files);
                let summary = crate::block_actions::removed_text(&b.files, &id);
                match blocks::store::remove(&b.files, &id, "you", &summary) {
                    Ok(e) => {
                        hub.publish(ipc_local::Event::Look {
                            id: e.id,
                            summary: e.summary.clone(),
                            undone: false,
                        });
                        Response::Ok { message: e.summary }
                    }
                    Err(message) => Response::Error { message },
                }
            }
            None => Response::Error {
                message: "blocks are not available here".into(),
            },
        },
        Ok(Request::Subscribe) => return stream_events(conn, &hub).await,
        Ok(Request::OpenWindow) => match &opener {
            Some(o) => match o.open(&hub).await {
                Ok(()) => Response::Ok {
                    message: "window opened".into(),
                },
                Err(e) => Response::Error {
                    message: format!("{e:#}"),
                },
            },
            None => Response::Ok {
                message: "no window available".into(),
            },
        },
        Ok(
            req @ (Request::DeviceList
            | Request::DeviceGrants { .. }
            | Request::DeviceRevoke { .. }
            | Request::DeviceRemove { .. }
            | Request::PairStart { .. }
            | Request::PairVia { .. }
            | Request::RelayGet
            | Request::RelaySet { .. }
            | Request::PairStatus { .. }),
        ) => match &devices {
            Some(d) => {
                // the kernel store does file io; keep it off the reactor
                let d = d.clone();
                let list = matches!(req, Request::DeviceList);
                let facts = d.facts();
                let mut reply = tokio::task::spawn_blocking(move || d.handle(&req))
                    .await
                    .unwrap_or_else(|e| Response::Error {
                        message: format!("devices: {e}"),
                    });
                if let (true, Response::Devices { rows, .. }) = (list, &mut reply) {
                    if let Some(p) = &plugins {
                        match p.live_devices().await {
                            Ok(live) => {
                                crate::devices::mark_live(rows, &live);
                                facts.see(&live);
                                ask_phones(&facts, &live, &voice);
                            }
                            // the rows then say nothing about the connection
                            Err(e) => tracing::debug!(error = %e, "cannot ask who is connected"),
                        }
                    }
                    facts.fill(rows);
                }
                reply
            }
            None => Response::Error {
                message: CLIENT_REFUSAL.into(),
            },
        },
        Ok(Request::Reconnect) => match &reconnect {
            Some(retry) => {
                retry.notify_waiters();
                Response::Ok {
                    message: "reconnecting".into(),
                }
            }
            None => Response::Error {
                message: "no host connection in host role".into(),
            },
        },
        Ok(Request::UiStateGet) => Response::UiState {
            state: hub.ui_state(),
        },
        Ok(Request::UiStateSet { state }) => {
            hub.set_ui_state(state);
            Response::Ok {
                message: "saved".into(),
            }
        }
        Ok(Request::Status) => {
            let s = state.borrow().clone();
            status_response(&s, &voice.status())
        }
        Ok(Request::Say { text, speak }) => reply_response(voice.say(text, speak).await),
        Ok(Request::ChatSend {
            session_id,
            text,
            title,
        }) => {
            let (reply, session) = voice
                .chat(&text, session_id.as_deref(), title.as_deref())
                .await;
            turn_response(reply, session)
        }
        Ok(Request::ChatCancel) => match voice.link().cancel_chat().await {
            Ok(true) => Response::Ok {
                message: "cancelled".into(),
            },
            Ok(false) => Response::Ok {
                message: "nothing to cancel".into(),
            },
            Err(e) => Response::Error { message: e },
        },
        Ok(Request::Resume {
            goal_id,
            approve,
            all,
        }) => {
            if approve && all {
                allow_whole(&voice, setup.as_deref(), &goal_id).await;
            }
            reply_response(voice.resume(&goal_id, approve).await)
        }
        Ok(
            req @ (Request::MemoryGet
            | Request::MemoryAdd { .. }
            | Request::MemoryEdit { .. }
            | Request::MemoryRemove { .. }
            | Request::MemoryClear
            | Request::OwnerSet { .. }),
        ) => match crate::memory::handle(voice.link(), &req).await {
            Ok(data) => Response::Memory { data },
            Err(message) => Response::Error { message },
        },
        Ok(
            req @ (Request::AutomationsGet
            | Request::AutomationEnable { .. }
            | Request::AutomationRemove { .. }
            | Request::AutomationHistory { .. }
            | Request::AutomationEventAllow { .. }
            | Request::AutomationApprove { .. }
            | Request::AutomationDisapprove { .. }),
        ) => match crate::automations::handle(voice.link(), setup.as_deref(), &req).await {
            Ok(data) => Response::Automations { data },
            Err(message) => Response::Error { message },
        },
        Ok(Request::SpendingGet) => match crate::spending::get(voice.link()).await {
            Ok(data) => Response::Spending { data },
            Err(message) => Response::Error { message },
        },
        Ok(Request::ApprovalHistory) => match tokio::time::timeout(
            std::time::Duration::from_secs(18),
            crate::approval_history::recent(voice.link()),
        )
        .await
        {
            Ok(Ok(data)) => Response::History {
                offline: false,
                data,
            },
            _ => Response::Error {
                message: "Approval history unavailable".into(),
            },
        },
        Ok(Request::ApprovalDetails { goal_id }) => {
            match crate::approval_history::details(voice.link(), &goal_id).await {
                Ok(mut data) => {
                    let tool = data["tool"].as_str().unwrap_or_default().to_string();
                    data["critical"] = is_critical(setup.as_deref(), &tool).into();
                    Response::History {
                        offline: false,
                        data,
                    }
                }
                Err(message) => Response::Error { message },
            }
        }
        Ok(Request::VoiceApproval) => voice
            .pending_approval()
            .await
            .map(reply_response)
            .unwrap_or_else(|| Response::Ok {
                message: String::new(),
            }),
        Ok(Request::VoiceDecision {
            goal_id,
            approve,
            all,
        }) => {
            if approve && all {
                allow_whole(&voice, setup.as_deref(), &goal_id).await;
            }
            reply_response(voice.confirm_step(Some(goal_id), approve).await)
        }
        Ok(Request::Confirm { approve }) => reply_response(voice.confirm(approve).await),
        Ok(Request::SecretSet { name, value }) => {
            match voice.link().secret_set(&name, &value).await {
                Ok(()) => Response::Ok {
                    message: format!("stored {name}"),
                },
                Err(e) => Response::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        Ok(Request::PttCancel) => match voice.cancel_capture().await {
            Ok(()) => Response::Ok {
                message: "capture cancellation requested".into(),
            },
            Err(message) => Response::Error {
                message: message.into(),
            },
        },
        Ok(Request::PttHandsFree) => {
            voice.hands_free().await;
            Response::Ok {
                message: "hands free".into(),
            }
        }
        // nobody reads the reply to a shortcut, so `toggle` also tells the user why
        Ok(Request::PttToggle) => match (voice.toggle().await, voice.status()) {
            (None, _) => Response::Ok {
                message: "the key is held".into(),
            },
            (Some(start), VoiceStatus::Ready(_)) => Response::Ok {
                message: if start { "listening" } else { "stopped" }.into(),
            },
            (Some(_), other) => Response::Error {
                message: format!("voice is not ready: {}", other.label()),
            },
        },
        Ok(Request::Ptt { start }) => match voice.status() {
            VoiceStatus::Ready(_) => {
                voice.ptt(start).await;
                Response::Ok {
                    message: if start { "listening" } else { "stopped" }.into(),
                }
            }
            other => Response::Error {
                message: format!("voice is not ready: {}", other.label()),
            },
        },
        Ok(
            req @ (Request::HistoryList { .. }
            | Request::HistoryShow { .. }
            | Request::HistorySearch { .. }
            | Request::HistoryDelete { .. }
            | Request::ChatFind { .. }
            | Request::HistoryReview
            | Request::HistoryReviewApply { .. }),
        ) => match &history {
            Some(source) => source.handle(&req).await,
            None => Response::Error {
                message: "chat history is not available".into(),
            },
        },
        Ok(
            req @ (Request::PluginList { .. }
            | Request::PluginLogs { .. }
            | Request::PluginMetrics { .. }
            | Request::PluginControl { .. }),
        ) => match &plugins {
            Some(backend) => plugins_api::answer(backend.as_ref(), &req).await,
            None => Response::Error {
                message: "plugins are not available".into(),
            },
        },
        Ok(
            req @ (Request::SettingsGet
            | Request::PluginSettingsGet { .. }
            | Request::PluginSettingsSet { .. }
            | Request::ChoicesGet { .. }
            | Request::ChoicesSet { .. }
            | Request::ChoicesForget { .. }
            | Request::ChoicesOpen { .. }
            | Request::ChoicesCheck { .. }
            | Request::SettingsSet { .. }
            | Request::Join { .. }
            | Request::AiProbe { .. }
            | Request::AiApply { .. }
            | Request::AiTest
            | Request::AccessGet
            | Request::AccessSet { .. }
            | Request::AccessReset
            | Request::Restart
            | Request::StoreList { .. }
            | Request::StoreInstall { .. }
            | Request::StoreRemove { .. }
            | Request::StoreBase
            | Request::ReflexFetch
            | Request::AccountGet
            | Request::AccountSignIn
            | Request::AccountCancel
            | Request::AccountSignOut
            | Request::AccountOpen { .. }
            | Request::AccountUsage { .. }
            | Request::CloudDevices
            | Request::AccountUseAi { .. }
            | Request::UpdateGet
            | Request::UpdateCheck
            | Request::UpdateInstall
            | Request::UpdateAuto { .. }),
        ) => match &setup {
            Some(s) => s.handle(&req, &voice).await,
            None => Response::Error {
                message: "settings are not available".into(),
            },
        },
        Err(e) if e.kind() == ErrorKind::InvalidData => Response::Error {
            message: format!("bad request: {e}"),
        },
        Err(e) => return Err(e),
    };
    write_msg(&mut conn, &resp).await
}

/// the connection becomes an event stream: the current state first, then what
/// the hub publishes, until the peer goes away. A subscriber that cannot keep
/// up misses events (the newest state is resent); it never holds up anyone else
async fn stream_events(conn: UnixStream, hub: &UiHub) -> std::io::Result<()> {
    let (mut rd, mut wr) = conn.into_split();
    // before reading the current state, so nothing falls in between
    let mut rx = hub.subscribe();
    // the `Show`s this subscriber has been delivered or does not owe
    let mut shown = hub.shows();
    if let Some(first) = hub.current() {
        write_msg(&mut wr, &first).await?;
    }
    let mut probe = [0u8; 1];
    loop {
        let ev = tokio::select! {
            // a subscriber has nothing to say: any read result means it left
            _ = rd.read(&mut probe) => return Ok(()),
            ev = rx.recv() => ev,
        };
        match ev {
            Ok(ev) => {
                if ev == Event::Show {
                    shown += 1;
                }
                write_msg(&mut wr, &ev).await?
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if let Some(cur) = hub.current() {
                    write_msg(&mut wr, &cur).await?;
                }
                // a missed `Show` must not be lost with the rest
                let now = hub.shows();
                if now > shown {
                    shown = now;
                    write_msg(&mut wr, &Event::Show).await?;
                }
            }
            Err(broadcast::error::RecvError::Closed) => return Ok(()),
        }
    }
}

fn status_response(s: &AppState, voice: &VoiceStatus) -> Response {
    Response::Status {
        role: match s.role {
            AppRole::Host => "host",
            AppRole::Client => "client",
        }
        .into(),
        health: match s.health {
            Health::Ok => "ok",
            Health::Connecting => "connecting",
            Health::Down => "down",
        }
        .into(),
        title: s.title.clone(),
        body: s.body.clone(),
        listening: *voice == VoiceStatus::Ready(VoicePhase::Listening),
        voice: voice.label(),
    }
}

/// goal_id only where ctl can act on it (a confirmation)
fn reply_response(r: AgentReply) -> Response {
    turn_response(r, None)
}

fn turn_response(r: AgentReply, session_id: Option<String>) -> Response {
    let (outcome, text, goal_id) = match r {
        AgentReply::Answer(text) => ("answer", text, None),
        AgentReply::NeedsConfirmation { goal_id, tool } => {
            ("needs_confirmation", tool, Some(goal_id))
        }
        AgentReply::Declined => ("declined", String::new(), None),
        AgentReply::Cancelled => ("cancelled", String::new(), None),
        AgentReply::Failed(message) => ("failed", message, None),
    };
    Response::Turn {
        outcome: outcome.into(),
        text,
        goal_id,
        session_id,
    }
}

/// why a ctl round trip did not happen
#[derive(Debug)]
pub enum CtlError {
    /// nobody listens on the socket
    NotRunning(PathBuf),
    /// something accepted the connection and did not answer in time
    TimedOut(PathBuf),
}

impl std::fmt::Display for CtlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CtlError::NotRunning(p) => write!(
                f,
                "vynkor-desktop is not running (no socket at {})",
                p.display()
            ),
            CtlError::TimedOut(p) => write!(
                f,
                "another vynkor-desktop is running but not responding (socket {})",
                p.display()
            ),
        }
    }
}

impl std::error::Error for CtlError {}

/// one ctl round trip, however long the app takes; a missing or dead socket names the path
pub async fn request(path: &Path, req: &Request) -> anyhow::Result<Response> {
    let mut conn = match UnixStream::connect(path).await {
        Ok(c) => c,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return Err(CtlError::NotRunning(path.to_path_buf()).into())
        }
        Err(e) => return Err(e).with_context(|| format!("connecting {}", path.display())),
    };
    write_msg(&mut conn, req).await?;
    Ok(read_msg(&mut conn).await?)
}

/// `request` that gives up after `limit` for the whole round trip
pub async fn request_within(
    path: &Path,
    req: &Request,
    limit: std::time::Duration,
) -> anyhow::Result<Response> {
    match tokio::time::timeout(limit, request(path, req)).await {
        Ok(r) => r,
        Err(_) => Err(CtlError::TimedOut(path.to_path_buf()).into()),
    }
}

/// what `ctl` prints, and whether it is a failure (exit 1)
pub fn render(r: &Response) -> (String, bool) {
    match r {
        Response::Status {
            title,
            body,
            listening,
            voice,
            ..
        } => {
            let mut line = title.clone();
            if !body.is_empty() {
                line = format!("{line} — {body}");
            }
            if *listening {
                line.push_str(" (listening)");
            } else if !voice.is_empty() && voice != "idle" {
                line.push_str(&format!(" (voice: {voice})"));
            }
            (line, false)
        }
        Response::Turn {
            outcome,
            text,
            session_id,
            ..
        } => match outcome.as_str() {
            "answer" => match session_id {
                Some(id) => (format!("{text}\nsession: {id}"), false),
                None => (text.clone(), false),
            },
            "needs_confirmation" => (
                format!("needs confirmation: {text} (answer with `ctl confirm yes|no`)"),
                false,
            ),
            "declined" => ("declined".into(), false),
            _ => (text.clone(), true),
        },
        Response::Ok { message } => (message.clone(), false),
        Response::UiState { state } => (state.to_string(), false),
        Response::Devices { rows, unreadable } => (render_devices(rows, *unreadable), false),
        // the link is a secret, but the person asked for it: print it, nothing else
        Response::Pairing {
            link, expires_at, ..
        } => (
            format!(
                "{link}\n(single use, expires {})",
                fmt_time(i64::try_from(*expires_at).unwrap_or(0))
            ),
            false,
        ),
        Response::PairState { state, .. } => (state.clone(), false),
        Response::History { offline, data } => {
            let body = render_history(data);
            (
                if *offline {
                    format!("(offline)\n{body}")
                } else {
                    body
                },
                false,
            )
        }
        Response::Plugins { scope, rows } => (render_plugins(scope, rows), false),
        Response::Settings { data }
        | Response::Access { data }
        | Response::Automations { data }
        | Response::Memory { data }
        | Response::Spending { data }
        | Response::Choices { data } => (
            serde_json::to_string_pretty(data).unwrap_or_default(),
            false,
        ),
        Response::Models { models } => (printable(&models.join("\n")), false),
        Response::Update { data } | Response::Relay { data } | Response::Cloud { data } => (
            serde_json::to_string_pretty(data).unwrap_or_default(),
            false,
        ),
        Response::Account { data } => (
            serde_json::to_string_pretty(data).unwrap_or_default(),
            false,
        ),
        Response::Store { items } => (printable(&crate::store::render(items, "")), false),
        Response::Consent { slug, permissions } => (
            printable(&format!("{slug} needs: {}", permissions.join(", "))),
            true,
        ),
        Response::Lines { lines } => (printable(&lines.join("\n")), false),
        Response::PluginSettings { data } => (printable(&data.to_string()), false),
        Response::Error { message } => (printable(message), true),
    }
}

fn render_devices(rows: &[serde_json::Value], unreadable: u32) -> String {
    let mut out: Vec<String> = rows
        .iter()
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
            let grants: Vec<&str> = r["grants"]
                .as_array()
                .map(|a| a.iter().filter_map(|g| g.as_str()).collect())
                .unwrap_or_default();
            let live = match r["online"].as_bool() {
                Some(true) => " (online)",
                Some(false) => " (offline)",
                None => "",
            };
            format!(
                "{}  {}  {}{live}  [{}]",
                printable(&s("id")),
                printable(&s("name")),
                s("status"),
                if grants.is_empty() {
                    "no grants".into()
                } else {
                    grants.join(", ")
                }
            )
        })
        .collect();
    if out.is_empty() {
        out.push("no devices".into());
    }
    if unreadable > 0 {
        out.push(format!("{unreadable} entry unreadable"));
    }
    out.join("\n")
}

/// `id  state  device` per plugin, and why it failed
fn render_plugins(scope: &str, rows: &[serde_json::Value]) -> String {
    if rows.is_empty() {
        return format!("no plugins ({scope})");
    }
    let field = |r: &serde_json::Value, k: &str| printable(r[k].as_str().unwrap_or("?"));
    rows.iter()
        .map(|r| {
            let why = match r["failure"]["message"].as_str() {
                Some(message) => format!("  {}", printable(message)),
                None => String::new(),
            };
            format!(
                "{}  {}  {}{why}",
                field(r, "id"),
                field(r, "state"),
                field(r, "device_id")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `YYYY-MM-DD HH:MM` (UTC) from epoch seconds or milliseconds
fn fmt_time(at: i64) -> String {
    let secs = if at > 100_000_000_000 { at / 1000 } else { at };
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// history text comes from the host and may hold anything. Control characters
/// (ESC, CR, BEL, ...) would drive the terminal and format characters (bidi
/// overrides, zero-width joiners, ...) would disguise what is printed: all but
/// newline and tab become `?`
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| {
            if (c.is_control() || is_format(c)) && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// Unicode category Cf (the ranges that occur in practice)
fn is_format(c: char) -> bool {
    matches!(c,
        '\u{AD}' | '\u{600}'..='\u{605}' | '\u{61C}' | '\u{6DD}' | '\u{70F}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

fn clip(s: &str, n: usize) -> String {
    let one_line = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= n {
        one_line
    } else {
        let cut: String = one_line.chars().take(n.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// the pending review: per group a heading and up to ten sessions
fn render_review(
    d: &serde_json::Value,
    one: &dyn Fn(&serde_json::Value, usize) -> String,
) -> String {
    const SHOWN: usize = 10;
    let Some(groups) = d["review"]["groups"].as_array() else {
        return "No history review pending.".into();
    };
    let id = one(&d["review"]["id"], 80);
    let mut lines = vec![format!("Review {id}")];
    for g in groups {
        let sessions = g["sessions"].as_array().map_or(&[][..], Vec::as_slice);
        lines.push(format!(
            "{} ({}): {} sessions",
            one(&g["key"], 20),
            one(&g["action"], 20),
            sessions.len()
        ));
        for s in sessions.iter().take(SHOWN) {
            let at = fmt_time(s["last_at"].as_i64().unwrap_or(0));
            let title = one(&s["title"], 60);
            lines.push(format!(
                "  {}  {}  {}",
                one(&s["id"], 80),
                at.split(' ').next().unwrap_or_default(),
                if title.is_empty() {
                    "(untitled)".into()
                } else {
                    title
                }
            ));
        }
        if sessions.len() > SHOWN {
            lines.push(format!("  … and {} more", sessions.len() - SHOWN));
        }
    }
    let keys: Vec<String> = groups.iter().map(|g| one(&g["key"], 20)).collect();
    lines.push(format!(
        "Apply: vynkor-desktop ctl history review --review {id} --accept {}",
        keys.join(",")
    ));
    lines.push(format!(
        "Decline: vynkor-desktop ctl history review --review {id} --dismiss"
    ));
    lines.join("\n")
}

fn render_history(d: &serde_json::Value) -> String {
    let text = |v: &serde_json::Value| printable(v.as_str().unwrap_or_default());
    // ids, kinds and titles are one-liners: no text from the host can start a line
    let one = |v: &serde_json::Value, n: usize| clip(&text(v), n);
    // multi-line turn text: continuation lines are indented so they cannot pass
    // for a `[hh:mm] you:` line of their own
    let body = |v: &serde_json::Value| text(v).replace('\n', "\n    ");
    let mut lines = Vec::new();
    if let Some(sessions) = d["sessions"].as_array() {
        for s in sessions {
            let title = one(&s["title"], 60);
            let title = if title.is_empty() {
                "(untitled)".into()
            } else {
                title
            };
            lines.push(format!(
                "{}  {}  {}  {} turns  {}",
                one(&s["id"], 80),
                fmt_time(s["last_at"].as_i64().unwrap_or(0)),
                one(&s["kind"], 20),
                s["turns"].as_i64().unwrap_or(0),
                title
            ));
        }
        if sessions.is_empty() {
            lines.push("no sessions".into());
        }
        if let Some(c) = d["next_before"].as_str() {
            lines.push(format!("more: --before {}", printable(c)));
        }
    } else if let Some(turns) = d["turns"].as_array() {
        let s = &d["session"];
        let title = one(&s["title"], 60);
        lines.push(format!(
            "{}  {}  {}{}",
            one(&s["id"], 80),
            fmt_time(s["started_at"].as_i64().unwrap_or(0)),
            one(&s["kind"], 20),
            if title.is_empty() {
                String::new()
            } else {
                format!("  {title}")
            }
        ));
        if s["tier"].as_str() == Some("summary") {
            let summary = one(&s["summary"], 400);
            if !summary.is_empty() {
                lines.push(format!("summary: {summary}"));
            }
        }
        if turns.is_empty() {
            lines.push("0 turns".into());
        }
        for t in turns {
            let hhmm = fmt_time(t["at"].as_i64().unwrap_or(0));
            let hhmm = hhmm.rsplit(' ').next().unwrap_or_default().to_string();
            lines.push(format!("[{hhmm}] you: {}", body(&t["user_text"])));
            let who = match t["status"].as_str() {
                Some("ok") | None => "agent",
                Some("cancelled") => "agent (cancelled)",
                Some(_) => "agent (failed)",
            };
            lines.push(format!("[{hhmm}] {who}: {}", body(&t["answer_text"])));
        }
    } else if let Some(hits) = d["hits"].as_array() {
        for h in hits {
            lines.push(format!(
                "{}  {}  {}",
                one(&h["session_id"], 80),
                fmt_time(h["at"].as_i64().unwrap_or(0)),
                one(&h["snippet"], 100)
            ));
        }
        if hits.is_empty() {
            lines.push("no matches".into());
        }
    } else if d.get("review").is_some() {
        lines.push(render_review(d, &one));
    } else if d["dismissed"] == true {
        lines.push("Review dismissed.".into());
    } else if d["deleted"].is_number() {
        lines.push(format!(
            "Deleted {}, summarized {}, skipped {}.",
            d["deleted"].as_i64().unwrap_or(0),
            d["compressed"].as_i64().unwrap_or(0),
            d["skipped"].as_i64().unwrap_or(0)
        ));
    } else if d["deleted"].is_boolean() {
        let id = one(&d["id"], 80);
        lines.push(if d["deleted"].as_bool() == Some(true) {
            format!("deleted {id}")
        } else {
            format!("not found {id}")
        });
    }
    lines.join("\n")
}
