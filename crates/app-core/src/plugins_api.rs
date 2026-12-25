//! the kernel's plugin HTTP API as the Plugins screen needs it: this computer's
//! kernel (short-lived admin token minted from `jwt_secret`) and, in the client
//! role, the host's (the bridge token; what it may do is this device's grants on the host).

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use async_trait::async_trait;
use serde::Deserialize;
use vynkor::utils::config::effective_tls_cert_path;
use vynkor::utils::config::TransportConfig;

use crate::config::{AppRole, LoadedConfig};

/// the newest log lines the screen asks for
pub const LOG_LINES: u32 = 200;
const TIMEOUT: Duration = Duration::from_secs(10);
/// a local admin token lives this long and is never stored
const LOCAL_TOKEN_TTL_SECS: u64 = 60;
const DEVICE_NAME: &str = "vynkor-desktop";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Local,
    Host,
}

impl Scope {
    pub fn parse(s: &str) -> Option<Scope> {
        match s {
            "local" => Some(Scope::Local),
            "host" => Some(Scope::Host),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Local => "local",
            Scope::Host => "host",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Start,
    Stop,
    Restart,
}

impl Control {
    pub fn parse(s: &str) -> Option<Control> {
        match s {
            "start" => Some(Control::Start),
            "stop" => Some(Control::Stop),
            "restart" => Some(Control::Restart),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Control::Start => "start",
            Control::Stop => "stop",
            Control::Restart => "restart",
        }
    }
}

/// one row of `GET /plugins`
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct PluginRow {
    #[serde(alias = "plugin_id")]
    pub id: String,
    pub state: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// why it is `failed`, or crashed before it was started again
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
}

/// a kernel before 0.1.17 sends none and calls every such plugin `stopped`
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct Failure {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Unreachable(String),
    /// 403 from the host: the device lacks this grant
    Forbidden {
        grant: &'static str,
    },
    /// the served certificate is not the pinned one
    CertChanged,
    /// a host-scope request in the host role
    NoHost,
    Http(u16, String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Unreachable(why) => write!(f, "unreachable: {why}"),
            ApiError::Forbidden { grant } => write!(
                f,
                "no permission on the host: ask its owner to run \
                 `vyn device grants <device_id> --add {grant}`"
            ),
            ApiError::CertChanged => f.write_str("host certificate changed — re-pair"),
            ApiError::NoHost => f.write_str("this computer is the host"),
            ApiError::Http(code, msg) if msg.is_empty() => write!(f, "HTTP {code}"),
            ApiError::Http(code, msg) => write!(f, "HTTP {code}: {msg}"),
        }
    }
}

impl std::error::Error for ApiError {}

/// a device the running kernel has seen since it started
#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
pub struct LiveDevice {
    pub device_id: String,
    /// `online|offline`
    pub state: String,
    /// unix milliseconds
    pub last_seen: u64,
    /// `android|linux|…|unspecified`
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// the screen's view of the API; tests and `ctl` swap it
#[async_trait]
pub trait PluginsBackend: Send + Sync {
    async fn list(&self, scope: Scope) -> Result<Vec<PluginRow>, ApiError>;
    async fn logs(&self, scope: Scope, id: &str, lines: u32) -> Result<Vec<String>, ApiError>;
    /// who is connected to the local kernel
    async fn live_devices(&self) -> Result<Vec<LiveDevice>, ApiError> {
        Err(ApiError::NoHost)
    }
    fn definitions(&self, _scope: Scope) -> Vec<vynkor::utils::config::PluginDef> {
        Vec::new()
    }
    fn catalog(&self, _scope: Scope) -> Vec<vynkor_manager::registry::RegistryEntry> {
        Vec::new()
    }
    async fn metrics(&self, _scope: Scope, _id: &str) -> Result<Vec<String>, ApiError> {
        Ok(Vec::new())
    }
    async fn control(&self, scope: Scope, id: &str, op: Control) -> Result<(), ApiError>;
}

pub struct PluginsApi {
    scope: Scope,
    base: String,
    client: reqwest::Client,
    auth: Auth,
}

enum Auth {
    None,
    Static(String),
    /// minted per request
    Mint {
        secret: String,
        audience: String,
    },
}

impl PluginsApi {
    /// `None`: nothing to reach (`Host` in the host role)
    pub fn from_config(cfg: &LoadedConfig, scope: Scope) -> anyhow::Result<Option<PluginsApi>> {
        match scope {
            Scope::Local => local(cfg).map(Some),
            Scope::Host => match cfg.desktop.role {
                AppRole::Host => Ok(None),
                AppRole::Client => host(cfg).map(Some),
            },
        }
    }

    #[cfg(test)]
    fn with(scope: Scope, base: &str, client: reqwest::Client, token: Option<&str>) -> Self {
        PluginsApi {
            scope,
            base: base.into(),
            client,
            auth: token.map_or(Auth::None, |t| Auth::Static(t.into())),
        }
    }

    pub async fn list(&self) -> Result<Vec<PluginRow>, ApiError> {
        let body = self
            .send(self.client.get(self.url("/plugins")), "plugins.view")
            .await?;
        serde_json::from_str(&body).map_err(|e| ApiError::Http(200, format!("bad reply: {e}")))
    }

    pub async fn live_devices(&self) -> Result<Vec<LiveDevice>, ApiError> {
        let body = self
            .send(self.client.get(self.url("/devices")), "devices.manage")
            .await?;
        serde_json::from_str(&body).map_err(|e| ApiError::Http(200, format!("bad reply: {e}")))
    }

    /// the newest `lines` lines
    pub async fn logs(&self, id: &str, lines: u32) -> Result<Vec<String>, ApiError> {
        check_id(id)?;
        let url = self.url(&format!("/plugins/{id}/logs?lines={lines}"));
        let body = self.send(self.client.get(url), "plugins.logs").await?;
        serde_json::from_str(&body).map_err(|e| ApiError::Http(200, format!("bad reply: {e}")))
    }

    pub async fn control(&self, id: &str, op: Control) -> Result<(), ApiError> {
        check_id(id)?;
        let url = self.url(&format!("/plugins/{id}/{}", op.as_str()));
        self.send(self.client.post(url), "plugins.control")
            .await
            .map(|_| ())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn send(
        &self,
        req: reqwest::RequestBuilder,
        grant: &'static str,
    ) -> Result<String, ApiError> {
        let req = match &self.auth {
            Auth::None => req,
            Auth::Static(t) => req.bearer_auth(t),
            Auth::Mint { secret, audience } => {
                let t = vynkor::auth::jwt::mint_device_token(
                    secret.as_bytes(),
                    DEVICE_NAME,
                    vec!["PERMISSION_KERNEL_ADMIN".into()],
                    vec![],
                    LOCAL_TOKEN_TTL_SECS,
                    audience,
                )
                .map_err(|e| ApiError::Http(0, format!("cannot mint a token: {e}")))?;
                req.bearer_auth(t)
            }
        };
        let resp = req.send().await.map_err(classify)?;
        let status = resp.status();
        let text = resp.text().await.map_err(classify)?;
        if status.is_success() {
            return Ok(text);
        }
        if status.as_u16() == 403 && self.scope == Scope::Host {
            return Err(ApiError::Forbidden { grant });
        }
        let msg = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("message")?.as_str().map(str::to_string))
            .unwrap_or_default();
        Err(ApiError::Http(status.as_u16(), msg))
    }
}

/// Kernel samples are emitted with one label, the exact plugin identifier.
fn plugin_metrics(body: &str, id: &str) -> Vec<String> {
    let label = format!("{{plugin_id=\"{id}\"}}");
    [
        ("vynkor_plugin_cpu_seconds_total", "CPU time (s)"),
        ("vynkor_plugin_memory_rss_bytes", "Resident memory (MiB)"),
        ("plugin_restarts_total", "Watchdog restarts"),
    ]
    .into_iter()
    .filter_map(|(metric, title)| {
        let sample = format!("{metric}{label}");
        let value: f64 = body.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == sample).then_some(())?;
            fields.next()?.parse().ok()
        })?;
        (value.is_finite() && value >= 0.0).then(|| {
            if metric == "vynkor_plugin_memory_rss_bytes" {
                format!("{title}: {:.1}", value / 1_048_576.0)
            } else {
                format!("{title}: {value}")
            }
        })
    })
    .collect()
}

/// ids are `[A-Za-z0-9_.-]`; anything else never goes into a url
fn check_id(id: &str) -> Result<(), ApiError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if ok && id != "." && id != ".." {
        Ok(())
    } else {
        Err(ApiError::Http(400, "bad plugin id".into()))
    }
}

/// a rejected certificate is not a dead host: a re-pair fixes it
fn classify(e: reqwest::Error) -> ApiError {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(c) = cause {
        let s = c.to_string().to_lowercase();
        if s.contains("certificate") || s.contains("unknownissuer") || s.contains("badsignature") {
            return ApiError::CertChanged;
        }
        cause = c.source();
    }
    let why = if e.is_timeout() {
        "timed out".to_string()
    } else if e.is_connect() {
        "connection failed".to_string()
    } else {
        e.without_url().to_string()
    };
    ApiError::Unreachable(why)
}

/// trusts exactly `cert` (pinning), or the system roots without one
fn build_client(cert: Option<&PathBuf>) -> anyhow::Result<reqwest::Client> {
    vynkor::utils::tls::install_crypto_provider();
    let mut b = reqwest::Client::builder().timeout(TIMEOUT);
    if let Some(path) = cert {
        let pem = std::fs::read(path)
            .with_context(|| format!("cannot read the TLS certificate {}", path.display()))?;
        b = b
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_pem(&pem)?)
            // pinned: exactly this certificate, under whatever name the host is reached
            // (the kernel's bridge does the same)
            .danger_accept_invalid_hostnames(true);
    }
    Ok(b.build()?)
}

fn local(cfg: &LoadedConfig) -> anyhow::Result<PluginsApi> {
    let k = crate::kernel::kernel_config(cfg);
    let (scheme, cert) = if k.tls {
        let cert = effective_tls_cert_path(&k)
            .ok_or_else(|| anyhow!("TLS is on but there is no certificate path"))?;
        ("https", Some(cert))
    } else {
        ("http", None)
    };
    let auth = match &k.jwt_secret {
        Some(secret) => Auth::Mint {
            secret: secret.clone(),
            audience: k.jwt_audience.clone().unwrap_or_else(|| "vynkor".into()),
        },
        None => Auth::None,
    };
    Ok(PluginsApi {
        scope: Scope::Local,
        base: format!("{scheme}://127.0.0.1:{}", k.port),
        client: build_client(cert.as_ref())?,
        auth,
    })
}

fn host(cfg: &LoadedConfig) -> anyhow::Result<PluginsApi> {
    let bridge = cfg
        .kernel
        .bridge
        .as_ref()
        .ok_or_else(|| anyhow!("the config has no bridge section"))?;
    let (url, cert) = match bridge.effective_transports().into_iter().next() {
        Some(TransportConfig::Direct { url, ca_cert_path }) => (url, ca_cert_path),
        Some(TransportConfig::Relay { .. }) => bail!("the host is reachable only through a relay"),
        None => bail!("the bridge has no host url"),
    };
    Ok(PluginsApi {
        scope: Scope::Host,
        base: http_base(&url)?,
        client: build_client(cert.as_ref())?,
        auth: bridge.token.clone().map_or(Auth::None, Auth::Static),
    })
}

/// `wss://u@h:9/ws?a=b` -> `https://h:9`
pub(crate) fn http_base(url: &str) -> anyhow::Result<String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| anyhow!("bad host url"))?;
    let scheme = match scheme {
        "ws" | "http" => "http",
        "wss" | "https" => "https",
        _ => bail!("bad host url scheme"),
    };
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if authority.is_empty() {
        bail!("bad host url");
    }
    Ok(format!("{scheme}://{authority}"))
}

/// one plugin request -> its reply; bad scopes and verbs never reach the backend
pub async fn answer(backend: &dyn PluginsBackend, req: &ipc_local::Request) -> ipc_local::Response {
    use ipc_local::{Request, Response};
    let err = |message: String| Response::Error { message };
    let scope = |s: &str| Scope::parse(s).ok_or_else(|| format!("unknown scope '{s}'"));
    match req {
        Request::PluginList { scope: s } => {
            let scope = match scope(s) {
                Ok(v) => v,
                Err(m) => return err(m),
            };
            match backend.list(scope).await {
                Ok(rows) => {
                    let definitions = backend.definitions(scope);
                    let catalog = backend.catalog(scope);
                    Response::Plugins {
                        scope: s.clone(),
                        rows: rows
                            .into_iter()
                            .filter_map(|r| {
                                let mut manifest = definitions
                                    .iter()
                                    .find(|def| def.id == r.id)
                                    .and_then(|def| read_manifest(&def.binary))
                                    .unwrap_or_else(|| serde_json::json!({}));
                                if let Some(entry) =
                                    catalog.iter().find(|e| e.id == r.id || e.slug == r.id)
                                {
                                    for (key, fallback) in
                                        [("name", &entry.name), ("description", &entry.description)]
                                    {
                                        if manifest[key].as_str().unwrap_or_default().is_empty() {
                                            manifest[key] = serde_json::json!(fallback);
                                        }
                                    }
                                }
                                let mut value = serde_json::to_value(r).ok()?;
                                value["manifest"] = manifest;
                                Some(value)
                            })
                            .collect(),
                    }
                }
                Err(e) => err(e.to_string()),
            }
        }
        Request::PluginMetrics { scope: s, id } => {
            let scope = match scope(s) {
                Ok(v) => v,
                Err(m) => return err(m),
            };
            match backend.metrics(scope, id).await {
                Ok(lines) => Response::Lines { lines },
                Err(e) => err(e.to_string()),
            }
        }
        Request::PluginLogs {
            scope: s,
            id,
            lines,
        } => {
            let scope = match scope(s) {
                Ok(v) => v,
                Err(m) => return err(m),
            };
            match backend.logs(scope, id, *lines).await {
                Ok(lines) => Response::Lines { lines },
                Err(e) => err(e.to_string()),
            }
        }
        Request::PluginControl {
            scope: s,
            id,
            action,
        } => {
            let scope = match scope(s) {
                Ok(v) => v,
                Err(m) => return err(m),
            };
            let Some(op) = Control::parse(action) else {
                return err(format!("unknown action '{action}'"));
            };
            match backend.control(scope, id, op).await {
                Ok(()) => Response::Ok {
                    message: format!("{action} sent to {id}"),
                },
                Err(e) => err(e.to_string()),
            }
        }
        _ => err("not a plugin request".into()),
    }
}

/// a plugin's files were replaced: a running one goes on with the old program, and the
/// kernel sees nothing new in its settings, so it is stopped and started here. One that
/// is off stays off. `false` = it was not running
pub async fn run_new_version(backend: &dyn PluginsBackend, id: &str) -> Result<bool, ApiError> {
    match backend.control(Scope::Local, id, Control::Stop).await {
        Ok(()) => {}
        Err(ApiError::Http(404, _)) => return Ok(false),
        Err(e) => return Err(e),
    }
    match backend.control(Scope::Local, id, Control::Start).await {
        // a reload was quicker
        Ok(()) | Err(ApiError::Http(409, _)) => Ok(true),
        Err(e) => Err(e),
    }
}

/// the real backend: one client per call, so a changed config or certificate
/// file is picked up and a token never outlives its request
pub struct KernelPlugins {
    cfg: std::sync::Arc<LoadedConfig>,
}

impl KernelPlugins {
    pub fn new(cfg: std::sync::Arc<LoadedConfig>) -> Self {
        KernelPlugins { cfg }
    }

    fn api(&self, scope: Scope) -> Result<PluginsApi, ApiError> {
        match PluginsApi::from_config(&self.cfg, scope) {
            Ok(Some(api)) => Ok(api),
            Ok(None) => Err(ApiError::NoHost),
            Err(e) => Err(ApiError::Unreachable(format!("{e:#}"))),
        }
    }
}

#[async_trait]
impl PluginsBackend for KernelPlugins {
    async fn list(&self, scope: Scope) -> Result<Vec<PluginRow>, ApiError> {
        self.api(scope)?.list().await
    }
    async fn logs(&self, scope: Scope, id: &str, lines: u32) -> Result<Vec<String>, ApiError> {
        self.api(scope)?.logs(id, lines).await
    }
    async fn live_devices(&self) -> Result<Vec<LiveDevice>, ApiError> {
        self.api(Scope::Local)?.live_devices().await
    }
    fn definitions(&self, scope: Scope) -> Vec<vynkor::utils::config::PluginDef> {
        if scope != Scope::Local {
            return Vec::new();
        }
        vynkor::utils::config::load_config(&self.cfg.path.to_string_lossy())
            .map(|config| config.plugins)
            .unwrap_or_else(|_| self.cfg.kernel.plugins.clone())
    }

    fn catalog(&self, scope: Scope) -> Vec<vynkor_manager::registry::RegistryEntry> {
        if scope != Scope::Local {
            return Vec::new();
        }
        crate::store::Store::from_config(&self.cfg)
            .map(|store| store.cached_entries())
            .unwrap_or_default()
    }

    async fn metrics(&self, scope: Scope, id: &str) -> Result<Vec<String>, ApiError> {
        check_id(id)?;
        if scope != Scope::Local {
            return Ok(Vec::new());
        }
        let api = self.api(scope)?;
        let body = api
            .send(api.client.get(api.url("/metrics")), "plugins.view")
            .await?;
        Ok(plugin_metrics(&body, id))
    }

    async fn control(&self, scope: Scope, id: &str, op: Control) -> Result<(), ApiError> {
        self.api(scope)?.control(id, op).await
    }
}

fn read_manifest(binary: &str) -> Option<serde_json::Value> {
    let path = std::path::Path::new(binary).parent()?.join("plugin.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let manifest: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let actions: Vec<_> = manifest["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|action| {
            Some(serde_json::json!({
                "name": action["name"].as_str()?,
                "description": action["description"].as_str().unwrap_or_default(),
            }))
        })
        .collect();
    Some(serde_json::json!({
        "name": manifest["name"].as_str().unwrap_or_default(),
        "description": manifest["description"].as_str().unwrap_or_default(),
        "version": manifest["version"].as_str().unwrap_or_default(),
        "actions": actions,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Stub {
        seen: Arc<Mutex<Vec<String>>>,
        deny: bool,
    }

    fn auth(h: &HeaderMap) -> String {
        h.get("authorization")
            .map_or("-".into(), |v| v.to_str().unwrap().to_string())
    }

    async fn plugins(State(s): State<Stub>, h: HeaderMap) -> Response {
        s.seen
            .lock()
            .unwrap()
            .push(format!("GET /plugins {}", auth(&h)));
        if s.deny {
            return StatusCode::FORBIDDEN.into_response();
        }
        Json(serde_json::json!([
            {"plugin_id":"agent","state":"registered","registered_at":1,
             "permissions":["PERMISSION_IPC_SEND"],"device_id":"local","last_seen":0},
            {"plugin_id":"chats","state":"failed","registered_at":0,
             "permissions":[],"device_id":"local","last_seen":0,
             "failure":{"message":"exited with code 3","exit_code":3,"at":1}}
        ]))
        .into_response()
    }

    async fn logs(
        State(s): State<Stub>,
        Path(id): Path<String>,
        Query(q): Query<HashMap<String, String>>,
        h: HeaderMap,
    ) -> Response {
        s.seen.lock().unwrap().push(format!(
            "GET /plugins/{id}/logs lines={} {}",
            q["lines"],
            auth(&h)
        ));
        if s.deny {
            return StatusCode::FORBIDDEN.into_response();
        }
        Json(vec!["one", "two"]).into_response()
    }

    async fn control(State(s): State<Stub>, Path((id, op)): Path<(String, String)>) -> Response {
        s.seen
            .lock()
            .unwrap()
            .push(format!("POST /plugins/{id}/{op}"));
        if s.deny {
            return StatusCode::FORBIDDEN.into_response();
        }
        StatusCode::ACCEPTED.into_response()
    }

    /// the stub kernel records `METHOD path ?query auth`; `deny` answers 403
    async fn stub(deny: bool) -> (String, Arc<Mutex<Vec<String>>>) {
        let st = Stub {
            seen: Arc::default(),
            deny,
        };
        let seen = st.seen.clone();
        let app = Router::new()
            .route("/plugins", get(plugins))
            .route(
                "/devices",
                get(|| async {
                    Json(serde_json::json!([
                        {"device_id":"phone","os":"android","arch":"","os_version":"",
                         "capabilities":[],"last_seen":5000,"state":"online",
                         "created":0,"expires":0}
                    ]))
                }),
            )
            .route("/plugins/{id}/logs", get(logs))
            .route("/plugins/{id}/{op}", post(control))
            .with_state(st);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (format!("http://{addr}"), seen)
    }

    fn api(scope: Scope, base: &str) -> PluginsApi {
        PluginsApi::with(scope, base, reqwest::Client::new(), Some("tok"))
    }

    #[test]
    fn metrics_only_include_exact_plugin_samples() {
        let samples = concat!(
            "vynkor_plugin_memory_rss_bytes{plugin_id=\"foo\"} 1048576\n",
            "vynkor_plugin_cpu_seconds_total{plugin_id=\"foobar\"} 42\n",
            "plugin_restarts_total{plugin_id=\"foo\"} 2\n",
            "vynkor_plugin_cpu_seconds_total{plugin_id=\"foo\"} NaN\n",
        );
        assert_eq!(
            plugin_metrics(samples, "foo"),
            ["Resident memory (MiB): 1.0", "Watchdog restarts: 2"]
        );
        assert!(plugin_metrics(samples, "fo").is_empty());
    }

    #[tokio::test]
    async fn list_parses_rows() {
        let (base, seen) = stub(false).await;
        let rows = api(Scope::Local, &base).list().await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "agent");
        assert_eq!(rows[0].state, "registered");
        assert_eq!(rows[0].permissions, ["PERMISSION_IPC_SEND"]);
        assert_eq!(rows[0].failure, None);
        let why = rows[1].failure.as_ref().unwrap();
        assert_eq!((why.exit_code, why.signal), (Some(3), None));
        assert_eq!(seen.lock().unwrap()[0], "GET /plugins Bearer tok");
    }

    #[tokio::test]
    async fn live_devices_parse() {
        let (base, _) = stub(false).await;
        let live = api(Scope::Local, &base).live_devices().await.unwrap();
        assert_eq!(live[0].device_id, "phone");
        assert_eq!(
            (live[0].state.as_str(), live[0].last_seen),
            ("online", 5000)
        );
    }

    #[tokio::test]
    async fn forbidden_maps_to_grant_hint() {
        let (base, _) = stub(true).await;
        let a = api(Scope::Host, &base);
        assert_eq!(
            a.list().await.unwrap_err(),
            ApiError::Forbidden {
                grant: "plugins.view"
            }
        );
        assert_eq!(
            a.control("agent", Control::Restart).await.unwrap_err(),
            ApiError::Forbidden {
                grant: "plugins.control"
            }
        );
        assert_eq!(
            a.logs("agent", 5).await.unwrap_err(),
            ApiError::Forbidden {
                grant: "plugins.logs"
            }
        );
        let msg = a.list().await.unwrap_err().to_string();
        assert!(msg.contains("no permission on the host"), "{msg}");
        assert!(
            msg.contains("vyn device grants <device_id> --add plugins.view"),
            "{msg}"
        );
        // a local 403 is a plain error, not a host-grant hint
        let local = api(Scope::Local, &base).list().await.unwrap_err();
        assert_eq!(local, ApiError::Http(403, String::new()));
    }

    #[tokio::test]
    async fn logs_requests_last_200() {
        let (base, seen) = stub(false).await;
        let lines = api(Scope::Local, &base)
            .logs("agent", LOG_LINES)
            .await
            .unwrap();
        assert_eq!(lines, ["one", "two"]);
        assert_eq!(
            seen.lock().unwrap()[0],
            "GET /plugins/agent/logs lines=200 Bearer tok"
        );
    }

    /// what the kernel answers to stop and to start
    struct Kernel(Mutex<Vec<&'static str>>, Option<u16>, Option<u16>);

    #[async_trait]
    impl PluginsBackend for Kernel {
        async fn list(&self, _: Scope) -> Result<Vec<PluginRow>, ApiError> {
            Ok(Vec::new())
        }
        async fn logs(&self, _: Scope, _: &str, _: u32) -> Result<Vec<String>, ApiError> {
            Ok(Vec::new())
        }
        async fn control(&self, _: Scope, _: &str, op: Control) -> Result<(), ApiError> {
            self.0.lock().unwrap().push(op.as_str());
            let refusal = if op == Control::Stop { self.1 } else { self.2 };
            refusal.map_or(Ok(()), |code| Err(ApiError::Http(code, String::new())))
        }
    }

    #[tokio::test]
    async fn a_new_version_replaces_the_running_one() {
        let run = |stop, start| async move {
            let k = Kernel(Mutex::default(), stop, start);
            let r = run_new_version(&k, "media").await.map_err(|_| ());
            (r, k.0.into_inner().unwrap())
        };
        assert_eq!(run(None, None).await, (Ok(true), vec!["stop", "start"]));
        // off stays off
        assert_eq!(run(Some(404), None).await, (Ok(false), vec!["stop"]));
        // a reload started it first
        assert_eq!(run(None, Some(409)).await.0, Ok(true));
        assert_eq!(run(None, Some(422)).await.0, Err(()));
    }

    #[tokio::test]
    async fn control_posts_the_op_and_rejects_odd_ids() {
        let (base, seen) = stub(false).await;
        let a = api(Scope::Local, &base);
        a.control("chats", Control::Restart).await.unwrap();
        assert_eq!(seen.lock().unwrap()[0], "POST /plugins/chats/restart");
        assert!(matches!(
            a.control("../x", Control::Stop).await,
            Err(ApiError::Http(400, _))
        ));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn unreachable_is_classified() {
        // a port nobody listens on
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let e = api(Scope::Host, &base).list().await.unwrap_err();
        assert!(matches!(e, ApiError::Unreachable(_)), "{e:?}");
    }

    async fn tls_stub(cert_pem: &str, key_pem: &str) -> String {
        vynkor::utils::tls::install_crypto_provider();
        let cfg = axum_server::tls_rustls::RustlsConfig::from_pem(
            cert_pem.as_bytes().to_vec(),
            key_pem.as_bytes().to_vec(),
        )
        .await
        .unwrap();
        let app = Router::new().route("/plugins", get(|| async { Json(Vec::<String>::new()) }));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let addr: SocketAddr = l.local_addr().unwrap();
        tokio::spawn(async move {
            axum_server::from_tcp_rustls(l, cfg)
                .unwrap()
                .serve(app.into_make_service())
                .await
                .unwrap()
        });
        format!("https://{addr}")
    }

    fn self_signed() -> (String, String) {
        let k = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        (k.cert.pem(), k.signing_key.serialize_pem())
    }

    #[tokio::test]
    async fn cert_mismatch_is_cert_changed() {
        let (served, key) = self_signed();
        let (pinned, _) = self_signed();
        let base = tls_stub(&served, &key).await;
        let dir = tempfile::tempdir().unwrap();

        let pin = dir.path().join("pinned.pem");
        std::fs::write(&pin, &pinned).unwrap();
        let a = PluginsApi::with(Scope::Host, &base, build_client(Some(&pin)).unwrap(), None);
        assert_eq!(a.list().await.unwrap_err(), ApiError::CertChanged);
        assert_eq!(
            ApiError::CertChanged.to_string(),
            "host certificate changed — re-pair"
        );

        // the right certificate works
        let ok = dir.path().join("served.pem");
        std::fs::write(&ok, &served).unwrap();
        let a = PluginsApi::with(Scope::Host, &base, build_client(Some(&ok)).unwrap(), None);
        assert!(a.list().await.unwrap().is_empty());
    }

    fn cfg(role: &str, extra: &str) -> LoadedConfig {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.yaml");
        std::fs::write(
            &p,
            format!("role: {role}\nport: 8123\ntls: false\n{extra}desktop:\n  role: {role}\n"),
        )
        .unwrap();
        crate::config::load(&p).unwrap()
    }

    #[test]
    fn host_scope_absent_in_host_role() {
        let c = cfg("host", "");
        assert!(PluginsApi::from_config(&c, Scope::Host).unwrap().is_none());
        let local = PluginsApi::from_config(&c, Scope::Local).unwrap().unwrap();
        assert_eq!(local.base, "http://127.0.0.1:8123");
    }

    #[test]
    fn host_scope_in_client_role_uses_the_bridge() {
        let c = cfg(
            "client",
            "bridge:\n  host_url: wss://u@10.0.0.5:8443/ws?x=1\n  token: t\n  mirror: []\n",
        );
        let h = PluginsApi::from_config(&c, Scope::Host).unwrap().unwrap();
        assert_eq!(h.base, "https://10.0.0.5:8443");
        assert!(matches!(h.auth, Auth::Static(ref t) if t == "t"));
    }

    #[test]
    fn http_base_forms() {
        assert_eq!(http_base("ws://h:1/ws").unwrap(), "http://h:1");
        assert_eq!(http_base("https://h:2").unwrap(), "https://h:2");
        assert!(http_base("ftp://h").is_err());
        assert!(http_base("nonsense").is_err());
    }
}
