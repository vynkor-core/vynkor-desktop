//! paired devices and pairing tickets of this host, straight from the kernel
//! library: the app embeds the kernel and shares its data dir, and grants are
//! managed only locally on the host.
//!
//! A pairing link and its ticket are secrets: they leave here only in the
//! reply to `PairStart`, and are never logged. `PairStatus` follows a ticket by
//! its id (the sha-256 the ticket store keeps), not by the secret.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ipc_local::{Request, Response};
use serde_json::json;
use vynkor::auth::device_store::{DeviceRecord, DeviceStatus, DeviceStore};
use vynkor::auth::grants::{self, Grant, Grants, Preset};
use vynkor::auth::pairing::{
    encode_pair_link, PairRequest, PairingConfig, PairingService, TicketLinkPayload,
};
use vynkor::auth::ticket_store::{ticket_id, TicketState};
use vynkor::utils::config::{Config, Role};

use crate::device_facts::DeviceFacts;
use crate::relay::Relay;

/// the answer when this app is a client
pub const CLIENT_REFUSAL: &str = "devices are managed on the host";

const NO_LAN: &str =
    "The kernel here listens only to this computer, so a phone in the local network cannot reach it. Pair over the internet, or change bind in the kernel config.";

pub struct Devices {
    store: Arc<DeviceStore>,
    pairing: PairingService,
    relay: Option<Arc<Relay>>,
    /// the kernel listens beyond this computer, so a phone in the same network
    /// can reach it
    lan: bool,
    facts: Arc<DeviceFacts>,
}

/// the kernel's own rule: an explicit `bind`, else a host listens on every address
/// and a client only on this computer
fn on_lan(kcfg: &Config) -> bool {
    match kcfg.bind.as_deref() {
        Some(ip) => !ip
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => kcfg.role == Role::Host,
    }
}

impl Devices {
    /// the stores of the kernel `kcfg` describes; `None` when it has no
    /// `jwt_secret` (a kernel without auth has no devices either)
    pub fn open(kcfg: &Config) -> Option<Devices> {
        let secret = kcfg.jwt_secret.as_ref()?;
        let store = Arc::new(DeviceStore::new(&kcfg.data_dir, secret));
        let pairing = PairingService::new(
            &kcfg.data_dir,
            Arc::clone(&store),
            PairingConfig {
                jwt_secret: secret.clone(),
                audience: kcfg
                    .jwt_audience
                    .clone()
                    .unwrap_or_else(|| "vynkor".to_string()),
                port: kcfg.port,
                tls: kcfg.tls,
                cert_path: vynkor::utils::config::effective_tls_cert_path(kcfg),
                device_ttl_secs: 86_400,
            },
        );
        Some(Devices {
            lan: on_lan(kcfg),
            facts: Arc::new(DeviceFacts::open(
                kcfg.data_dir.join("desktop").join("devices.json"),
            )),
            ..Devices::from_parts(store, pairing)
        })
    }

    pub fn from_parts(store: Arc<DeviceStore>, pairing: PairingService) -> Devices {
        Devices {
            store,
            pairing,
            relay: None,
            lan: true,
            facts: Arc::default(),
        }
    }

    pub fn with_relay(mut self, relay: Arc<Relay>) -> Devices {
        self.relay = Some(relay);
        self
    }

    pub(crate) fn facts(&self) -> Arc<DeviceFacts> {
        self.facts.clone()
    }

    /// whether phones of this account may ask to pair over the internet
    pub(crate) fn relay_is_on(&self) -> bool {
        match external_dir() {
            Some(dir) => dir.join("autostart").is_file(),
            None => self.relay.as_ref().is_some_and(|r| r.is_on()),
        }
    }

    /// The public address, with the relay started. Blocks: a connector of its own
    /// keeps its place, else the built-in one.
    pub(crate) fn relay_route(&self) -> Result<String, String> {
        if external_dir().is_some() || external_url().is_some() {
            return external_route();
        }
        self.relay
            .as_ref()
            .ok_or("Relay is not available here. Choose Local network.")?
            .turn_on()
    }

    fn relay_certificate(&self, route: &str) -> Result<Option<String>, String> {
        if external_dir().is_some() || external_url().is_some() {
            return external_certificate(route);
        }
        self.relay.as_ref().map(|r| r.certificate()).transpose()
    }

    fn relay_view(&self) -> Response {
        let mut data = match &self.relay {
            Some(r) if external_dir().is_none() && external_url().is_none() => r.state().view(),
            _ => json!({ "state": "", "error": "" }),
        };
        // whether pairing in the local network can work at all
        data["lan"] = self.lan.into();
        Response::Relay { data }
    }

    /// the answer to any `Device*` / `Pair*` request
    pub fn handle(&self, req: &Request) -> Response {
        match self.dispatch(req) {
            Ok(r) => r,
            Err(message) => Response::Error { message },
        }
    }

    fn dispatch(&self, req: &Request) -> Result<Response, String> {
        match req {
            Request::DeviceList => self.list(),
            Request::DeviceGrants {
                id,
                preset,
                add,
                remove,
            } => self.set_grants(id, preset.as_deref(), add, remove),
            Request::DeviceRevoke { id } => {
                if !self.store.set_revoked(id, true).map_err(err)? {
                    return Err(not_found(id));
                }
                Ok(ok(format!("revoked {id}")))
            }
            Request::DeviceRemove { id } => {
                if !self.store.remove(id).map_err(err)? {
                    return Err(not_found(id));
                }
                Ok(ok(format!("removed {id}")))
            }
            Request::PairStart { name, preset } => self.pair_start(name, preset),
            Request::PairVia {
                name,
                preset,
                relay,
            } => {
                if !relay && !self.lan {
                    return Err(NO_LAN.into());
                }
                let route = relay.then(|| self.relay_route()).transpose()?;
                self.mint_ticket(name, preset, route.as_deref())
            }
            Request::PairStatus { ticket_id } => self.pair_status(ticket_id),
            Request::RelayGet => Ok(self.relay_view()),
            Request::RelaySet { on: true } => {
                self.relay_route()?;
                Ok(self.relay_view())
            }
            Request::RelaySet { on: false } => {
                if let Some(r) = &self.relay {
                    r.turn_off()?;
                }
                Ok(self.relay_view())
            }
            _ => Err("not a device request".into()),
        }
    }

    fn list(&self) -> Result<Response, String> {
        let (records, unreadable) = self.store.list_readable().map_err(err)?;
        let now = now_secs();
        Ok(Response::Devices {
            rows: records.iter().map(|r| row(r, now)).collect(),
            unreadable: u32::try_from(unreadable).unwrap_or(u32::MAX),
        })
    }

    fn set_grants(
        &self,
        id: &str,
        preset: Option<&str>,
        add: &[String],
        remove: &[String],
    ) -> Result<Response, String> {
        let mut now: Grants = match preset {
            Some(p) => p.parse::<Preset>()?.grants(),
            None => self
                .store
                .grants(id)
                .map_err(err)?
                .ok_or_else(|| not_found(id))?,
        };
        for g in add {
            now.insert(g.parse::<Grant>()?);
        }
        for g in remove {
            now.remove(&g.parse::<Grant>()?);
        }
        if !self.store.set_grants(id, &now).map_err(err)? {
            return Err(not_found(id));
        }
        Ok(ok(format!("grants of {id}: {}", grants_label(&now))))
    }

    fn pair_start(&self, name: &str, preset: &str) -> Result<Response, String> {
        let relay = std::env::var("VYNKOR_RELAY_URL").ok();
        let relay = relay.as_deref().filter(|value| !value.is_empty());
        self.mint_ticket(name, preset, relay)
    }

    pub(crate) fn mint_ticket(
        &self,
        name: &str,
        preset: &str,
        relay: Option<&str>,
    ) -> Result<Response, String> {
        if let Some(value) = relay {
            validate_relay_url(value)?;
        }
        // without a name the list shows only `dev-…`, and nobody knows whose it is
        let name = match name.trim() {
            "" => "Phone",
            n => n,
        };
        let view = self
            .pairing
            .create_ticket(
                PairRequest {
                    ttl_secs: None,
                    name: Some(name.to_string()),
                    host: relay.map(str::to_owned),
                    preset: Some(preset.to_string()),
                },
                None,
            )
            .map_err(err)?;
        let ticket_id = ticket_id(&view.ticket);
        let link = encode_pair_link(&TicketLinkPayload {
            v: view.v,
            ws: view.ws.clone(),
            ticket: view.ticket.clone(),
            // Pin the connector, never the public Worker or the kernel's LAN certificate.
            cert_pem: match relay {
                None => view.cert_pem,
                Some(route) => self.relay_certificate(route)?,
            },
        })
        .map_err(err)?;
        Ok(Response::Pairing {
            ticket_id,
            link,
            expires_at: view.expires_at,
        })
    }

    fn pair_status(&self, id: &str) -> Result<Response, String> {
        let state = match self.pairing.tickets().state(id).map_err(err)? {
            TicketState::Waiting => "waiting",
            TicketState::Used => "paired",
            // a ticket the store no longer knows is long gone
            TicketState::Expired | TicketState::Unknown => "expired",
        };
        Ok(Response::PairState {
            state: state.into(),
            device_id: None,
        })
    }
}

/// the setup of a connector that runs apart from the app, if there is one
fn external_dir() -> Option<std::path::PathBuf> {
    let home = std::path::PathBuf::from(std::env::var_os("HOME")?);
    let dir = home.join(".config/vynkor-relay");
    (home.join(".local/bin/vynkor-relay").is_file() && dir.join("host.key").is_file())
        .then_some(dir)
}

fn external_url() -> Option<String> {
    std::env::var("VYNKOR_RELAY_URL")
        .ok()
        .filter(|u| !u.is_empty())
}

fn external_certificate(route: &str) -> Result<Option<String>, String> {
    if !route.starts_with("wss://relay.vynkor.win/r/") {
        return Ok(None);
    }
    let home = std::env::var_os("HOME").ok_or("Missing home directory")?;
    let dir = std::path::PathBuf::from(home).join(".config/vynkor-relay");
    let pem = std::fs::read_to_string(dir.join("inner.crt"))
        .map_err(|_| "Private relay certificate missing. Update Vynkor Relay.")?;
    if !pem.starts_with("-----BEGIN CERTIFICATE-----")
        || !pem.trim_end().ends_with("-----END CERTIFICATE-----")
        || pem.contains("PRIVATE KEY")
        || pem.len() > 2048
        || !dir.join("inner.key").is_file()
    {
        return Err("Invalid private relay certificate".into());
    }
    Ok(Some(pem))
}

/// starts a connector of its own again, if it was enabled
pub fn resume_external_relay() {
    if external_dir().is_some_and(|d| d.join("autostart").is_file()) {
        if let Err(reason) = external_route() {
            tracing::warn!(%reason, "relay startup failed");
        }
    }
}

/// The connector owns its private key; only the public route is read.
fn external_route() -> Result<String, String> {
    use std::process::{Command, Stdio};
    if let Some(url) = external_url() {
        validate_relay_url(&url)?;
        return Ok(url);
    }
    let missing = "Set up Vynkor Relay on this computer or choose Local network.";
    let home = std::env::var_os("HOME").ok_or(missing)?;
    let connector = std::path::PathBuf::from(home).join(".local/bin/vynkor-relay");
    let result = Command::new(connector)
        .args(["-mode", "url"])
        .stdin(Stdio::null())
        .output()
        .map_err(|_| missing)?;
    if !result.status.success() {
        return Err(missing.into());
    }
    let route = String::from_utf8(result.stdout).map_err(|_| missing)?;
    let route = route.trim();
    validate_relay_url(route)?;
    let active = Command::new("systemctl")
        .args(["--user", "start", "vynkor-relay.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !active {
        return Err(
            "Could not start Vynkor Relay. Check the user service or choose Local network.".into(),
        );
    }
    Ok(route.to_owned())
}

pub(crate) fn validate_relay_url(value: &str) -> Result<(), String> {
    let invalid = "VYNKOR_RELAY_URL must be a secure Vynkor relay WebSocket URL";
    let url = url::Url::parse(value).map_err(|_| invalid.to_string())?;
    let route = url
        .path()
        .strip_prefix("/r/")
        .and_then(|path| path.strip_suffix("/ws"));
    if url.scheme() != "wss"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !route.is_some_and(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err(invalid.to_string());
    }
    Ok(())
}

fn row(r: &DeviceRecord, now: u64) -> serde_json::Value {
    let status = match r.status(now) {
        DeviceStatus::Active => "active",
        DeviceStatus::Revoked => "revoked",
        DeviceStatus::Expired => "expired",
    };
    json!({
        "id": r.device_id,
        "name": r.name,
        "status": status,
        "grants": grants::to_strings(&vynkor::auth::device_store::record_grants(r)),
        "created_at": r.created_at,
        "expires_at": r.expires_at,
    })
}

/// adds `online` and `last_seen` (unix seconds, once seen) to the rows
pub(crate) fn mark_live(rows: &mut [serde_json::Value], live: &[crate::plugins_api::LiveDevice]) {
    for r in rows {
        let seen = live.iter().find(|d| r["id"] == d.device_id.as_str());
        r["online"] = json!(seen.is_some_and(|d| d.state == "online"));
        if let Some(d) = seen {
            r["last_seen"] = json!(d.last_seen / 1000);
        }
    }
}

fn grants_label(g: &BTreeSet<Grant>) -> String {
    if g.is_empty() {
        "none".into()
    } else {
        grants::to_strings(g).join(", ")
    }
}

fn ok(message: String) -> Response {
    Response::Ok { message }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn not_found(id: &str) -> String {
    format!("no device {id}")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "devices-test-secret-devices-test-secret";

    #[test]
    fn rows_say_who_is_connected() {
        let live = |id: &str, state: &str| crate::plugins_api::LiveDevice {
            device_id: id.into(),
            state: state.into(),
            last_seen: 9_500,
            os: String::new(),
            os_version: String::new(),
            capabilities: vec![],
        };
        let mut rows = [json!({"id": "a"}), json!({"id": "b"}), json!({"id": "c"})];
        mark_live(&mut rows, &[live("a", "online"), live("b", "offline")]);
        assert_eq!(rows[0], json!({"id": "a", "online": true, "last_seen": 9}));
        assert_eq!(rows[1], json!({"id": "b", "online": false, "last_seen": 9}));
        assert_eq!(rows[2], json!({"id": "c", "online": false}));
    }

    #[test]
    fn relay_requires_a_secure_route_without_credentials_or_parameters() {
        let id = "ab".repeat(32);
        let valid = format!("wss://relay.example/r/{id}/ws");
        assert!(validate_relay_url(&valid).is_ok());
        for bad in [
            valid.replace("wss:", "ws:"),
            valid.replace("relay.", "user:password@relay."),
            format!("{valid}?token=x"),
            format!("{valid}#fragment"),
            valid.replace(&id, "abcd"),
            valid.replace(&id, &"g".repeat(64)),
            valid.replace("/ws", "/extra/ws"),
        ] {
            assert!(validate_relay_url(&bad).is_err());
        }
    }

    #[test]
    fn relay_qr_round_trips_to_a_single_use_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        let route = format!("wss://relay.example/r/{}/ws", "ab".repeat(32));
        let Response::Pairing {
            link,
            ticket_id: id,
            ..
        } = d.mint_ticket("phone", "guest", Some(&route)).unwrap()
        else {
            panic!()
        };
        let payload = crate::join::parse_link(&link).unwrap();
        assert_eq!(payload.ws, route);
        assert!(payload.cert_pem.is_none());
        assert_eq!(ticket_id(&payload.ticket), id);
        assert!(d.pairing.consume(&payload.ticket).is_ok());
        assert!(d.pairing.consume(&payload.ticket).is_err());
        assert!(
            matches!(d.pair_status(&id), Ok(Response::PairState { state, .. }) if state == "paired")
        );
    }

    fn devices(dir: &std::path::Path) -> Devices {
        let kcfg = Config {
            jwt_secret: Some(SECRET.into()),
            data_dir: dir.to_path_buf(),
            tls: false,
            ..Default::default()
        };
        Devices::open(&kcfg).unwrap()
    }

    fn rows(r: Response) -> (Vec<serde_json::Value>, u32) {
        match r {
            Response::Devices { rows, unreadable } => (rows, unreadable),
            other => panic!("not a device list: {other:?}"),
        }
    }

    fn pair_one(d: &Devices, name: &str, preset: &str) -> String {
        let view = d
            .pairing
            .create_ticket(
                PairRequest {
                    ttl_secs: None,
                    name: Some(name.into()),
                    host: Some("127.0.0.1:7777".into()),
                    preset: Some(preset.into()),
                },
                None,
            )
            .unwrap();
        let payload = d.pairing.consume(&view.ticket).unwrap();
        payload.device_id
    }

    #[test]
    fn list_shows_grants_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        let a = pair_one(&d, "phone", "owner");
        let b = pair_one(&d, "tablet", "guest");
        assert!(matches!(
            d.handle(&Request::DeviceRevoke { id: b.clone() }),
            Response::Ok { .. }
        ));
        let (rows, unreadable) = rows(d.handle(&Request::DeviceList));
        assert_eq!(unreadable, 0);
        let find = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap();
        assert_eq!(find(&a)["name"], "phone");
        assert_eq!(find(&a)["status"], "active");
        assert_eq!(find(&a)["grants"].as_array().unwrap().len(), 5);
        assert_eq!(find(&b)["status"], "revoked");
        assert!(find(&b)["grants"].as_array().unwrap().is_empty());
    }

    #[test]
    fn pair_start_then_consume_reports_paired() {
        let dir = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        // PairStart needs an advertise address; this one has no LAN in CI, so mint
        // the ticket the way PairStart does and follow it by id
        let view = d
            .pairing
            .create_ticket(
                PairRequest {
                    ttl_secs: None,
                    name: Some("phone".into()),
                    host: Some("127.0.0.1:7777".into()),
                    preset: Some("user".into()),
                },
                None,
            )
            .unwrap();
        let id = ticket_id(&view.ticket);
        let state = |d: &Devices| match d.handle(&Request::PairStatus {
            ticket_id: id.clone(),
        }) {
            Response::PairState { state, .. } => state,
            other => panic!("{other:?}"),
        };
        assert_eq!(state(&d), "waiting");
        d.pairing.consume(&view.ticket).unwrap();
        assert_eq!(state(&d), "paired");
        let (rows, _) = rows(d.handle(&Request::DeviceList));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "phone");
    }

    #[test]
    fn pair_start_returns_a_link_and_a_ticket_id() {
        let dir = tempfile::tempdir().unwrap();
        let kcfg = Config {
            jwt_secret: Some(SECRET.into()),
            data_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        let d = Devices::open(&kcfg).unwrap();
        match d.handle(&Request::PairStart {
            name: "phone".into(),
            preset: "user".into(),
        }) {
            Response::Pairing {
                ticket_id, link, ..
            } => {
                assert_eq!(ticket_id.len(), 64);
                assert!(link.starts_with("vynkor://pair?"));
            }
            // no usable LAN address on this machine: the refusal names it
            Response::Error { message } => assert!(message.contains("LAN"), "{message}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            d.handle(&Request::PairStart {
                name: "x".into(),
                preset: "root".into()
            }),
            Response::Error { .. }
        ));
    }

    #[test]
    fn expired_ticket_reports_expired() {
        let dir = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        let long_ago = now_secs() - 1000;
        let t = d
            .pairing
            .tickets()
            .issue_at(long_ago, 10, None, "ws://h/ws".into())
            .unwrap();
        let r = d.handle(&Request::PairStatus {
            ticket_id: ticket_id(&t.ticket),
        });
        assert_eq!(
            r,
            Response::PairState {
                state: "expired".into(),
                device_id: None
            }
        );
    }

    #[test]
    fn grants_add_remove_preset() {
        let dir = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        let id = pair_one(&d, "phone", "user");
        let grants_of = |d: &Devices| -> Vec<String> {
            let (rows, _) = rows(d.handle(&Request::DeviceList));
            rows[0]["grants"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(grants_of(&d).len(), 3);
        let set = |preset: Option<&str>, add: &[&str], remove: &[&str]| {
            d.handle(&Request::DeviceGrants {
                id: id.clone(),
                preset: preset.map(Into::into),
                add: add.iter().map(|s| s.to_string()).collect(),
                remove: remove.iter().map(|s| s.to_string()).collect(),
            })
        };
        assert!(matches!(
            set(None, &["devices.manage"], &["plugins.control"]),
            Response::Ok { .. }
        ));
        let g = grants_of(&d);
        assert!(g.contains(&"devices.manage".to_string()));
        assert!(!g.contains(&"plugins.control".to_string()));
        assert!(matches!(set(Some("guest"), &[], &[]), Response::Ok { .. }));
        assert!(grants_of(&d).is_empty());
        assert!(matches!(set(Some("owner"), &[], &[]), Response::Ok { .. }));
        assert_eq!(grants_of(&d).len(), 5);
        // bad names and unknown devices are refused, nothing changes
        assert!(matches!(set(None, &["root"], &[]), Response::Error { .. }));
        assert!(matches!(set(Some("god"), &[], &[]), Response::Error { .. }));
        assert_eq!(grants_of(&d).len(), 5);
        assert!(matches!(
            d.handle(&Request::DeviceGrants {
                id: "dev-nope".into(),
                preset: None,
                add: vec![],
                remove: vec![]
            }),
            Response::Error { .. }
        ));
    }

    #[test]
    fn revoke_works_and_remove_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        let id = pair_one(&d, "phone", "user");
        // the store is what the kernel checks on every request
        assert!(d.store.active_secret(&id).unwrap().is_some());
        assert!(matches!(
            d.handle(&Request::DeviceRevoke { id: id.clone() }),
            Response::Ok { .. }
        ));
        assert!(d.store.active_secret(&id).is_err());
        assert!(matches!(
            d.handle(&Request::DeviceRemove { id: id.clone() }),
            Response::Ok { .. }
        ));
        assert!(matches!(
            d.handle(&Request::DeviceRemove { id }),
            Response::Error { .. }
        ));
        assert!(rows(d.handle(&Request::DeviceList)).0.is_empty());
    }

    #[test]
    fn open_needs_a_secret() {
        let kcfg = Config {
            jwt_secret: None,
            ..Default::default()
        };
        assert!(Devices::open(&kcfg).is_none());
    }

    #[test]
    fn unreadable_row_reported() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let d = devices(dir.path());
        pair_one(&d, "phone", "user");
        // a row sealed with another jwt_secret, spliced into the same file
        let foreign = Devices::open(&Config {
            jwt_secret: Some("another-secret-another-secret-another".into()),
            data_dir: other.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();
        pair_one(&foreign, "ghost", "user");
        let read = |p: &std::path::Path| -> Vec<serde_json::Value> {
            serde_json::from_str(&std::fs::read_to_string(p.join("devices.json")).unwrap()).unwrap()
        };
        let mut all = read(dir.path());
        all.extend(read(other.path()));
        std::fs::write(
            dir.path().join("devices.json"),
            serde_json::to_string(&all).unwrap(),
        )
        .unwrap();
        let (rows, unreadable) = rows(d.handle(&Request::DeviceList));
        assert_eq!(unreadable, 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "phone");
    }

    #[test]
    fn a_kernel_only_this_computer_reaches_makes_no_local_link() {
        let dir = tempfile::tempdir().unwrap();
        let local = Request::PairVia {
            name: String::new(),
            preset: "user".into(),
            relay: false,
        };
        let open = |role, bind: Option<&str>| {
            Devices::open(&Config {
                jwt_secret: Some(SECRET.into()),
                data_dir: dir.path().to_path_buf(),
                role,
                bind: bind.map(String::from),
                ..Default::default()
            })
            .unwrap()
        };
        for d in [
            open(Role::Client, None),
            open(Role::Host, Some("127.0.0.1")),
        ] {
            match d.handle(&local) {
                Response::Error { message } => assert_eq!(message, NO_LAN),
                other => panic!("{other:?}"),
            }
            let Response::Relay { data } = d.handle(&Request::RelayGet) else {
                panic!("not a relay view");
            };
            assert_eq!(data["lan"], false);
        }
        assert!(open(Role::Host, None).lan && open(Role::Client, Some("0.0.0.0")).lan);
    }
}
