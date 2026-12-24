//! Vynkor Relay: a phone reaches this computer from any network without an open
//! port. Both sides connect out to `relay.vynkor.win`, which passes the bytes on.
//!
//! What it passes is a second TLS connection that ends here, with a certificate
//! the phone knows from the pairing link: the relay sees when and how much, not
//! what. Inside it only two requests are served, the exchange of a pairing ticket
//! and the kernel's web socket, and the kernel checks each as if it came over the
//! local network.
//!
//! The route is the SHA-256 of a key that stays in `<data>/desktop/relay/`. The
//! relay lets a route in with a pass that Vynkor Cloud gives to any account.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tracing::{debug, info, warn};
use vynkor::utils::config::Config;

use crate::account::Account;

/// a packet of the relay: the phone's id, then its bytes
const ID: usize = 36;
const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_CONTROL: usize = 48 * 1024;
const MAX_PHONES: usize = 16;
/// frames of one phone waiting for us; more means that it does not keep to the protocol
const BACKLOG: usize = 256;
/// the second TLS connection; a phone that shows its token to the relay is refused
const PRIVATE: &str = "vynkor.tls.v1";
const MAX_HEAD: usize = 16 * 1024;
const MAX_TICKET: usize = 8 * 1024;
const PING: Duration = Duration::from_secs(25);
const SILENCE: Duration = Duration::from_secs(75);
const STEP: Duration = Duration::from_secs(10);
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// a pass is renewed this long before it ends, when nobody is connected
const RENEW: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Off,
    Connecting,
    Online,
    /// in words for the window; still trying
    Failed(String),
}

impl State {
    pub fn view(&self) -> Value {
        let (state, error) = match self {
            State::Off => ("off", ""),
            State::Connecting => ("connecting", ""),
            State::Online => ("online", ""),
            State::Failed(e) => ("failed", e.as_str()),
        };
        json!({ "state": state, "error": error })
    }
}

/// leave to connect as one route, from Vynkor Cloud
#[derive(Debug, Clone, Deserialize)]
pub struct Pass {
    pub pass: String,
    pub expires_at: i64,
    /// the relay's address, `wss://…`
    pub url: String,
}

pub struct Relay {
    dir: PathBuf,
    account: Account,
    kernel: Kernel,
    state: watch::Sender<State>,
    /// turned on or off
    changed: Notify,
}

impl Relay {
    pub fn new(kcfg: &Config) -> Relay {
        let desktop = kcfg.data_dir.join("desktop");
        Relay {
            dir: desktop.join("relay"),
            account: Account::new(&desktop),
            kernel: Kernel::new(kcfg),
            state: watch::channel(State::Off).0,
            changed: Notify::new(),
        }
    }

    pub fn is_on(&self) -> bool {
        self.dir.join("on").is_file()
    }

    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// Turns it on, waits for the connection and returns the public address.
    /// Blocks: call it off the reactor, inside the runtime.
    pub fn turn_on(&self) -> Result<String, String> {
        if !self.account.is_signed_in() {
            return Err(SIGN_IN.into());
        }
        let keys = Keys::open(&self.dir)?;
        if !self.is_on() {
            private_file(&self.dir.join("on"), b"")?;
        }
        if self.state() != State::Online {
            self.state.send_replace(State::Connecting);
            self.changed.notify_one();
        }
        let mut state = self.state.subscribe();
        let settled = async {
            let done = state.wait_for(|s| matches!(s, State::Online | State::Failed(_)));
            done.await.map(|s| s.clone())
        };
        let settled = tokio::runtime::Handle::current()
            .block_on(async { tokio::time::timeout(Duration::from_secs(20), settled).await });
        match settled {
            Ok(Ok(State::Online)) => self.public_url(&keys),
            Ok(Ok(State::Failed(e))) => Err(e),
            _ => Err(UNREACHABLE.into()),
        }
    }

    pub fn turn_off(&self) -> Result<(), String> {
        match std::fs::remove_file(self.dir.join("on")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
        // the answer to the window must not still say "online"
        self.state.send_replace(State::Off);
        self.changed.notify_one();
        Ok(())
    }

    /// what the phone pins
    pub fn certificate(&self) -> Result<String, String> {
        Ok(Keys::open(&self.dir)?.cert)
    }

    fn public_url(&self, keys: &Keys) -> Result<String, String> {
        let base = std::fs::read_to_string(self.dir.join("url")).map_err(|e| e.to_string())?;
        Ok(format!("{}/r/{}/ws", base.trim(), keys.route()))
    }

    /// keeps the connection while it is on; runs as long as the app
    pub async fn run(self: Arc<Self>) {
        let mut pass: Option<Pass> = None;
        let mut delay = RETRY_MIN;
        loop {
            if !self.is_on() {
                self.state.send_replace(State::Off);
                self.changed.notified().await;
                delay = RETRY_MIN;
                continue;
            }
            match self.connect(&mut pass).await {
                Ok((ws, tls, kernel, until)) => {
                    info!("relay connected");
                    self.state.send_replace(State::Online);
                    let since = tokio::time::Instant::now();
                    let leave = || !self.is_on() || !self.account.is_signed_in();
                    let serving = serve(ws, tls, kernel, until, &leave);
                    tokio::pin!(serving);
                    loop {
                        tokio::select! {
                            _ = &mut serving => break,
                            // may also be the call that turned it on
                            _ = self.changed.notified() => if !self.is_on() { break },
                        }
                    }
                    // one that never lasts is not asked for every second
                    if since.elapsed() > RETRY_MAX {
                        delay = RETRY_MIN;
                    }
                    info!("relay disconnected");
                    self.state.send_replace(if self.is_on() {
                        State::Connecting
                    } else {
                        State::Off
                    });
                }
                Err(e) => {
                    if self.state() != State::Failed(e.clone()) {
                        warn!(error = %e, "relay");
                    }
                    if self.is_on() {
                        self.state.send_replace(State::Failed(e));
                    }
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = self.changed.notified() => {}
            }
            delay = (delay * 2).min(RETRY_MAX);
        }
    }

    async fn connect(
        &self,
        pass: &mut Option<Pass>,
    ) -> Result<(impl Socket, tokio_rustls::TlsAcceptor, Kernel, i64), String> {
        let keys = Keys::open(&self.dir)?;
        let tls = keys.acceptor()?;
        if pass.as_ref().is_none_or(|p| p.expires_at - RENEW <= now()) {
            let fresh = self.account.relay_pass(&keys.route()).await?;
            if !allowed(&fresh.url) {
                return Err("The Vynkor server named a relay without encryption".into());
            }
            private_file(&self.dir.join("url"), fresh.url.as_bytes())?;
            *pass = Some(fresh);
        }
        let Some(p) = pass.as_ref() else {
            return Err(UNREACHABLE.into());
        };
        let bad = |e: &dyn std::fmt::Display| {
            debug!(%e, "relay connect");
            UNREACHABLE.to_string()
        };
        let mut request = format!("{}/r/{}/host", p.url, keys.route())
            .into_client_request()
            .map_err(|e| bad(&e))?;
        for (name, value) in [
            ("authorization", format!("Bearer {}", keys.secret)),
            ("x-vynkor-pass", p.pass.clone()),
        ] {
            let mut value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&value)
                .map_err(|e| bad(&e))?;
            value.set_sensitive(true);
            request.headers_mut().insert(name, value);
        }
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME + ID))
            .max_frame_size(Some(MAX_FRAME + ID));
        let until = p.expires_at - RENEW;
        let opened = tokio_tungstenite::connect_async_with_config(request, Some(limits), true);
        match tokio::time::timeout(STEP, opened).await {
            Ok(Ok((ws, _))) => {
                let kernel = Kernel {
                    public: self.public_url(&keys)?,
                    relay_cert: keys.cert,
                    ..self.kernel.clone()
                };
                Ok((ws, tls, kernel, until))
            }
            Ok(Err(WsError::Http(r))) => {
                *pass = None;
                Err(match r.status().as_u16() {
                    // another copy of this data folder, or our last connection not gone yet
                    409 => "Relay is already in use with this computer's key".into(),
                    code => format!("Vynkor Relay refused the connection ({code})"),
                })
            }
            Ok(Err(e)) => Err(bad(&e)),
            Err(e) => Err(bad(&e)),
        }
    }
}

const SIGN_IN: &str = "Sign in to Vynkor in Settings → Account to use Relay.";
const UNREACHABLE: &str = "Vynkor Relay is not reachable. Check the internet and try again.";

/// encrypted, except for a test on this machine
fn allowed(url: &str) -> bool {
    url.starts_with("wss://") || (cfg!(debug_assertions) && url.starts_with("ws://127.0.0.1:"))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ---- keys

struct Keys {
    secret: String,
    cert: String,
    key: String,
}

impl Keys {
    /// reads them, or makes them the first time. New ones mean pairing again, so
    /// a file that is there and cannot be read is an error.
    fn open(dir: &Path) -> Result<Keys, String> {
        // two callers at once must not make two sets
        static MAKING: Mutex<()> = Mutex::new(());
        let _one = MAKING.lock().unwrap_or_else(|e| e.into_inner());
        let file = dir.join("keys.json");
        #[derive(Serialize, Deserialize)]
        struct Saved {
            route_key: String,
            cert_pem: String,
            key_pem: String,
        }
        let saved = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice::<Saved>(&b)
                .map_err(|_| format!("{} is damaged", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut random = [0u8; 32];
                SystemRandom::new()
                    .fill(&mut random)
                    .map_err(|_| "no random numbers from the system")?;
                let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                    .map_err(|e| e.to_string())?;
                let new = Saved {
                    route_key: hex(&random),
                    cert_pem: made.cert.pem(),
                    key_pem: made.signing_key.serialize_pem(),
                };
                let bytes = serde_json::to_vec(&new).map_err(|e| e.to_string())?;
                private_file(&file, &bytes)?;
                new
            }
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        Ok(Keys {
            secret: saved.route_key,
            cert: saved.cert_pem,
            key: saved.key_pem,
        })
    }

    fn route(&self) -> String {
        hex(digest::digest(&digest::SHA256, self.secret.as_bytes()).as_ref())
    }

    fn acceptor(&self) -> Result<tokio_rustls::TlsAcceptor, String> {
        let bad = |e: &dyn std::fmt::Display| format!("the relay certificate: {e}");
        let cert = CertificateDer::from_pem_slice(self.cert.as_bytes()).map_err(|e| bad(&e))?;
        let key = PrivateKeyDer::from_pem_slice(self.key.as_bytes()).map_err(|e| bad(&e))?;
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| bad(&e))?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(|e| bad(&e))?;
        Ok(Arc::new(config).into())
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    vynkor::utils::tls::install_crypto_provider();
    rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .expect("installed the line before")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// whole or not at all, and nobody else's to read
fn private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let part = path.with_extension("part");
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&part)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&part, path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

// ---- the relay's protocol

#[derive(Debug, Default, Serialize, Deserialize)]
struct Control {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(default, skip_serializing)]
    jwt: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    status: u16,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

fn control(kind: &str, id: &str, status: u16) -> Message {
    let c = Control {
        kind: kind.into(),
        id: id.into(),
        status,
        ..Control::default()
    };
    Message::text(serde_json::to_string(&c).unwrap_or_default())
}

trait Socket: Stream<Item = Result<Message, WsError>> + Sink<Message, Error = WsError> + Unpin {}
impl<T> Socket for T where
    T: Stream<Item = Result<Message, WsError>> + Sink<Message, Error = WsError> + Unpin
{
}

struct Phone {
    frames: mpsc::Sender<Vec<u8>>,
    ready: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

/// ends the phone's task with its entry
impl Drop for Phone {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// answers phones until the connection ends, `leave` says so, or after `until`
/// (unix seconds) when no phone is connected
async fn serve(
    ws: impl Socket,
    tls: tokio_rustls::TlsAcceptor,
    kernel: Kernel,
    until: i64,
    leave: &(dyn Fn() -> bool + Sync),
) {
    let (mut sink, mut stream) = ws.split();
    let (out, mut outbox) = mpsc::channel::<Message>(32);
    let write = async {
        while let Some(m) = outbox.recv().await {
            if !matches!(tokio::time::timeout(STEP, sink.send(m)).await, Ok(Ok(()))) {
                return;
            }
        }
    };
    let read = async {
        let mut phones: HashMap<String, Phone> = HashMap::new();
        let mut ping = tokio::time::interval(PING);
        let mut heard = tokio::time::Instant::now();
        loop {
            let message = tokio::select! {
                m = stream.next() => match m {
                    Some(Ok(m)) => m,
                    _ => return,
                },
                _ = ping.tick() => {
                    phones.retain(|_, p| !p.task.is_finished());
                    let renew = phones.is_empty() && now() >= until;
                    if heard.elapsed() > SILENCE || renew || leave() {
                        return;
                    }
                    if out.send(Message::Ping(Default::default())).await.is_err() {
                        return;
                    }
                    continue;
                }
            };
            heard = tokio::time::Instant::now();
            match message {
                Message::Binary(b) if b.len() >= ID => {
                    let Ok(id) = std::str::from_utf8(&b[..ID]) else {
                        continue;
                    };
                    let kept = match phones.get(id) {
                        Some(p) => p.frames.try_send(b[ID..].to_vec()).is_ok(),
                        None => continue,
                    };
                    if !kept {
                        let id = id.to_string();
                        phones.remove(&id);
                        if out.send(control("close", &id, 0)).await.is_err() {
                            return;
                        }
                    }
                }
                Message::Text(t) if t.len() <= MAX_CONTROL => {
                    let Ok(c) = serde_json::from_str::<Control>(&t) else {
                        continue;
                    };
                    if c.id.len() != ID {
                        continue;
                    }
                    match c.kind.as_str() {
                        "open" => {
                            phones.retain(|_, p| !p.task.is_finished());
                            let status = if c.jwt != PRIVATE {
                                403
                            } else if phones.len() >= MAX_PHONES || phones.contains_key(&c.id) {
                                429
                            } else {
                                101
                            };
                            if status == 101 {
                                let p = phone(c.id.clone(), out.clone(), &tls, &kernel);
                                phones.insert(c.id.clone(), p);
                            }
                            if out.send(control("result", &c.id, status)).await.is_err() {
                                return;
                            }
                        }
                        // a ticket in the open: only the private way is served
                        "consume" => {
                            if out.send(control("result", &c.id, 403)).await.is_err() {
                                return;
                            }
                        }
                        "ready" => {
                            if let Some(r) = phones.get_mut(&c.id).and_then(|p| p.ready.take()) {
                                let _ = r.send(());
                            }
                        }
                        "close" => {
                            phones.remove(&c.id);
                        }
                        _ => {}
                    }
                }
                Message::Close(_) => return,
                _ => {}
            }
        }
    };
    tokio::select! {
        _ = write => {}
        _ = read => {}
    }
}

/// one phone: its frames are the bytes of a TLS connection that ends in `session`
fn phone(
    id: String,
    out: mpsc::Sender<Message>,
    tls: &tokio_rustls::TlsAcceptor,
    kernel: &Kernel,
) -> Phone {
    let (frames, mut inbox) = mpsc::channel::<Vec<u8>>(BACKLOG);
    let (ready, opened) = oneshot::channel();
    let (tls, kernel) = (tls.clone(), kernel.clone());
    let task = tokio::spawn(async move {
        if !matches!(tokio::time::timeout(STEP, opened).await, Ok(Ok(()))) {
            return;
        }
        let (near, far) = tokio::io::duplex(128 * 1024);
        let (mut from_us, mut to_us) = tokio::io::split(far);
        let receive = async {
            while let Some(frame) = inbox.recv().await {
                if to_us.write_all(&frame).await.is_err() {
                    return;
                }
            }
        };
        let send = async {
            let mut packet = vec![0u8; ID + 16 * 1024];
            packet[..ID].copy_from_slice(id.as_bytes());
            while let Ok(n) = from_us.read(&mut packet[ID..]).await {
                let frame = Message::binary(packet[..ID + n].to_vec());
                if n == 0 || out.send(frame).await.is_err() {
                    return;
                }
            }
        };
        let session = async {
            if let Ok(Ok(stream)) = tokio::time::timeout(STEP, tls.accept(near)).await {
                if let Err(e) = session(stream, &kernel).await {
                    debug!(error = %e, "relay session");
                }
            }
            // dropping our end lets `send` finish what is still in the pipe
            std::future::pending::<()>().await
        };
        tokio::select! {
            // ends when the phone is gone
            _ = receive => {}
            _ = send => {}
            _ = session => {}
        }
        let _ = out.send(control("close", &id, 0)).await;
    });
    Phone {
        frames,
        ready: Some(ready),
        task,
    }
}

// ---- inside the private connection

/// one HTTP request: a ticket, or the web socket until either side ends it
async fn session<S>(mut phone: S, kernel: &Kernel) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let read = tokio::time::timeout(STEP, Head::read(&mut phone, true));
    let head = read.await.map_err(std::io::Error::from)??;
    match (head.method.as_str(), head.path.as_str()) {
        ("POST", "/devices/consume") => {
            let length = head
                .header("content-length")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|n| *n <= MAX_TICKET && *n >= head.rest.len());
            let Some(length) = length else {
                return answer(&mut phone, 400, b"").await;
            };
            let mut body = head.rest.clone();
            let have = body.len();
            body.resize(length, 0);
            let rest = phone.read_exact(&mut body[have..]);
            tokio::time::timeout(STEP, rest).await??;
            let (status, body) = tokio::time::timeout(STEP, kernel.consume(&body))
                .await
                .unwrap_or(Err(std::io::ErrorKind::TimedOut.into()))
                .unwrap_or((502, vec![]));
            answer(&mut phone, status, &body).await
        }
        ("GET", "/ws") => {
            let protocol = head.header("sec-websocket-protocol").unwrap_or_default();
            let token = protocol.split(',').map(str::trim).collect::<Vec<_>>();
            if token.len() != 2 || token[0] != "vynkor" || token[1].split('.').count() != 3 {
                return answer(&mut phone, 401, b"").await;
            }
            let Some(key) = head.header("sec-websocket-key") else {
                return answer(&mut phone, 400, b"").await;
            };
            let request = format!(
                "GET /ws HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\
                 Sec-WebSocket-Protocol: vynkor, {}\r\n\r\n",
                token[1]
            );
            let opened = async {
                let mut up = kernel.connect().await?;
                up.write_all(request.as_bytes()).await?;
                up.flush().await?;
                let reply = Head::read(&mut up, false).await?;
                Ok::<_, std::io::Error>((up, reply))
            };
            let (mut up, reply) = match tokio::time::timeout(STEP, opened).await {
                Ok(Ok(x)) => x,
                _ => return answer(&mut phone, 502, b"").await,
            };
            // only an open web socket gets a free pipe: after a refusal the same
            // connection would take any other request to the kernel
            if reply.status != 101 {
                let status = match reply.status {
                    s @ (401 | 403 | 429) => s,
                    _ => 502,
                };
                return answer(&mut phone, status, b"").await;
            }
            phone.write_all(&reply.raw).await?;
            phone.write_all(&reply.rest).await?;
            phone.flush().await?;
            up.write_all(&head.rest).await?;
            up.flush().await?;
            tokio::io::copy_bidirectional(&mut phone, &mut up)
                .await
                .map(drop)
        }
        _ => answer(&mut phone, 404, b"").await,
    }
}

async fn answer<S: AsyncWrite + Unpin>(
    to: &mut S,
    status: u16,
    body: &[u8],
) -> std::io::Result<()> {
    // the phone looks for exactly this spelling of the length
    let head = format!(
        "HTTP/1.1 {status} \r\nContent-Type: application/json\r\nCache-Control: no-store\r\n\
         Connection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    to.write_all(head.as_bytes()).await?;
    to.write_all(body).await?;
    to.shutdown().await
}

/// the start of a request or a reply, and the bytes that came after it
#[derive(Default)]
struct Head {
    method: String,
    path: String,
    status: u16,
    headers: Vec<(String, String)>,
    raw: Vec<u8>,
    rest: Vec<u8>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        let mut same = self.headers.iter().filter(|(n, _)| n == name);
        let first = same.next()?;
        // twice is one of the ways to be read differently by two servers
        same.next().is_none().then_some(first.1.as_str())
    }

    async fn read<S: AsyncRead + Unpin>(from: &mut S, request: bool) -> std::io::Result<Head> {
        let bad = || std::io::Error::from(std::io::ErrorKind::InvalidData);
        let mut raw = Vec::new();
        let mut part = [0u8; 4096];
        loop {
            let n = from.read(&mut part).await?;
            if n == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            raw.extend_from_slice(&part[..n]);
            let mut slots = [httparse::EMPTY_HEADER; 48];
            let mut head = Head::default();
            let (parsed, headers) = if request {
                let mut r = httparse::Request::new(&mut slots);
                let parsed = r.parse(&raw).map_err(|_| bad())?;
                head.method = r.method.unwrap_or_default().to_string();
                head.path = r.path.unwrap_or_default().to_string();
                (parsed, r.headers)
            } else {
                let mut r = httparse::Response::new(&mut slots);
                let parsed = r.parse(&raw).map_err(|_| bad())?;
                head.status = r.code.unwrap_or_default();
                (parsed, r.headers)
            };
            if let httparse::Status::Complete(end) = parsed {
                for h in headers.iter() {
                    let value = std::str::from_utf8(h.value).map_err(|_| bad())?;
                    head.headers
                        .push((h.name.to_ascii_lowercase(), value.trim().to_string()));
                }
                head.rest = raw.split_off(end);
                head.raw = raw;
                return Ok(head);
            }
            if raw.len() > MAX_HEAD {
                return Err(bad());
            }
        }
    }
}

// ---- the kernel next door

trait Wire: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Wire for T {}

#[derive(Clone)]
struct Kernel {
    address: SocketAddr,
    /// set when it serves TLS
    cert: Option<PathBuf>,
    /// where the phone finds us, and what it pins there
    public: String,
    relay_cert: String,
}

impl Kernel {
    fn new(kcfg: &Config) -> Kernel {
        let bound = kcfg.bind.as_deref().and_then(|b| b.parse::<IpAddr>().ok());
        let ip = match bound {
            Some(IpAddr::V6(ip)) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            Some(ip) if !ip.is_unspecified() => ip,
            _ => Ipv4Addr::LOCALHOST.into(),
        };
        Kernel {
            address: SocketAddr::new(ip, kcfg.port),
            cert: vynkor::utils::config::effective_tls_cert_path(kcfg),
            public: String::new(),
            relay_cert: String::new(),
        }
    }

    async fn connect(&self) -> std::io::Result<Box<dyn Wire>> {
        let tcp = tokio::net::TcpStream::connect(self.address).await?;
        tcp.set_nodelay(true)?;
        let Some(path) = &self.cert else {
            return Ok(Box::new(tcp));
        };
        // read each time: the kernel makes it at its first start
        let pem = tokio::fs::read(path).await?;
        let other = std::io::Error::other::<String>;
        let cert = CertificateDer::from_pem_slice(&pem).map_err(|e| other(e.to_string()))?;
        let config = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| other(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(cert)))
            .with_no_client_auth();
        let name = ServerName::from(self.address.ip());
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config));
        Ok(Box::new(tls.connect(name, tcp).await?))
    }

    /// trades a ticket; the kernel's reply names its address in the local network,
    /// which must become the one the phone came by
    async fn consume(&self, ticket: &[u8]) -> std::io::Result<(u16, Vec<u8>)> {
        let mut up = self.connect().await?;
        let request = format!(
            "POST /devices/consume HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            ticket.len()
        );
        up.write_all(request.as_bytes()).await?;
        up.write_all(ticket).await?;
        up.flush().await?;
        let head = Head::read(&mut up, false).await?;
        if head.status != 200 {
            let known = [400, 401, 403, 404, 409, 410, 422, 429, 500, 503];
            let status = if known.contains(&head.status) {
                head.status
            } else {
                502
            };
            return Ok((status, vec![]));
        }
        let bad = || std::io::Error::from(std::io::ErrorKind::InvalidData);
        let length = head
            .header("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n <= MAX_CONTROL && *n >= head.rest.len())
            .ok_or_else(bad)?;
        let mut body = head.rest;
        let have = body.len();
        body.resize(length, 0);
        up.read_exact(&mut body[have..]).await?;
        let mut reply: serde_json::Map<String, Value> =
            serde_json::from_slice(&body).map_err(|_| bad())?;
        reply.insert("host_url".into(), self.public.as_str().into());
        reply.insert("cert_pem".into(), self.relay_cert.as_str().into());
        Ok((200, serde_json::to_vec(&reply)?))
    }
}

/// trust is this very certificate, whatever name and dates it carries
#[derive(Debug)]
struct Pinned(CertificateDer<'static>);

impl rustls::client::danger::ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if self.0.as_ref() == end_entity.as_ref() {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let known = provider().signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, &known)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        let known = provider().signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, &known)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}
