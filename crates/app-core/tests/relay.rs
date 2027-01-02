//! Vynkor Relay from end to end: a real kernel, the built-in connector, and
//! stand-ins for the relay's Worker, Vynkor Cloud and the phone

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::config::AppRole;
use app_core::devices::Devices;
use app_core::kernel::KernelHandle;
use app_core::relay::{Relay, State};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Json, Path, State as Ext};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response as Reply};
use axum::routing::{get, post};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use ipc_local::{Request, Response};
use rustls::pki_types::pem::PemObject;
use serde_json::{json, Value};
use support::{kernel, loaded, secret};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite;

/// the Worker and the cloud in one: one computer, phones by id
#[derive(Clone, Default)]
struct Relayed {
    base: Arc<Mutex<String>>,
    host: Arc<Mutex<Option<mpsc::UnboundedSender<Message>>>>,
    phones: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Message>>>>,
    results: Arc<Mutex<HashMap<String, u64>>>,
    /// everything that went through, as the relay sees it
    seen: Arc<Mutex<Vec<u8>>>,
    passes: Arc<Mutex<u32>>,
}

async fn pass(Ext(r): Ext<Relayed>, headers: HeaderMap, Json(ask): Json<Value>) -> Reply {
    if headers.get("authorization").unwrap() != "Bearer vc_test" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    assert_eq!(ask["host_id"].as_str().unwrap().len(), 64);
    *r.passes.lock().unwrap() += 1;
    let url = r.base.lock().unwrap().replace("http://", "ws://");
    Json(json!({"pass": "the-pass", "expires_at": 4_000_000_000i64, "url": url})).into_response()
}

async fn host(Ext(r): Ext<Relayed>, headers: HeaderMap, up: WebSocketUpgrade) -> Reply {
    if headers.get("x-vynkor-pass").map(|v| v.as_bytes()) != Some(b"the-pass") {
        return StatusCode::FORBIDDEN.into_response();
    }
    assert_eq!(headers["authorization"].len(), "Bearer ".len() + 64);
    up.on_upgrade(move |ws| async move {
        let (tx, rx) = mpsc::unbounded_channel();
        *r.host.lock().unwrap() = Some(tx);
        pump(ws, rx, |m| match m {
            Message::Binary(b) => {
                r.seen.lock().unwrap().extend_from_slice(&b[36..]);
                let id = std::str::from_utf8(&b[..36]).unwrap();
                if let Some(p) = r.phones.lock().unwrap().get(id) {
                    let _ = p.send(Message::Binary(b.slice(36..)));
                }
            }
            Message::Text(t) => {
                let c: Value = serde_json::from_str(&t).unwrap();
                let id = c["id"].as_str().unwrap().to_string();
                match c["type"].as_str().unwrap() {
                    "result" => {
                        let status = c["status"].as_u64().unwrap();
                        r.results.lock().unwrap().insert(id, status);
                    }
                    "close" => {
                        r.phones.lock().unwrap().remove(&id);
                    }
                    other => panic!("{other}"),
                }
            }
            _ => {}
        })
        .await;
        *r.host.lock().unwrap() = None;
        // as the Worker does: phones go with their computer
        r.phones.lock().unwrap().clear();
    })
}

async fn phone(
    Ext(r): Ext<Relayed>,
    Path(_id): Path<String>,
    headers: HeaderMap,
    up: WebSocketUpgrade,
) -> Reply {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = format!("00000000-0000-0000-0000-{n:012}");
    let protocol = headers["sec-websocket-protocol"].to_str().unwrap();
    let jwt = protocol.split(", ").nth(1).unwrap().to_string();
    let say = |v: Value| {
        let host = r.host.lock().unwrap().clone();
        host.is_some_and(|h| h.send(Message::Text(v.to_string().into())).is_ok())
    };
    if !say(json!({"type": "open", "id": id, "jwt": jwt})) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let status = loop {
        if let Some(s) = r.results.lock().unwrap().remove(&id) {
            break s;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    if status != 101 {
        return StatusCode::from_u16(status as u16).unwrap().into_response();
    }
    let (tx, rx) = mpsc::unbounded_channel();
    r.phones.lock().unwrap().insert(id.clone(), tx);
    say(json!({"type": "ready", "id": id}));
    let r2 = r.clone();
    up.protocols(["vynkor"]).on_upgrade(move |ws| async move {
        pump(ws, rx, |m| {
            if let Message::Binary(b) = m {
                r2.seen.lock().unwrap().extend_from_slice(&b);
                let packet = [id.as_bytes(), &b].concat();
                if let Some(h) = &*r2.host.lock().unwrap() {
                    let _ = h.send(Message::Binary(packet.into()));
                }
            }
        })
        .await;
        r2.phones.lock().unwrap().remove(&id);
        if let Some(h) = &*r2.host.lock().unwrap() {
            let bye = json!({"type": "close", "id": id}).to_string();
            let _ = h.send(Message::Text(bye.into()));
        }
    })
}

/// until either side ends
async fn pump(
    ws: WebSocket,
    mut out: mpsc::UnboundedReceiver<Message>,
    mut got: impl FnMut(Message),
) {
    let (mut sink, mut stream) = ws.split();
    loop {
        tokio::select! {
            m = stream.next() => match m { Some(Ok(m)) => got(m), _ => return },
            m = out.recv() => match m {
                Some(m) => if sink.send(m).await.is_err() { return },
                None => return,
            },
        }
    }
}

/// what the Android app does: a web socket, and in it TLS to the pinned computer
async fn private(
    url: &str,
    pem: &str,
) -> std::io::Result<impl AsyncReadExt + AsyncWriteExt + Unpin> {
    let (ws, _) = tokio_tungstenite::connect_async(with_protocol(url, "vynkor.tls.v1"))
        .await
        .map_err(std::io::Error::other)?;
    let (mut tx, mut rx) = ws.split();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (mut read, mut write) = tokio::io::split(far);
    tokio::spawn(async move {
        let up = async {
            let mut buf = [0u8; 8192];
            while let Ok(n) = read.read(&mut buf).await {
                let m = tungstenite::Message::binary(buf[..n].to_vec());
                if n == 0 || tx.send(m).await.is_err() {
                    break;
                }
            }
        };
        let down = async {
            while let Some(Ok(m)) = rx.next().await {
                if write.write_all(&m.into_data()).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! { _ = up => {}, _ = down => {} }
    });
    let mut roots = rustls::RootCertStore::empty();
    let cert = rustls::pki_types::CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
    roots.add(cert).unwrap();
    let provider = rustls::crypto::CryptoProvider::get_default()
        .expect("the app side has set it")
        .clone();
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(tls))
        .connect("localhost".try_into().unwrap(), near)
        .await
}

fn with_protocol(url: &str, second: &str) -> tungstenite::handshake::client::Request {
    use tungstenite::client::IntoClientRequest;
    let mut r = url.into_client_request().unwrap();
    let value = format!("vynkor, {second}").parse().unwrap();
    r.headers_mut().insert("sec-websocket-protocol", value);
    r
}

async fn post_inside(url: &str, pem: &str, path: &str, body: &str) -> (String, String) {
    let mut tls = private(url, pem).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    tls.write_all(request.as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    let mut reply = String::new();
    tls.read_to_string(&mut reply).await.unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    (head.to_string(), body.to_string())
}

async fn reach(url: &str, relay: &Arc<Relay>) -> Result<String, String> {
    let relay = relay.clone();
    let route = tokio::task::spawn_blocking(move || relay.turn_on())
        .await
        .unwrap()?;
    assert!(route.starts_with(&url.replace("http://", "ws://")));
    Ok(route)
}

/// one test: the cloud's address is a process-wide variable
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_pairs_and_connects_from_another_network() {
    let r = Relayed::default();
    let app = Router::new()
        .route("/api/account/relay", post(pass))
        .route("/r/{id}/host", get(host))
        .route("/r/{id}/ws", get(phone))
        .with_state(r.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    *r.base.lock().unwrap() = base.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    std::env::set_var("VYNKOR_CLOUD_URL", &base);

    for tls in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut kcfg = kernel(dir.path(), &secret());
        if tls {
            let made = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let (cert, key) = (dir.path().join("c.pem"), dir.path().join("k.pem"));
            std::fs::write(&cert, made.cert.pem()).unwrap();
            std::fs::write(&key, made.signing_key.serialize_pem()).unwrap();
            kcfg.tls = true;
            kcfg.tls_cert_path = Some(cert);
            kcfg.tls_key_path = Some(key);
        }
        let desktop = kcfg.data_dir.join("desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        let host = KernelHandle::start(&loaded(kcfg.clone(), AppRole::Host))
            .await
            .unwrap();
        let relay = Arc::new(Relay::new(&kcfg));
        let running = tokio::spawn(relay.clone().run());
        let devices = Devices::open(&kcfg).unwrap().with_relay(relay.clone());

        // signed out: said in words, and nothing is turned on
        assert!(reach(&base, &relay).await.unwrap_err().contains("Sign in"));
        assert!(!relay.is_on());
        let account = json!({"server": base, "token": "vc_test", "email": "a@x.test"});
        std::fs::write(desktop.join("account.json"), account.to_string()).unwrap();
        let route = reach(&base, &relay).await.unwrap();
        // the second time it is the same connection
        assert_eq!(reach(&base, &relay).await.unwrap(), route);
        let pem = relay.certificate().unwrap();

        let Response::Pairing { link, .. } = devices.handle(&Request::PairStart {
            name: "Phone".into(),
            preset: "guest".into(),
        }) else {
            panic!("no ticket")
        };
        let ticket = ticket_of(&link);
        // only the two requests of a phone get through
        let (head, _) = post_inside(&route, &pem, "/devices/pair", "{}").await;
        assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
        let body = json!({"ticket": ticket, "renewable": true}).to_string();
        let (head, reply) = post_inside(&route, &pem, "/devices/consume", &body).await;
        assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
        assert!(head.contains(&format!("Content-Length: {}", reply.len())));
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["host_url"], route);
        assert_eq!(reply["cert_pem"], pem);
        // a ticket works once
        let (head, _) = post_inside(&route, &pem, "/devices/consume", &body).await;
        assert!(!head.starts_with("HTTP/1.1 200 "), "{head}");

        // the kernel's web socket, with the token it gave and with a false one
        let token = reply["jwt_token"].as_str().unwrap();
        let ws = "ws://localhost/ws";
        let stream = private(&route, &pem).await.unwrap();
        let (mut open, answer) = tokio_tungstenite::client_async(with_protocol(ws, token), stream)
            .await
            .unwrap();
        assert_eq!(answer.headers()["sec-websocket-protocol"], "vynkor");
        open.send(tungstenite::Message::Ping(vec![7].into()))
            .await
            .unwrap();
        let pong = tokio::time::timeout(Duration::from_secs(5), open.next()).await;
        assert!(
            matches!(pong, Ok(Some(Ok(tungstenite::Message::Pong(_))))),
            "{pong:?}"
        );
        let stream = private(&route, &pem).await.unwrap();
        let refused = tokio_tungstenite::client_async(with_protocol(ws, "a.b.c"), stream).await;
        match refused {
            Err(tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 401),
            _ => panic!("not refused"),
        }
        // a token shown to the relay itself is refused
        let open_way = tokio_tungstenite::connect_async(with_protocol(&route, token)).await;
        match open_way {
            Err(tungstenite::Error::Http(r)) => assert_eq!(r.status().as_u16(), 403),
            _ => panic!("not refused"),
        }
        let seen = String::from_utf8_lossy(&r.seen.lock().unwrap()).into_owned();
        for private in [ticket.as_str(), token, "devices/consume"] {
            assert!(!seen.contains(private), "the relay saw {private}");
        }

        // off at once, also for a phone that is connected
        relay.turn_off().unwrap();
        let gone = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(Ok(_)) = open.next().await {}
        });
        gone.await.expect("the phone is let go");
        assert_eq!(relay.state(), State::Off);
        running.abort();
        host.stop().await.unwrap();
    }
    // one pass served every connection of a computer
    assert_eq!(*r.passes.lock().unwrap(), 2);
}

fn ticket_of(link: &str) -> String {
    use base64::Engine;
    let d = link.split("d=").nth(1).unwrap();
    let packed = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(d)
        .unwrap();
    let mut text = String::new();
    let mut z = flate2::read::ZlibDecoder::new(&packed[..]);
    std::io::Read::read_to_string(&mut z, &mut text).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    v["ticket"].as_str().unwrap().to_string()
}
