//! local ipc between the app and its ctl client (later: the ui process).
//! one frame = u32 big-endian length + a json document.

use std::io;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: u32 = 1 << 20;

/// what a host needs before the AI wizard can run: the assistant, its model
/// access, storage, memory and chat history
pub const BASE_PLUGINS: [&str; 7] = [
    "secrets",
    "database",
    "network",
    "ai",
    "vector-db",
    "agent",
    "chats",
];

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// a free block's button that runs a plugin action (only the allowed ones)
    BlockPress {
        id: String,
        button: String,
    },
    /// remove a free block, from its «isn't working» card
    BlockRemove {
        id: String,
    },
    /// let a free block ask for the data on its «needs your permission» card
    BlockAllow {
        id: String,
    },
    /// take back change `id` of a plugin's settings that the assistant made
    SettingsUndo {
        id: u64,
    },
    /// put a ready-made block on home, from Settings → Home
    BlockAdd {
        preset: String,
    },
    /// put the newest version of its original in place of widget `id`; `keep`: leave it as
    /// it is and stop offering this version
    BlockUpdate {
        id: String,
        #[serde(default)]
        keep: bool,
    },
    /// fetch a free block's data now (every block's when `id` is absent)
    BlockRefresh {
        #[serde(default)]
        id: Option<String>,
    },
    Say {
        text: String,
        /// also read the answer out
        #[serde(default = "yes")]
        speak: bool,
    },
    /// a typed turn into the chat `session_id` (a new chat when `None`); runs next to the
    /// voice conversation without touching it. The reply is a `Turn` with the chat's session id
    ChatSend {
        session_id: Option<String>,
        text: String,
        /// a new chat gets this name (a widget's own chat); an existing one keeps its own
        #[serde(default)]
        title: Option<String>,
    },
    /// the chat named `title`, for a widget's button: `History` with `{id}`, null when
    /// there is none yet
    ChatFind {
        title: String,
    },
    /// stops the chat turn in flight (`ChatSend`); `Ok` says "cancelled" or
    /// "nothing to cancel", the pending `ChatSend` then answers `cancelled`
    ChatCancel,
    /// answers the confirmation the agent asked for in goal `goal_id`
    Resume {
        goal_id: String,
        approve: bool,
        /// yes also to the same action again, until this goal is over
        #[serde(default)]
        all: bool,
    },
    /// push-to-talk without the hotkey
    Ptt {
        start: bool,
    },
    /// the key was tapped, not held: the talk goes on by itself from here
    PttHandsFree,
    ApprovalHistory,
    /// what exactly the agent asks to do in goal `goal_id`: `History` with
    /// `{tool, params, name, critical}`; `name`: what the `id` in the params is called
    ApprovalDetails {
        goal_id: String,
    },
    /// what the assistant may do: `Access`
    AccessGet,
    /// `{action: "allow" | "ask" | "off"}`; answers with `Access`
    AccessSet {
        modes: serde_json::Value,
    },
    /// back to the defaults; answers with `Access`
    AccessReset,
    /// the automation rules; this and the next ones answer with `Automations`
    AutomationsGet,
    AutomationEnable {
        id: String,
        enabled: bool,
    },
    AutomationRemove {
        id: String,
    },
    /// with the last fires of this rule
    AutomationHistory {
        id: String,
    },
    /// the person lets the rules react to this event
    AutomationEventAllow {
        event: String,
    },
    /// the person lets this rule, as it is now, use what its actions need; `key` is the
    /// `approval_key` of the rule that was on the screen
    AutomationApprove {
        id: String,
        key: String,
    },
    /// and takes it back
    AutomationDisapprove {
        id: String,
    },
    /// what the assistant remembers; this and the next ones answer with `Memory`
    MemoryGet,
    MemoryAdd {
        text: String,
    },
    MemoryEdit {
        id: String,
        text: String,
    },
    MemoryRemove {
        id: String,
    },
    MemoryClear,
    /// what the person says about themselves; what is not given stays
    OwnerSet {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        about: Option<String>,
        /// learn from conversations
        #[serde(default)]
        remember: Option<bool>,
    },
    /// what the models cost; answers with `Spending`
    SpendingGet,
    /// the services plugin `id` can work with; this and the next three answer with
    /// `Choices`
    ChoicesGet {
        id: String,
    },
    /// work with `choice`; an empty `value` keeps the key or the address it has
    ChoicesSet {
        id: String,
        choice: String,
        value: String,
    },
    /// take its key or address out
    ChoicesForget {
        id: String,
        choice: String,
    },
    /// the page of the service in the browser
    ChoicesOpen {
        id: String,
        choice: String,
    },
    /// one try, to see that the plugin works; answers with `Ok`
    ChoicesCheck {
        id: String,
    },
    VoiceApproval,
    VoiceDecision {
        goal_id: String,
        approve: bool,
        /// like in `Resume`
        #[serde(default)]
        all: bool,
    },
    /// push-to-talk from a shortcut that runs a command: start, or stop when listening
    PttToggle,
    /// Discard current voice capture without transcription.
    /// drops the recording, or silences the answer being read out
    PttCancel,
    /// answers a pending confirmation
    Confirm {
        approve: bool,
    },
    /// stores a secret in the app's `secrets` plugin; the value never comes back
    SecretSet {
        name: String,
        value: String,
    },
    HistoryList {
        limit: u32,
        kind: Option<String>,
        before: Option<String>,
    },
    HistoryShow {
        id: String,
        last: u32,
    },
    HistorySearch {
        query: String,
        limit: u32,
    },
    HistoryDelete {
        id: String,
    },
    /// the pending history review, if any
    HistoryReview,
    /// carry out groups of the pending review; no groups = dismiss it
    HistoryReviewApply {
        /// the review the user saw; applying a different one is refused
        review: String,
        accept: Vec<String>,
        exclude: Vec<String>,
    },
    /// paired devices with their grants (host role only)
    DeviceList,
    /// replace the grants with `preset`, then add and remove single grants
    DeviceGrants {
        id: String,
        preset: Option<String>,
        #[serde(default)]
        add: Vec<String>,
        #[serde(default)]
        remove: Vec<String>,
    },
    DeviceRevoke {
        id: String,
    },
    DeviceRemove {
        id: String,
    },
    /// mints a pairing ticket; the reply carries the secret link
    PairStart {
        name: String,
        /// `guest|user|owner`
        preset: String,
    },
    /// An explicit transport choice from the Devices screen.
    PairVia {
        name: String,
        preset: String,
        relay: bool,
    },
    /// how Vynkor Relay is doing; answered with `Relay`
    RelayGet,
    /// connections over the internet; turning them on waits for the relay
    RelaySet {
        on: bool,
    },
    /// where a ticket from `PairStart` stands
    PairStatus {
        ticket_id: String,
    },
    /// client role: restart the connection to the host
    Reconnect,
    /// turns the connection into a stream of `Event` frames (no `Response`)
    Subscribe,
    /// show the app window, starting it if needed
    OpenWindow,
    /// what the window saved when it last unloaded
    UiStateGet,
    /// the window saves its state before it unloads
    UiStateSet {
        state: serde_json::Value,
    },
    /// plugins of one kernel: `scope` is `local` (this computer) or `host`
    PluginList {
        scope: String,
    },
    /// the newest `lines` log lines of a plugin
    PluginMetrics {
        scope: String,
        id: String,
    },
    PluginLogs {
        scope: String,
        id: String,
        lines: u32,
    },
    /// `action` (not `op`: that is the tag) is `start`, `stop` or `restart`
    PluginControl {
        scope: String,
        id: String,
        action: String,
    },
    /// the settings a plugin on this computer offers; no secrets
    PluginSettingsGet {
        id: String,
    },
    /// `values` is `{KEY: text}`, an empty text clears; the plugin starts again with them
    PluginSettingsSet {
        id: String,
        values: serde_json::Value,
    },
    /// what the settings screen shows; no secrets
    SettingsGet,
    /// `patch` holds any of `role`, `hotkey` (applies at once), `voice`, `assistants`,
    /// `onboarding`, or `reflex` alone; the reply says whether a restart is needed
    SettingsSet {
        patch: serde_json::Value,
    },
    /// client setup: trades the pairing `link` (a secret) for a bridge and
    /// saves it with `role: client`
    Join {
        link: String,
        name: String,
    },
    /// the models an Ollama server offers (`kind` is `ollama`)
    AiProbe {
        kind: String,
        base_url: String,
    },
    /// the wizard's choice: `{kind: cloud, base_url, key, model}` (the key is
    /// a secret) or `{kind: ollama, base_url, model}`
    AiApply {
        choice: serde_json::Value,
    },
    /// one question through the agent, to see that the whole chain answers
    AiTest,
    /// stop cleanly and start again with the saved settings
    Restart,
    /// the plugin store catalog; `refresh` skips the registry cache
    StoreList {
        #[serde(default)]
        refresh: bool,
    },
    /// install (or update) a plugin from the store. `accept`: the permissions
    /// the user agreed to; a plugin asking for more gets `Consent` back
    StoreInstall {
        slug: String,
        #[serde(default)]
        accept: Vec<String>,
    },
    /// remove a plugin: its drop-in, files and install record
    StoreRemove {
        slug: String,
    },
    /// install the base plugins a host needs that are missing
    StoreBase,
    /// install the Reflex plugin if it is not there and let it download its model;
    /// `Settings` tells how far it is
    ReflexFetch,
    /// the Vynkor account: signed in or not, the code while linking, the
    /// balance; never the token
    AccountGet,
    /// start signing in: the browser opens the server's link page with a code
    AccountSignIn,
    /// stop waiting for the browser
    AccountCancel,
    /// forget the token here and revoke it on the server
    AccountSignOut,
    /// open the account page on the site (plans, payments, devices are there);
    /// `section`: a part of it to scroll to, like `topups`
    AccountOpen {
        #[serde(default)]
        section: String,
    },
    /// what Vynkor AI was used for: `days` back by day (days start at the local
    /// midnight, `tz` minutes east of UTC) and the latest requests; the answer is
    /// `Account` with the server's `/api/usage`
    AccountUsage {
        #[serde(default)]
        days: u32,
        #[serde(default)]
        tz: i32,
    },
    /// the user's Vynkor Cloud server and the devices signed in to the account;
    /// answered with `Cloud`
    CloudDevices,
    /// point the assistant at Vynkor AI with this account; `wizard`: the setup
    /// wizard's AI step (its next step is the test)
    AccountUseAi {
        #[serde(default)]
        wizard: bool,
    },
    /// is there a newer version of the app, and how far is it
    UpdateGet,
    /// look for one now and download it
    UpdateCheck,
    /// install the downloaded version and restart
    UpdateInstall,
    /// look and download without being asked
    UpdateAuto {
        on: bool,
    },
}

/// pushed by the app to a `Subscribe` connection; levels are 0..=1
#[allow(clippy::large_enum_variant)] // State is the common event, the rest are tiny
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// the whole current state; a later one replaces an earlier one
    State {
        role: String,
        health: String,
        title: String,
        body: String,
        listening: bool,
        voice: String,
        last_reply: String,
        /// `host:port` of the bridge; empty in host role
        #[serde(default)]
        host: String,
        /// why the link is not up, in words; empty while it is
        #[serde(default)]
        diagnosis: String,
        /// nobody has set this app up yet
        #[serde(default)]
        first_run: bool,
        /// setup wizard step: `role|pair|ai|test|done`; empty from an older app
        #[serde(default)]
        onboarding: String,
    },
    /// audio levels for the circle; only sent while someone is subscribed
    Levels { mic: f32, out: f32, bass: f32 },
    /// bring the window to the front
    Show,
    /// the assistant changed the look (`undone: false`) or undid a change; `id` is the
    /// history entry, for «Undo»
    Look {
        id: u64,
        summary: String,
        #[serde(default)]
        undone: bool,
    },
    /// the assistant changed the settings of `plugin` after a yes, or that was taken back;
    /// `changes`: `[{key, from, to}]`, never a secret
    Settings {
        id: u64,
        plugin: String,
        changes: serde_json::Value,
        #[serde(default)]
        undone: bool,
    },
    /// the assistant picked these up from a conversation
    Remembered { facts: Vec<String> },
    /// the current inputs of free block `id`: field name → value; `error` names a
    /// source that did not answer; `loading` until every source answered once
    BlockData {
        id: String,
        values: serde_json::Value,
        #[serde(default)]
        error: String,
        #[serde(default)]
        loading: bool,
        /// the plugin it shows, when none of its plugins is installed
        #[serde(default)]
        missing: String,
        /// "ask": the person has to allow the widget its data first; "refused": the kernel
        /// did not give it; empty: nothing stands in the way
        #[serde(default)]
        access: String,
    },
}

/// A per-user location for Unix sockets. Darwin has a shorter socket-path
/// limit than Linux, so use the OS-provided private temp directory there.
pub fn runtime_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return Some(std::path::PathBuf::from(dir).join("vynkor-desktop"));
    }
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt, os::unix::fs::MetadataExt};
        let mut buf = vec![0u8; 1024];
        // confstr returns the byte count including the terminating NUL.
        let len = unsafe {
            libc::confstr(
                libc::_CS_DARWIN_USER_TEMP_DIR,
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if len <= 1 || len > buf.len() {
            return None;
        }
        buf.truncate(len - 1);
        let dir = std::path::PathBuf::from(OsString::from_vec(buf));
        let meta = std::fs::metadata(&dir).ok()?;
        (meta.is_dir() && meta.uid() == effective_uid() && meta.mode() & 0o022 == 0)
            .then(|| dir.join("vyn"))
    }
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(unix)]
pub fn effective_uid() -> u32 {
    // geteuid has no inputs and returns this process's effective uid.
    unsafe { libc::geteuid() }
}

pub fn default_socket() -> Option<std::path::PathBuf> {
    runtime_dir().map(|path| path.join("ctl.sock"))
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Status {
        role: String,
        health: String,
        title: String,
        body: String,
        /// push-to-talk is on
        #[serde(default)]
        listening: bool,
        /// voice loop phase, `downloading N%`, `unpacking`, or `unavailable: ...`
        #[serde(default)]
        voice: String,
    },
    Turn {
        outcome: String,
        text: String,
        goal_id: Option<String>,
        /// the chat the turn ran in (`ChatSend` only)
        #[serde(default)]
        session_id: Option<String>,
    },
    Ok {
        message: String,
    },
    /// chat history; `data` has the shape of the matching `chats` reply.
    /// `offline`: answered from the local copy because the host was unreachable
    History {
        offline: bool,
        data: serde_json::Value,
    },
    /// rows: `{id, name, status, grants[], created_at, expires_at}`;
    /// `unreadable`: entries of devices.json that could not be read
    Devices {
        rows: Vec<serde_json::Value>,
        #[serde(default)]
        unreadable: u32,
    },
    /// a pairing ticket. `link` is a secret: show it, never log or store it
    Pairing {
        ticket_id: String,
        link: String,
        expires_at: u64,
    },
    /// `state`: `waiting|paired|expired`
    PairState {
        state: String,
        device_id: Option<String>,
    },
    /// the saved window state (`null` when none)
    UiState {
        state: serde_json::Value,
    },
    Error {
        message: String,
    },
    /// the plugins of `scope`; each row is `{id, state, device_id, permissions, failure?}`
    Plugins {
        scope: String,
        rows: Vec<serde_json::Value>,
    },
    Lines {
        lines: Vec<String>,
    },
    /// `{fields: [{key, kind, title, description, required, set, value, default,
    /// options}]}`; `kind` is `text|integer|number|bool|choice|secret`, a secret has no value
    PluginSettings {
        data: serde_json::Value,
    },
    /// the settings, as `{role, hotkey, voice, onboarding, first_run, versions}`
    Settings {
        data: serde_json::Value,
    },
    /// `{here, groups: [{id, name, actions: [{name, description, mode, critical}]}]}`;
    /// not `here`: the assistant runs on another computer
    Access {
        data: serde_json::Value,
    },
    /// `{rules: [{id, name, enabled, trigger, actions, last_fired_ms, fire_count,
    /// last_error, heard?}], history?: {id, fires}}`; `heard: false`: the event of the
    /// rule is not allowed yet, so it cannot fire
    Automations {
        data: serde_json::Value,
    },
    /// `{owner: {name, about, remember}, facts: [{id, text, ts, by, session_id}]}`,
    /// newest first; `by` is `user|asked|chat`
    Memory {
        data: serde_json::Value,
    },
    /// `{today, week, month}`: each `{total, by_purpose, by_model, top_goals}`
    Spending {
        data: serde_json::Value,
    },
    /// `{title, text, check, covers, current, items: [{id, name, text, link, address, set,
    /// known, host}]}`; texts are by language, `covers` lists the settings that need no
    /// line of their own, `known`: the installed plugin can work with it
    Choices {
        data: serde_json::Value,
    },
    Models {
        models: Vec<String>,
    },
    /// `{configured, server, signed_in, email, linking: {code, url} | null,
    /// me: <the server's /api/me> | null, error}`
    Account {
        data: serde_json::Value,
    },
    /// `{state, version, percent, error, auto, can_install}`; `state` is
    /// `unknown|checking|current|available|downloading|ready|installing|failed`
    Update {
        data: serde_json::Value,
    },
    /// `{state, error}`; `state` is `off|connecting|online|failed`, or empty when
    /// a connector outside the app does this
    Relay {
        data: serde_json::Value,
    },
    /// `{devices: [{id, name, online, current, last_used_at}], server}`; `server` is
    /// `{state, size}`, null when there is none
    Cloud {
        data: serde_json::Value,
    },
    /// the store catalog; each item is
    /// `{slug, name, description, category, tags[], status, version,
    /// source_url, installed, update}` (`installed`: version, `""` for a
    /// plugin the store did not install, `null` when not installed)
    Store {
        items: Vec<serde_json::Value>,
    },
    /// the plugin asks for these permissions; install again with them in `accept`
    Consent {
        slug: String,
        permissions: Vec<String>,
    },
}

pub async fn write_msg<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    let len = u32::try_from(body.len())
        .ok()
        .filter(|n| *n <= MAX_FRAME)
        .ok_or_else(|| too_large(body.len()))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(&body).await?;
    w.flush().await
}

/// rejects frames over MAX_FRAME before reading the body
pub async fn read_msg<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> io::Result<T> {
    let len = r.read_u32().await?;
    if len > MAX_FRAME {
        return Err(too_large(len as usize));
    }
    let mut body = vec![0; len as usize];
    r.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

fn too_large(n: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("frame of {n} bytes exceeds {MAX_FRAME}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let req = Request::Say {
            text: "héllo ✓".into(),
            speak: false,
        };
        write_msg(&mut a, &req).await.unwrap();
        write_msg(&mut a, &Request::Status).await.unwrap();
        assert_eq!(read_msg::<_, Request>(&mut b).await.unwrap(), req);
        assert_eq!(
            read_msg::<_, Request>(&mut b).await.unwrap(),
            Request::Status
        );
    }

    #[tokio::test]
    async fn wire_shape_is_tagged_json() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        write_msg(&mut a, &Request::Status).await.unwrap();
        let len = b.read_u32().await.unwrap();
        let mut body = vec![0; len as usize];
        b.read_exact(&mut body).await.unwrap();
        assert_eq!(body, br#"{"op":"status"}"#);
    }

    #[test]
    fn say_speaks_unless_told_otherwise() {
        let r: Request = serde_json::from_str(r#"{"op":"say","text":"hi"}"#).unwrap();
        assert_eq!(
            r,
            Request::Say {
                text: "hi".into(),
                speak: true
            }
        );
        // an older app's status reply has no voice field
        let s: Response = serde_json::from_str(
            r#"{"kind":"status","role":"host","health":"ok","title":"t","body":""}"#,
        )
        .unwrap();
        assert!(matches!(s, Response::Status { voice, .. } if voice.is_empty()));
    }

    #[test]
    fn turn_without_session_id_still_parses() {
        let t: Response = serde_json::from_str(
            r#"{"kind":"turn","outcome":"answer","text":"hi","goal_id":null}"#,
        )
        .unwrap();
        assert!(matches!(
            t,
            Response::Turn {
                session_id: None,
                ..
            }
        ));
        let r: Request =
            serde_json::from_str(r#"{"op":"chat_send","session_id":null,"text":"x"}"#).unwrap();
        assert_eq!(
            r,
            Request::ChatSend {
                session_id: None,
                text: "x".into(),
                title: None,
            }
        );
        let r: Request =
            serde_json::from_str(r#"{"op":"resume","goal_id":"g","approve":true}"#).unwrap();
        assert!(matches!(r, Request::Resume { approve: true, .. }));
    }

    #[test]
    fn chat_cancel_wire_form() {
        assert_eq!(
            serde_json::to_string(&Request::ChatCancel).unwrap(),
            r#"{"op":"chat_cancel"}"#
        );
        let r: Request = serde_json::from_str(r#"{"op":"chat_cancel"}"#).unwrap();
        assert_eq!(r, Request::ChatCancel);
    }

    #[test]
    fn store_wire_forms() {
        let r: Request = serde_json::from_str(r#"{"op":"store_install","slug":"notes"}"#).unwrap();
        assert_eq!(
            r,
            Request::StoreInstall {
                slug: "notes".into(),
                accept: vec![]
            }
        );
        let r: Request = serde_json::from_str(r#"{"op":"store_list"}"#).unwrap();
        assert_eq!(r, Request::StoreList { refresh: false });
        assert_eq!(
            serde_json::to_string(&Response::Consent {
                slug: "notes".into(),
                permissions: vec!["PERMISSION_STORAGE".into()]
            })
            .unwrap(),
            r#"{"kind":"consent","slug":"notes","permissions":["PERMISSION_STORAGE"]}"#
        );
    }

    #[test]
    fn event_wire_shape() {
        assert_eq!(
            serde_json::to_string(&Event::Show).unwrap(),
            r#"{"event":"show"}"#
        );
        let l = Event::Levels {
            mic: 0.5,
            out: 0.25,
            bass: 1.0,
        };
        let back: Event = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back, l);
        let r: Request = serde_json::from_str(r#"{"op":"subscribe"}"#).unwrap();
        assert_eq!(r, Request::Subscribe);
    }

    #[test]
    fn plugin_requests_wire_shape() {
        let r = Request::PluginList {
            scope: "host".into(),
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"op":"plugin_list","scope":"host"}"#
        );
        let r: Request = serde_json::from_str(
            r#"{"op":"plugin_logs","scope":"local","id":"agent","lines":200}"#,
        )
        .unwrap();
        assert_eq!(
            r,
            Request::PluginLogs {
                scope: "local".into(),
                id: "agent".into(),
                lines: 200
            }
        );
        let r: Request = serde_json::from_str(
            r#"{"op":"plugin_control","scope":"host","id":"chats","action":"restart"}"#,
        )
        .unwrap();
        assert_eq!(
            r,
            Request::PluginControl {
                scope: "host".into(),
                id: "chats".into(),
                action: "restart".into()
            }
        );
        let s = Response::Lines {
            lines: vec!["x".into()],
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"kind":"lines","lines":["x"]}"#
        );
    }

    #[test]
    fn old_request_still_parses() {
        let r: Request = serde_json::from_str(r#"{"op":"ptt","start":true}"#).unwrap();
        assert_eq!(r, Request::Ptt { start: true });
        let r: Request =
            serde_json::from_str(r#"{"op":"ui_state_set","state":{"screen":"home"}}"#).unwrap();
        assert!(matches!(r, Request::UiStateSet { .. }));
    }

    #[test]
    fn device_requests_roundtrip() {
        let reqs = [
            Request::DeviceList,
            Request::DeviceGrants {
                id: "dev-1".into(),
                preset: Some("owner".into()),
                add: vec![],
                remove: vec!["plugins.control".into()],
            },
            Request::DeviceRevoke { id: "d".into() },
            Request::DeviceRemove { id: "d".into() },
            Request::PairStart {
                name: "phone".into(),
                preset: "user".into(),
            },
            Request::PairStatus {
                ticket_id: "t".into(),
            },
            Request::Reconnect,
        ];
        for r in reqs {
            let back: Request = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            assert_eq!(back, r);
        }
        let g: Request = serde_json::from_str(r#"{"op":"device_grants","id":"d"}"#).unwrap();
        assert!(
            matches!(g, Request::DeviceGrants { preset: None, add, remove, .. } if add.is_empty() && remove.is_empty())
        );
        assert_eq!(
            serde_json::to_string(&Request::Reconnect).unwrap(),
            r#"{"op":"reconnect"}"#
        );
    }

    #[test]
    fn state_event_carries_host_and_diagnosis() {
        let ev = Event::State {
            role: "client".into(),
            health: "down".into(),
            title: "Host unreachable".into(),
            body: String::new(),
            listening: false,
            voice: String::new(),
            last_reply: String::new(),
            host: "100.64.0.2:7777".into(),
            diagnosis: "Cannot connect".into(),
            first_run: true,
            onboarding: "ai".into(),
        };
        let back: Event = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(back, ev);
        // an older app's state has neither field
        let old: Event = serde_json::from_str(
            r#"{"event":"state","role":"host","health":"ok","title":"t","body":"","listening":false,"voice":"","last_reply":""}"#,
        )
        .unwrap();
        assert!(
            matches!(old, Event::State { host, diagnosis, .. } if host.is_empty() && diagnosis.is_empty())
        );
    }

    #[test]
    fn device_responses_roundtrip() {
        let rs = [
            Response::Devices {
                rows: vec![serde_json::json!({"id":"d","grants":["plugins.view"]})],
                unreadable: 1,
            },
            Response::Pairing {
                ticket_id: "t".into(),
                link: "vynkor://pair?x".into(),
                expires_at: 9,
            },
            Response::PairState {
                state: "paired".into(),
                device_id: None,
            },
        ];
        for r in rs {
            let back: Response = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            assert_eq!(back, r);
        }
    }

    #[tokio::test]
    async fn oversized_frame_rejected() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&(MAX_FRAME + 1).to_be_bytes()).await.unwrap();
        // no body follows: a reader that trusted the length would hit eof, not InvalidData
        drop(a);
        let err = read_msg::<_, Request>(&mut b).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // a writer refuses to build one too
        let big = Request::Say {
            text: "x".repeat(MAX_FRAME as usize),
            speak: true,
        };
        let err = write_msg(&mut tokio::io::sink(), &big).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
