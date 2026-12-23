//! joining a host from a pairing link (`vynkor://pair?...`, the ticket kind):
//! decode it, trade the ticket for a device credential over HTTPS, and turn
//! the credential into a kernel `bridge:` section.

use std::fmt;
use std::path::Path;

use vynkor::auth::pairing::TicketLinkPayload;

/// why a link did not work, in words a person can act on
#[derive(Debug, PartialEq, Eq)]
pub enum JoinError {
    BadLink(String),
    Expired,
    Unreachable(String),
    CertMismatch,
    Refused(String),
    /// the link points at a cleartext address that is not this machine
    Cleartext(String),
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JoinError::BadLink(why) => write!(f, "This is not a Vynkor pairing link: {why}"),
            JoinError::Expired => {
                write!(
                    f,
                    "This pairing link has expired — ask the host for a new one"
                )
            }
            JoinError::Unreachable(why) => write!(f, "Cannot reach the host: {why}"),
            JoinError::CertMismatch => write!(
                f,
                "The host's certificate does not match the link — ask for a new link"
            ),
            JoinError::Refused(why) => write!(f, "The host refused the link: {why}"),
            JoinError::Cleartext(scheme) => write!(
                f,
                "The pairing link is not encrypted ({scheme}://); use the host's https/wss link"
            ),
        }
    }
}

impl std::error::Error for JoinError {}

/// what a joined host gave this device
pub struct Joined {
    /// a kernel `bridge:` section
    pub bridge: serde_yaml::Value,
    /// the id the host minted; the token is bound to it
    pub device_id: String,
    /// the pinned host certificate, to be written once the settings are saved
    pub ca: Option<CaFile>,
}

/// where the bridge expects the pinned certificate, and what goes there
#[derive(Clone)]
pub struct CaFile {
    pub path: std::path::PathBuf,
    pub pem: String,
}

impl Joined {
    /// writes the certificate (0600); `join` itself writes nothing
    pub fn write_ca(&self) -> Result<(), JoinError> {
        match &self.ca {
            Some(ca) => write_private(&ca.path, ca.pem.as_bytes())
                .map_err(|e| JoinError::Refused(format!("cannot save the host certificate: {e}"))),
            None => Ok(()),
        }
    }

    /// undoes `write_ca` when the settings could not be saved
    pub fn remove_ca(&self) {
        if let Some(ca) = &self.ca {
            let _ = std::fs::remove_file(&ca.path);
        }
    }
}

// the bridge holds the token and the device secret: never printed
impl fmt::Debug for Joined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Joined")
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// the ticket and where to trade it; no network
pub fn parse_link(link: &str) -> Result<TicketLinkPayload, JoinError> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use std::io::Read;

    let bad = |why: &str| JoinError::BadLink(why.to_string());
    let damaged = || bad("the link is damaged, copy all of it");
    let link = link.trim();
    let query = link
        .strip_prefix("vynkor://pair?")
        .ok_or_else(|| bad("it should start with vynkor://pair"))?;
    let (mut d, mut z) = (None, false);
    for kv in query.split('&') {
        match kv.split_once('=') {
            Some(("d", v)) => d = Some(v),
            Some(("z", v)) => z = v == "1",
            _ => {}
        }
    }
    let d = d.ok_or_else(|| bad("the link carries no data"))?;
    let raw = URL_SAFE_NO_PAD.decode(d).map_err(|_| damaged())?;
    let json = if z {
        let mut out = Vec::new();
        // a pairing payload is a few KiB; cap what a hostile link can inflate to
        flate2::read::ZlibDecoder::new(raw.as_slice())
            .take(1 << 20)
            .read_to_end(&mut out)
            .map_err(|_| damaged())?;
        out
    } else {
        raw
    };
    let value: serde_json::Value = serde_json::from_slice(&json).map_err(|_| damaged())?;
    if value.get("jwt_token").is_some() {
        return Err(bad(
            "this is a device link, ask the host for a pairing ticket",
        ));
    }
    let payload: TicketLinkPayload =
        serde_json::from_value(value).map_err(|_| bad("the link has no ticket"))?;
    if payload.ticket.is_empty() {
        return Err(bad("the link has no ticket"));
    }
    if !matches!(
        payload.ws.split_once("://").map(|(s, _)| s),
        Some("ws" | "wss" | "http" | "https")
    ) {
        return Err(bad("the host address is not a web address"));
    }
    Ok(payload)
}

fn consume_url(ws: &str) -> Result<String, JoinError> {
    let bad = || JoinError::BadLink("the host address is not usable".into());
    let url = url::Url::parse(ws).map_err(|_| bad())?;
    if url.path().starts_with("/r/") {
        crate::devices::validate_relay_url(ws).map_err(|_| bad())?;
        let prefix = url.path().strip_suffix("/ws").ok_or_else(bad)?;
        return Ok(format!(
            "https://{}{prefix}/devices/consume",
            &url[url::Position::BeforeHost..url::Position::AfterPort]
        ));
    }
    let base = crate::plugins_api::http_base(ws).map_err(|_| bad())?;
    Ok(format!("{base}/devices/consume"))
}

/// trades the ticket in `link` for a credential and returns the `bridge:`
/// section for it and the device id. Nothing is written: the caller saves the
/// certificate (`Joined::write_ca`, to `<data_dir>/host-ca-<device id>.pem`) once the
/// settings that name it are committed.
/// `_name` is informational: the host names the device when it mints the ticket
pub async fn join(link: &str, _name: &str, data_dir: &Path) -> Result<Joined, JoinError> {
    let payload = parse_link(link)?;
    let endpoint = consume_url(&payload.ws)?;
    refuse_cleartext(&payload.ws)?;
    vynkor::utils::tls::install_crypto_provider();
    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15));
    if let Some(pem) = &payload.cert_pem {
        let cert = reqwest::Certificate::from_pem(pem.as_bytes())
            .map_err(|_| JoinError::BadLink("the certificate in the link is damaged".into()))?;
        // pinned: exactly this certificate, under whatever name the host is reached
        client = client
            .tls_built_in_root_certs(false)
            .add_root_certificate(cert)
            .danger_accept_invalid_hostnames(true);
    }
    let client = client
        .build()
        .map_err(|e| JoinError::Unreachable(e.to_string()))?;
    let resp = client
        .post(endpoint)
        .json(&serde_json::json!({ "ticket": payload.ticket }))
        .send()
        .await
        .map_err(classify)?;
    let status = resp.status();
    let text = resp.text().await.map_err(classify)?;
    if !status.is_success() {
        return Err(match status.as_u16() {
            410 => JoinError::Expired,
            409 => JoinError::Refused("this link was already used".into()),
            404 => JoinError::Refused("the host does not know this link".into()),
            429 => JoinError::Refused("too many attempts, wait a moment".into()),
            code => JoinError::Refused(
                serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.get("message")?.as_str().map(str::to_string))
                    .unwrap_or_else(|| format!("HTTP {code}")),
            ),
        });
    }
    let pair: vynkor::auth::pairing::PairPayload = serde_json::from_str(&text)
        .map_err(|_| JoinError::Refused("the host sent a reply this app does not know".into()))?;

    build_joined(&payload, pair, data_dir)
}

/// a cleartext link would send the ticket and the credentials in the open
fn refuse_cleartext(ws: &str) -> Result<(), JoinError> {
    let url = url::Url::parse(ws)
        .map_err(|_| JoinError::BadLink("the host address is not usable".into()))?;
    if matches!(url.scheme(), "wss" | "https") {
        return Ok(());
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    };
    if loopback {
        Ok(())
    } else {
        Err(JoinError::Cleartext(url.scheme().to_string()))
    }
}

/// the bridge for a reply. The pin is the link's certificate and nothing else:
/// the reply travelled over a channel that was not authenticated by it
fn build_joined(
    payload: &TicketLinkPayload,
    pair: vynkor::auth::pairing::PairPayload,
    data_dir: &Path,
) -> Result<Joined, JoinError> {
    if payload.cert_pem.is_none() && pair.cert_pem.is_some() {
        return Err(JoinError::Refused(
            "the host sent a certificate that the link does not carry; \
             ask the host for a new link that includes it"
                .into(),
        ));
    }
    let mut bridge = serde_yaml::Mapping::new();
    bridge.insert("host_url".into(), payload.ws.clone().into());
    bridge.insert("token".into(), pair.jwt_token.into());
    let device_id = pair.device_id;
    bridge.insert("secret".into(), pair.device_secret.into());
    let ca = payload.cert_pem.as_ref().map(|pem| {
        let id: String = device_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        let id = if id.is_empty() { "device".into() } else { id };
        CaFile {
            path: data_dir.join(format!("host-ca-{id}.pem")),
            pem: pem.clone(),
        }
    });
    if let Some(ca) = &ca {
        bridge.insert(
            "ca_cert_path".into(),
            ca.path.to_string_lossy().into_owned().into(),
        );
    }
    Ok(Joined {
        bridge: serde_yaml::Value::Mapping(bridge),
        device_id,
        ca,
    })
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("pem.tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// a rejected certificate is not a dead host: a new link fixes it
fn classify(e: reqwest::Error) -> JoinError {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(c) = cause {
        let s = c.to_string().to_lowercase();
        if s.contains("certificate") || s.contains("unknownissuer") || s.contains("badsignature") {
            return JoinError::CertMismatch;
        }
        cause = c.source();
    }
    JoinError::Unreachable(if e.is_timeout() {
        "timed out".to_string()
    } else if e.is_connect() {
        "connection failed".to_string()
    } else {
        e.without_url().to_string()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{extract::State, Json, Router};
    use std::net::SocketAddr;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use vynkor::auth::pairing::{encode_pair_link, PairPayload};

    #[test]
    fn relay_exchange_preserves_route_and_direct_exchange_uses_origin() {
        let id = "a".repeat(64);
        assert_eq!(
            consume_url(&format!("wss://relay.example:8443/r/{id}/ws")).unwrap(),
            format!("https://relay.example:8443/r/{id}/devices/consume")
        );
        assert_eq!(
            consume_url("wss://host.example/ws").unwrap(),
            "https://host.example/devices/consume"
        );
        assert!(consume_url("wss://host.example/r/bad/ws").is_err());
        assert!(consume_url(&format!("ws://relay.example/r/{id}/ws")).is_err());
    }

    pub(crate) fn self_signed() -> (String, String) {
        let k = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        (k.cert.pem(), k.signing_key.serialize_pem())
    }

    /// a host that knows the tickets `good`, `old` (expired) and `used`
    pub(crate) async fn host(cert: &str, key: &str) -> (String, Arc<AtomicU32>) {
        vynkor::utils::tls::install_crypto_provider();
        let hits = Arc::new(AtomicU32::new(0));
        let cert_pem = cert.to_string();
        let app = Router::new()
            .route(
                "/devices/consume",
                post(
                    |State((hits, cert)): State<(Arc<AtomicU32>, String)>,
                     Json(body): Json<serde_json::Value>| async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        match body["ticket"].as_str() {
                            Some("good") => Ok(Json(PairPayload {
                                v: 2,
                                name: "laptop".into(),
                                host_url: "wss://127.0.0.1:1/ws".into(),
                                device_id: "dev-1".into(),
                                jwt_token: "JWT-TOKEN".into(),
                                device_secret: "DEVICE-SECRET".into(),
                                cert_pem: Some(cert),
                            })),
                            Some("old") => Err((
                                StatusCode::GONE,
                                Json(serde_json::json!({"message": "ticket expired"})),
                            )),
                            Some("used") => Err((
                                StatusCode::CONFLICT,
                                Json(serde_json::json!({"message": "ticket already used"})),
                            )),
                            _ => Err((
                                StatusCode::NOT_FOUND,
                                Json(serde_json::json!({"message": "unknown ticket"})),
                            )),
                        }
                    },
                ),
            )
            .with_state((hits.clone(), cert_pem));
        let cfg = axum_server::tls_rustls::RustlsConfig::from_pem(
            cert.as_bytes().to_vec(),
            key.as_bytes().to_vec(),
        )
        .await
        .unwrap();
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
        (format!("wss://{addr}/ws"), hits)
    }

    pub(crate) fn link(ws: &str, ticket: &str, cert: Option<&str>) -> String {
        encode_pair_link(&TicketLinkPayload {
            v: 2,
            ws: ws.into(),
            ticket: ticket.into(),
            cert_pem: cert.map(str::to_string),
        })
        .unwrap()
    }

    fn empty(dir: &Path) -> bool {
        std::fs::read_dir(dir).unwrap().next().is_none()
    }

    #[tokio::test]
    async fn join_consumes_ticket_and_builds_bridge() {
        let (cert, key) = self_signed();
        let (ws, hits) = host(&cert, &key).await;
        let data = tempfile::tempdir().unwrap();
        let joined = join(&link(&ws, "good", Some(&cert)), "me", data.path())
            .await
            .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(joined.device_id, "dev-1");
        let bridge: vynkor::utils::config::BridgeConfig =
            serde_yaml::from_value(joined.bridge.clone()).unwrap();
        assert_eq!(bridge.host_url, ws);
        assert_eq!(bridge.token.as_deref(), Some("JWT-TOKEN"));
        assert_eq!(bridge.secret.as_deref(), Some("DEVICE-SECRET"));
        let ca = bridge.ca_cert_path.expect("pinned cert");
        assert!(ca.starts_with(data.path()));
        // nothing is on disk until the caller has committed the settings
        assert!(empty(data.path()));
        joined.write_ca().unwrap();
        assert_eq!(std::fs::read_to_string(&ca).unwrap(), cert);
        // named for the device, so a second host does not replace it
        assert!(ca.to_string_lossy().contains("host-ca-dev-1"), "{ca:?}");
        assert_eq!(
            std::fs::metadata(&ca).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn bad_link_rejected_before_network() {
        let (cert, key) = self_signed();
        let (ws, hits) = host(&cert, &key).await;
        let data = tempfile::tempdir().unwrap();
        let good = link(&ws, "good", Some(&cert));
        let d = good.split("d=").nth(1).unwrap().to_string();
        let device_link = {
            // a device link (carries credentials, not a ticket) is another kind
            let p = PairPayload {
                v: 2,
                name: "x".into(),
                host_url: ws.clone(),
                device_id: "d".into(),
                jwt_token: "t".into(),
                device_secret: "s".into(),
                cert_pem: None,
            };
            encode_pair_link(&p).unwrap()
        };
        for bad in [
            "".to_string(),
            "hello".to_string(),
            format!("https://example.com/pair?d={d}"),
            "vynkor://pair".to_string(),
            "vynkor://pair?z=1&d=!!!not-base64!!!".to_string(),
            "vynkor://pair?z=1&d=aGVsbG8".to_string(),
            "vynkor://pair?d=eyJ2IjoxfQ".to_string(),
            device_link,
            link("ftp://127.0.0.1:9/ws", "good", None),
        ] {
            let e = join(&bad, "me", data.path()).await.unwrap_err();
            assert!(matches!(e, JoinError::BadLink(_)), "{bad}: {e:?}");
            assert!(e.to_string().contains("not a Vynkor pairing link"));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(empty(data.path()));
    }

    #[tokio::test]
    async fn expired_ticket_maps_to_expired() {
        let (cert, key) = self_signed();
        let (ws, _) = host(&cert, &key).await;
        let data = tempfile::tempdir().unwrap();
        let e = join(&link(&ws, "old", Some(&cert)), "me", data.path())
            .await
            .unwrap_err();
        assert_eq!(e, JoinError::Expired);
        assert!(e.to_string().contains("expired"));
        let e = join(&link(&ws, "used", Some(&cert)), "me", data.path())
            .await
            .unwrap_err();
        assert!(
            matches!(&e, JoinError::Refused(m) if m.contains("already used")),
            "{e:?}"
        );
    }

    #[tokio::test]
    async fn nothing_written_on_failure() {
        let (cert, key) = self_signed();
        let (other, _) = self_signed();
        let (ws, _) = host(&cert, &key).await;
        let data = tempfile::tempdir().unwrap();
        // expired, refused, wrong pinned certificate, nobody home
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("wss://{}/ws", l.local_addr().unwrap())
        };
        let cases = [
            (link(&ws, "old", Some(&cert)), JoinError::Expired),
            (
                link(&ws, "nope", Some(&cert)),
                JoinError::Refused(String::new()),
            ),
            (link(&ws, "good", Some(&other)), JoinError::CertMismatch),
            (
                link(&closed, "good", Some(&cert)),
                JoinError::Unreachable(String::new()),
            ),
        ];
        for (l, want) in cases {
            let got = join(&l, "me", data.path()).await.unwrap_err();
            assert_eq!(
                std::mem::discriminant(&got),
                std::mem::discriminant(&want),
                "{got:?}"
            );
            assert!(empty(data.path()), "{got:?} left files behind");
        }
    }

    #[tokio::test]
    async fn cleartext_link_rejected_unless_loopback() {
        let data = tempfile::tempdir().unwrap();
        for bad in [
            "ws://10.0.0.5:7777/ws",
            "http://example.com:7777",
            "ws://[2001:db8::1]:7777/ws",
            // userinfo must not fool the host check
            "ws://127.0.0.1@evil.example:7777/ws",
        ] {
            let e = join(&link(bad, "good", None), "me", data.path())
                .await
                .unwrap_err();
            assert!(matches!(e, JoinError::Cleartext(_)), "{bad}: {e:?}");
            assert!(e.to_string().contains("not encrypted"), "{e}");
        }
        // loopback may stay cleartext: it never leaves the machine
        for ok in [
            "ws://127.0.0.1:1/ws",
            "ws://localhost:1/ws",
            "ws://[::1]:1/ws",
        ] {
            let e = join(&link(ok, "good", None), "me", data.path())
                .await
                .unwrap_err();
            assert!(matches!(e, JoinError::Unreachable(_)), "{ok}: {e:?}");
        }
    }

    #[test]
    fn reply_cert_is_not_trusted_without_link_cert() {
        let (cert, _) = self_signed();
        let data = tempfile::tempdir().unwrap();
        let pair = |cert_pem| PairPayload {
            v: 2,
            name: "laptop".into(),
            host_url: "wss://h:1/ws".into(),
            device_id: "dev-1".into(),
            jwt_token: "t".into(),
            device_secret: "s".into(),
            cert_pem,
        };
        let payload = |cert_pem| TicketLinkPayload {
            v: 2,
            ws: "wss://h:1/ws".into(),
            ticket: "good".into(),
            cert_pem,
        };
        // the reply came over an unauthenticated channel: it pins nothing
        let e = build_joined(&payload(None), pair(Some(cert.clone())), data.path()).unwrap_err();
        assert!(matches!(e, JoinError::Refused(_)), "{e:?}");
        // the link's own certificate wins over whatever the reply says
        let (other, _) = self_signed();
        let j = build_joined(&payload(Some(cert.clone())), pair(Some(other)), data.path()).unwrap();
        assert_eq!(j.ca.as_ref().unwrap().pem, cert);
        // a link without a certificate and a reply without one: system roots
        let j = build_joined(&payload(None), pair(None), data.path()).unwrap();
        assert!(j.ca.is_none());
    }
}
