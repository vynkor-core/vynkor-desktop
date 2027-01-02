//! what the Devices screen shows, as plain data: no Slint in here.
//!
//! Host role: the paired devices, and a pairing dialog whose QR lives only
//! while its ticket does. Client role: the host and the state of the link.
//! A pairing link is a secret: it sits in memory while the dialog is open and
//! is dropped when the ticket is used, expires, or the dialog closes.

use std::time::{Duration, Instant};

use ipc_local::{Event, Request, Response};
use qrcode::QrCode;
use slint::{Rgba8Pixel, SharedPixelBuffer};

/// calls of the device reach the internet through this computer; in no ready-made set
pub const HOST_NETWORK: &str = "host.network";

/// the order the permission checkboxes use
pub const GRANTS: [&str; 6] = [
    "plugins.view",
    "plugins.logs",
    "plugins.control",
    "plugins.install",
    "devices.manage",
    HOST_NETWORK,
];

const OWNER: [&str; 5] = [
    "plugins.view",
    "plugins.logs",
    "plugins.control",
    "plugins.install",
    "devices.manage",
];

const USER: [&str; 3] = ["plugins.view", "plugins.logs", "plugins.control"];

/// the device list is re-read this often while the screen is open
pub const LIST_EVERY: Duration = Duration::from_secs(5);
/// the cloud is asked over the internet, so less often
pub const CLOUD_EVERY: Duration = Duration::from_secs(20);
/// the ticket is asked about this often, only while its QR is on screen
pub const POLL_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    /// `active|revoked|expired`
    pub status: String,
    pub grants: Vec<String>,
    /// connected right now; `None` when the kernel did not say
    pub online: Option<bool>,
    /// unix seconds, 0 when never seen
    pub last_seen: u64,
    /// unix seconds of the pairing, 0 when not known
    pub created: u64,
    /// `android`, `linux`, …; empty until the device has said it
    pub os: String,
    pub os_version: String,
    pub model: String,
    /// like `Asia/Tashkent`
    pub zone: String,
}

/// `Android 16`; a system without a known name says nothing
fn os_text(os: &str, version: &str) -> String {
    let name = match os {
        "android" => "Android",
        "ios" => "iOS",
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        _ => return String::new(),
    };
    format!("{name} {version}").trim_end().to_string()
}

/// the city a time zone is named after, `""` for `UTC` and the like
fn zone_city(zone: &str) -> String {
    match zone.split_once('/') {
        None | Some(("Etc", _)) => String::new(),
        Some((_, rest)) => {
            let city = rest.rsplit('/').next().unwrap_or(rest).replace('_', " ");
            crate::i18n::tr(&city)
        }
    }
}

fn added(unix: u64) -> Option<String> {
    let day = crate::account::date(i64::try_from(unix).ok()?);
    (unix > 0).then(|| crate::i18n::trf("Added {}", &[&day]))
}

fn sentence(parts: impl IntoIterator<Item = String>) -> String {
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    parts.join(", ")
}

/// what the account has in Vynkor Cloud: its server, then its devices
#[derive(Debug, Clone, PartialEq)]
pub struct CloudRow {
    pub name: String,
    /// the hosted server, not a device
    pub server: bool,
    pub online: bool,
    /// the server's state in words
    pub state: String,
    /// unix seconds
    pub last_seen: u64,
    /// unix seconds of the sign-in, 0 when the server does not say
    pub created: u64,
    pub os: String,
}

impl CloudRow {
    /// what is known about it, in one line
    pub fn about(&self) -> String {
        sentence([
            os_text(&self.os, ""),
            added(self.created).unwrap_or_default(),
        ])
    }

    pub fn state_text(&self, unix: u64) -> String {
        use crate::i18n::{ago, tr, trf};
        if self.online {
            tr("Online")
        } else if !self.state.is_empty() {
            self.state.clone()
        } else if self.last_seen > 0 {
            let when = ago(unix.saturating_sub(self.last_seen));
            trf("Offline, seen {}", &[&when])
        } else {
            tr("Offline")
        }
    }
}

/// `/api/account/devices` and the server; this computer is already on the screen
fn cloud_rows(data: &serde_json::Value) -> Vec<CloudRow> {
    let server = &data["server"];
    let mut rows = Vec::new();
    if server.is_object() {
        rows.push(CloudRow {
            name: crate::i18n::tr("Your server"),
            server: true,
            online: server["state"] == "running",
            state: crate::account::server_state(server),
            last_seen: 0,
            created: 0,
            os: String::new(),
        });
    }
    let devices = data["devices"].as_array().into_iter().flatten();
    rows.extend(devices.filter(|d| d["current"] != true).map(|d| CloudRow {
        name: match d["name"].as_str().map(str::trim) {
            Some(n) if !n.is_empty() => n.into(),
            _ => crate::i18n::tr("Device without a name"),
        },
        server: false,
        online: d["online"] == true,
        state: String::new(),
        last_seen: d["last_used_at"].as_u64().unwrap_or(0),
        created: d["created_at"].as_u64().unwrap_or(0),
        // the phone app signs in as `Vynkor Android · <model>`
        os: match d["name"].as_str() {
            Some(n) if n.starts_with("Vynkor Android") => "android".into(),
            _ => String::new(),
        },
    }));
    // connected ones first, then by the last use; the order of the rest is the server's
    rows.sort_by_key(|r| {
        (
            !r.online,
            !r.server,
            std::cmp::Reverse(offline_since(r.online, r.last_seen)),
        )
    });
    rows
}

/// the "last seen" that may order a list: a connected device is seen every moment, and the
/// list must not jump
fn offline_since(online: bool, last_seen: u64) -> u64 {
    if online {
        0
    } else {
        last_seen
    }
}

/// connected ones on top, then those seen last; revoked and expired ones at the end
fn sort_rows(rows: &mut [DeviceRow]) {
    rows.sort_by_key(|r| {
        let online = r.online == Some(true) && r.status == "active";
        (
            !online,
            r.status != "active",
            std::cmp::Reverse(offline_since(online, r.last_seen)),
        )
    });
}

impl DeviceRow {
    /// `Android 16, Google Pixel 6 Pro`
    pub fn system(&self) -> String {
        sentence([os_text(&self.os, &self.os_version), self.model.clone()])
    }

    /// `Added 24.12.2026, time zone of Tashkent`
    pub fn origin(&self) -> String {
        let city = zone_city(&self.zone);
        let near = if city.is_empty() {
            city
        } else {
            crate::i18n::trf("time zone: {}", &[&city])
        };
        sentence([added(self.created).unwrap_or_default(), near])
    }

    /// `online|offline|unknown|revoked|expired` and its words
    pub fn state(&self, unix: u64) -> (&'static str, String) {
        use crate::i18n::{ago, tr, trf};
        match (self.status.as_str(), self.online) {
            ("revoked", _) => ("revoked", tr("Revoked")),
            ("expired", _) => ("expired", tr("Expired")),
            (_, Some(true)) => ("online", tr("Online")),
            (_, Some(false)) if self.last_seen > 0 => {
                let when = ago(unix.saturating_sub(self.last_seen));
                ("offline", trf("Offline, seen {}", &[&when]))
            }
            (_, Some(false)) => ("offline", tr("Offline")),
            (_, None) => ("unknown", tr("Paired")),
        }
    }

    /// `guest|user|owner`, or `custom` for any other set
    pub fn preset(&self) -> &'static str {
        let has = |g: &str| self.grants.iter().any(|x| x == g);
        // given apart from the sets, so it does not make another one
        let n = self.grants.iter().filter(|g| *g != HOST_NETWORK).count();
        if n == 0 {
            "guest"
        } else if n == OWNER.len() && OWNER.iter().all(|g| has(g)) {
            "owner"
        } else if n == USER.len() && USER.iter().all(|g| has(g)) {
            "user"
        } else {
            "custom"
        }
    }
}

/// a grant as the permissions dialog names it; an unknown one as it is
pub fn grant_label(grant: &str) -> String {
    use crate::i18n::tr;
    match grant {
        "plugins.view" => tr("View plugins"),
        "plugins.logs" => tr("Read plugin logs"),
        "plugins.control" => tr("Start and stop plugins"),
        "plugins.install" => tr("Install plugins (reserved)"),
        "devices.manage" => tr("Manage devices"),
        HOST_NETWORK => tr("Internet through this computer"),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ticket {
    pub id: String,
    /// secret
    pub link: String,
    pub expires_at: u64,
    pub expired: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DevicesModel {
    /// `host|client`, empty until the first state event
    pub role: String,
    pub rows: Vec<DeviceRow>,
    pub unreadable: u32,
    pub error: String,
    /// the pairing dialog is open
    pub dialog: bool,
    pub creating: bool,
    pub generation: u64,
    pub ticket: Option<Ticket>,
    /// Vynkor Relay: `off|connecting|online|failed`
    pub relay: String,
    pub relay_error: String,
    /// phones in the local network can reach the kernel; not until it says so
    pub lan: bool,
    /// the Vynkor Cloud server and the devices of the account
    pub cloud: Vec<CloudRow>,
    // client role
    pub host: String,
    pub health: String,
    pub diagnosis: String,
    refresh: bool,
    last_list: Option<Instant>,
    last_poll: Option<Instant>,
    last_cloud: Option<Instant>,
}

impl DevicesModel {
    pub fn apply_event(&mut self, ev: &Event) {
        if let Event::State {
            role,
            health,
            host,
            diagnosis,
            ..
        } = ev
        {
            self.role.clone_from(role);
            self.health.clone_from(health);
            self.host.clone_from(host);
            self.diagnosis.clone_from(diagnosis);
        }
    }

    pub fn begin_pair(&mut self) -> Option<u64> {
        if !self.dialog || self.creating || self.ticket.is_some() {
            return None;
        }
        self.creating = true;
        self.error.clear();
        Some(self.generation)
    }

    pub fn apply_pair(&mut self, generation: u64, response: Response) {
        if generation != self.generation || !self.dialog {
            return;
        }
        self.creating = false;
        self.apply_response(response);
    }

    /// the answer to a request this screen sent
    pub fn apply_response(&mut self, resp: Response) {
        match resp {
            Response::Devices { rows, unreadable } => {
                self.rows = rows.iter().map(row_from_json).collect();
                sort_rows(&mut self.rows);
                self.unreadable = unreadable;
            }
            Response::Relay { data } => {
                let s = |k: &str| data[k].as_str().unwrap_or_default().to_string();
                (self.relay, self.relay_error) = (s("state"), s("error"));
                self.lan = data["lan"] == true;
            }
            Response::Cloud { data } => {
                self.cloud = cloud_rows(&data);
            }
            Response::Pairing {
                ticket_id,
                link,
                expires_at,
            } => {
                // the dialog was closed while the request ran: the link goes nowhere
                if self.dialog {
                    self.error.clear();
                    self.ticket = Some(Ticket {
                        id: ticket_id,
                        link,
                        expires_at,
                        expired: false,
                    });
                    self.last_poll = None;
                    // it may have just turned Relay on
                    self.refresh = true;
                }
            }
            Response::PairState { state, .. } => match state.as_str() {
                "paired" => {
                    self.dialog = false;
                    self.ticket = None;
                    self.refresh = true;
                }
                "expired" => self.expire(),
                _ => {}
            },
            Response::Ok { .. } => {
                self.error.clear();
                self.refresh = true;
            }
            Response::Error { message } => {
                self.error = message;
                self.refresh = true;
            }
            _ => {}
        }
    }

    /// the answer comes after the relay's: show what was asked for meanwhile
    pub fn relay_asked(&mut self, on: bool) {
        self.error.clear();
        self.relay = if on { "connecting" } else { "off" }.into();
        self.refresh = true;
    }

    pub fn open_dialog(&mut self) {
        self.error.clear();
        self.generation = self.generation.wrapping_add(1);
        self.creating = false;
        self.dialog = true;
        self.ticket = None;
        self.last_poll = None;
    }

    pub fn close_dialog(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.creating = false;
        self.dialog = false;
        self.ticket = None;
    }

    /// the ticket is spent or gone: the QR and the link with it
    fn expire(&mut self) {
        if let Some(t) = &mut self.ticket {
            t.expired = true;
            t.link.clear();
        }
    }

    fn live_ticket(&self) -> Option<&Ticket> {
        self.ticket.as_ref().filter(|t| !t.expired)
    }

    /// what to ask the app right now; `unix` is the wall clock in seconds
    pub fn due(&mut self, now: Instant, unix: u64, visible: bool) -> Vec<Request> {
        if self.live_ticket().is_some_and(|t| unix >= t.expires_at) {
            self.expire();
        }
        if !visible || self.role != "host" {
            return vec![];
        }
        let mut out = vec![];
        let stale = self
            .last_list
            .is_none_or(|at| now.duration_since(at) >= LIST_EVERY);
        if self.refresh || stale {
            self.refresh = false;
            self.last_list = Some(now);
            out.push(Request::DeviceList);
            out.push(Request::RelayGet);
        }
        let stale = self
            .last_cloud
            .is_none_or(|at| now.duration_since(at) >= CLOUD_EVERY);
        if stale {
            self.last_cloud = Some(now);
            out.push(Request::CloudDevices);
        }
        if self.dialog {
            let due = self
                .last_poll
                .is_none_or(|at| now.duration_since(at) >= POLL_EVERY);
            if let (true, Some(t)) = (due, self.live_ticket()) {
                out.push(Request::PairStatus {
                    ticket_id: t.id.clone(),
                });
                self.last_poll = Some(now);
            }
        }
        out
    }

    /// `m:ss` left on the ticket, or why there is no QR
    pub fn countdown(&self, unix: u64) -> String {
        match &self.ticket {
            None => String::new(),
            Some(t) if t.expired => crate::i18n::tr("Expired — create a new link"),
            Some(t) => {
                let left = t.expires_at.saturating_sub(unix);
                format!("{}:{:02}", left / 60, left % 60)
            }
        }
    }

    /// the client card's headline and detail
    pub fn link_text(&self) -> (String, String) {
        match self.health.as_str() {
            "ok" => (crate::i18n::tr("Connected"), self.host.clone()),
            "connecting" => (crate::i18n::tr("Connecting…"), self.host.clone()),
            _ => (
                crate::i18n::tr("Not connected"),
                if self.diagnosis.is_empty() {
                    crate::i18n::tr("The host cannot be reached.")
                } else {
                    self.diagnosis.clone()
                },
            ),
        }
    }

    pub fn unreadable_text(&self) -> String {
        match self.unreadable {
            0 => String::new(),
            n => crate::i18n::trn("{n} entry unreadable", "{n} entries unreadable", n as u64),
        }
    }
}

fn row_from_json(v: &serde_json::Value) -> DeviceRow {
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    DeviceRow {
        id: s("id"),
        name: s("name"),
        status: s("status"),
        online: v["online"].as_bool(),
        last_seen: v["last_seen"].as_u64().unwrap_or(0),
        created: v["created_at"].as_u64().unwrap_or(0),
        os: s("os"),
        os_version: s("os_version"),
        model: s("model"),
        zone: s("zone"),
        grants: v["grants"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|g| g.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// the link as a QR code: 4 px modules, a 4-module quiet zone. Always dark on
/// light, even in the dark theme: scanners expect it
pub fn qr_image(link: &str) -> SharedPixelBuffer<Rgba8Pixel> {
    const MODULE: u32 = 4;
    const QUIET: u32 = 4;
    let Ok(code) = QrCode::new(link) else {
        // too long for any symbol: a blank tile rather than a wrong code
        return SharedPixelBuffer::new(MODULE, MODULE);
    };
    let n = code.width() as u32;
    let side = (n + 2 * QUIET) * MODULE;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
    let light = Rgba8Pixel::new(255, 255, 255, 255);
    let dark = Rgba8Pixel::new(0, 0, 0, 255);
    let colors = code.to_colors();
    for (i, px) in buf.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i as u32 % side / MODULE, i as u32 / side / MODULE);
        let inside = (QUIET..QUIET + n).contains(&x) && (QUIET..QUIET + n).contains(&y);
        let is_dark =
            inside && colors[((y - QUIET) * n + (x - QUIET)) as usize] == qrcode::Color::Dark;
        *px = if is_dark { dark } else { light };
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(role: &str, health: &str, host: &str, diagnosis: &str) -> Event {
        Event::State {
            role: role.into(),
            health: health.into(),
            title: String::new(),
            body: String::new(),
            listening: false,
            voice: String::new(),
            last_reply: String::new(),
            host: host.into(),
            diagnosis: diagnosis.into(),
            first_run: false,
            onboarding: String::new(),
        }
    }

    fn pairing(id: &str, expires_at: u64) -> Response {
        Response::Pairing {
            ticket_id: id.into(),
            link: "vynkor://pair?z=1&d=abc".into(),
            expires_at,
        }
    }

    fn host() -> DevicesModel {
        let mut m = DevicesModel::default();
        m.apply_event(&state("host", "ok", "", ""));
        m
    }

    #[test]
    fn the_state_is_the_connection_not_the_permission() {
        let row = |v: serde_json::Value| row_from_json(&v).state(1_000);
        let is = |v, kind: &str, text: &str| assert_eq!(row(v), (kind_of(kind), text.to_string()));
        fn kind_of(k: &str) -> &'static str {
            ["online", "offline", "unknown", "revoked", "expired"]
                .into_iter()
                .find(|x| *x == k)
                .unwrap()
        }
        use serde_json::json;
        is(
            json!({"status":"active","online":true,"last_seen":990}),
            "online",
            "Online",
        );
        is(
            json!({"status":"active","online":false}),
            "offline",
            "Offline",
        );
        is(
            json!({"status":"active","online":false,"last_seen":700}),
            "offline",
            "Offline, seen 5 min ago",
        );
        is(json!({"status":"active"}), "unknown", "Paired");
        is(
            json!({"status":"revoked","online":true}),
            "revoked",
            "Revoked",
        );
        is(
            json!({"status":"expired","online":false}),
            "expired",
            "Expired",
        );
    }

    #[test]
    fn connected_devices_come_first_and_the_list_does_not_jump() {
        use serde_json::json;
        let mut m = host();
        let row = |id: &str, status: &str, online: bool, seen: u64| json!({"id": id, "status": status, "online": online, "last_seen": seen});
        let order = |m: &DevicesModel| m.rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        let list = |a, b| Response::Devices {
            rows: vec![
                row("gone", "revoked", true, 999),
                row("old", "active", false, 10),
                row("recent", "active", false, 50),
                row("a", "active", true, a),
                row("b", "active", true, b),
            ],
            unreadable: 0,
        };
        m.apply_response(list(100, 200));
        assert_eq!(order(&m), ["a", "b", "recent", "old", "gone"]);
        m.apply_response(list(300, 200));
        assert_eq!(order(&m), ["a", "b", "recent", "old", "gone"]);

        m.apply_response(Response::Cloud {
            data: json!({"server": {"state": "stopped"}, "devices": [
                {"name": "Old", "online": false, "last_used_at": 5},
                {"name": "Vynkor Android · Pixel", "online": false, "last_used_at": 9, "created_at": 1_798_104_000},
                {"name": "Laptop", "online": true, "last_used_at": 1},
            ]}),
        });
        let names: Vec<&str> = m.cloud.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["Laptop", "Your server", "Vynkor Android · Pixel", "Old"]
        );
        assert_eq!(m.cloud[2].about(), "Android, Added 24.12.2026");
        assert_eq!(m.cloud[3].about(), "");
    }

    #[test]
    fn a_device_says_what_it_is_and_where_from() {
        use serde_json::json;
        let r = row_from_json(
            &json!({"os": "android", "os_version": "16", "model": "Google Pixel 6 Pro",
            "created_at": 1_798_104_000, "zone": "Asia/Tashkent"}),
        );
        assert_eq!(r.system(), "Android 16, Google Pixel 6 Pro");
        assert_eq!(r.origin(), "Added 24.12.2026, time zone: Tashkent");
        let r = row_from_json(&json!({"os": "unspecified", "zone": "Etc/UTC"}));
        assert_eq!((r.system(), r.origin()), (String::new(), String::new()));
        assert_eq!(zone_city("America/Argentina/Buenos_Aires"), "Buenos Aires");
        crate::i18n::set(crate::i18n::Lang::Ru);
        assert_eq!(zone_city("Asia/Tashkent"), "Ташкент");
    }

    #[test]
    fn closed_dialog_ignores_late_qr_and_double_clicks() {
        let mut d = DevicesModel::default();
        d.open_dialog();
        let first = d.begin_pair().unwrap();
        assert!(d.begin_pair().is_none());
        d.close_dialog();
        d.open_dialog();
        let second = d.begin_pair().unwrap();
        d.apply_pair(
            first,
            Response::Pairing {
                ticket_id: "old".into(),
                link: "old".into(),
                expires_at: 1,
            },
        );
        assert!(d.ticket.is_none() && d.creating);
        d.apply_pair(
            second,
            Response::Error {
                message: "offline".into(),
            },
        );
        assert!(!d.creating);
        assert!(d.begin_pair().is_some());
    }

    #[test]
    fn qr_encodes_link() {
        let link = "vynkor://pair?z=1&d=eJxLy8kvSk0uSS3KzSwuLU4t0UstSsxJSS3SS87PBQBd9g3E";
        let img = qr_image(link);
        let modules = QrCode::new(link).unwrap().width() as u32;
        assert_eq!(img.width(), (modules + 8) * 4);
        assert_eq!(img.width(), img.height());
        let px = img.as_slice();
        let dark = px.iter().filter(|p| p.r < 128).count();
        assert!(dark > 0, "has dark modules");
        assert!(dark < px.len() / 2, "mostly light");
        // the quiet zone is light all around: first row and first column
        let w = img.width() as usize;
        assert!(px[..w].iter().all(|p| p.r > 128));
        assert!((0..w).all(|y| px[y * w].r > 128));
    }

    #[test]
    fn qr_matches_the_reference_encoder_width() {
        // the same link through `qrencode` has the same version; its symbol is
        // 17 + 4 * version modules wide
        let link = "vynkor://pair?z=1&d=".to_string() + &"A".repeat(300);
        let modules = QrCode::new(&link).unwrap().width();
        assert_eq!((modules - 17) % 4, 0);
    }

    #[test]
    fn expired_replaces_qr() {
        let mut m = host();
        m.open_dialog();
        m.apply_response(pairing("t1", 1_000));
        assert!(!m.ticket.as_ref().unwrap().expired);
        // the ticket runs out while the QR is on screen
        let _ = m.due(Instant::now(), 1_001, true);
        let t = m.ticket.as_ref().unwrap();
        assert!(t.expired);
        assert!(t.link.is_empty(), "the secret is gone with the QR");
        assert_eq!(m.countdown(1_001), "Expired — create a new link");
        // the host saying so does the same
        let mut m = host();
        m.open_dialog();
        m.apply_response(pairing("t2", 9_999_999_999));
        m.apply_response(Response::PairState {
            state: "expired".into(),
            device_id: None,
        });
        assert!(m.ticket.as_ref().unwrap().expired);
        assert!(m.dialog);
    }

    #[test]
    fn hidden_screen_drops_expired_secret_without_polling() {
        let mut m = host();
        m.open_dialog();
        m.apply_response(pairing("hidden", 100));
        assert!(m.due(Instant::now(), 100, false).is_empty());
        let ticket = m.ticket.unwrap();
        assert!(ticket.expired && ticket.link.is_empty());
    }

    #[test]
    fn paired_closes_dialog_and_refreshes() {
        let mut m = host();
        let t0 = Instant::now();
        m.open_dialog();
        m.apply_response(pairing("t1", 9_999_999_999));
        let first = m.due(t0, 10, true);
        assert!(first.contains(&Request::DeviceList));
        // nothing is stale a moment later
        assert!(!m
            .due(t0 + Duration::from_millis(100), 10, true)
            .contains(&Request::DeviceList));
        m.apply_response(Response::PairState {
            state: "paired".into(),
            device_id: Some("dev-1".into()),
        });
        assert!(!m.dialog);
        assert!(m.ticket.is_none());
        // the list is asked for again at once
        assert!(m
            .due(t0 + Duration::from_millis(200), 10, true)
            .contains(&Request::DeviceList));
    }

    #[test]
    fn client_shows_diagnosis() {
        let mut m = DevicesModel::default();
        m.apply_event(&state(
            "client",
            "down",
            "100.64.0.2:7777",
            "Tailscale is not running — Start Tailscale.",
        ));
        let (head, detail) = m.link_text();
        assert_eq!(head, "Not connected");
        assert!(detail.contains("Tailscale"), "{detail}");
        assert_eq!(m.host, "100.64.0.2:7777");
        // a client never asks for devices
        assert!(m.due(Instant::now(), 0, true).is_empty());
        m.apply_event(&state("client", "ok", "100.64.0.2:7777", ""));
        assert_eq!(m.link_text().0, "Connected");
        // not even a blank when the link is down without words
        m.apply_event(&state("client", "down", "h:1", ""));
        assert!(!m.link_text().1.is_empty());
    }

    #[test]
    fn polling_only_while_dialog_open() {
        let mut m = host();
        let t0 = Instant::now();
        let polls = |v: &[Request]| {
            v.iter()
                .filter(|r| matches!(r, Request::PairStatus { .. }))
                .count()
        };
        // no dialog, no ticket: no polling
        assert_eq!(polls(&m.due(t0, 10, true)), 0);
        // a form without a ticket yet: none either
        m.open_dialog();
        assert_eq!(polls(&m.due(t0 + Duration::from_secs(3), 10, true)), 0);
        m.apply_response(pairing("t1", 9_999_999_999));
        assert_eq!(polls(&m.due(t0 + Duration::from_secs(4), 10, true)), 1);
        // not again before the interval
        assert_eq!(polls(&m.due(t0 + Duration::from_secs(5), 10, true)), 0);
        assert_eq!(polls(&m.due(t0 + Duration::from_secs(6), 10, true)), 1);
        // the window is hidden: silence
        assert_eq!(polls(&m.due(t0 + Duration::from_secs(9), 10, false)), 0);
        // closing the dialog ends it, and drops the secret
        m.close_dialog();
        assert!(m.ticket.is_none());
        assert_eq!(polls(&m.due(t0 + Duration::from_secs(12), 10, true)), 0);
    }

    #[test]
    fn unreadable_entries_are_counted() {
        let mut m = host();
        m.apply_response(Response::Devices {
            rows: vec![serde_json::json!({"id":"d","name":"phone","status":"active","grants":["plugins.view","plugins.logs","plugins.control"]})],
            unreadable: 1,
        });
        assert_eq!(m.rows.len(), 1);
        assert_eq!(m.rows[0].preset(), "user");
        assert_eq!(m.unreadable_text(), "1 entry unreadable");
        m.apply_response(Response::Devices {
            rows: vec![],
            unreadable: 3,
        });
        assert_eq!(m.unreadable_text(), "3 entries unreadable");
        m.apply_response(Response::Devices {
            rows: vec![],
            unreadable: 0,
        });
        assert_eq!(m.unreadable_text(), "");
    }

    #[test]
    fn every_grant_has_a_name_in_words() {
        for g in GRANTS {
            assert_ne!(grant_label(g), g);
        }
    }

    #[test]
    fn presets_are_recognised_from_grants() {
        let row = |g: &[&str]| DeviceRow {
            online: None,
            last_seen: 0,
            created: 0,
            os: String::new(),
            os_version: String::new(),
            model: String::new(),
            zone: String::new(),
            id: "d".into(),
            name: "n".into(),
            status: "active".into(),
            grants: g.iter().map(|s| s.to_string()).collect(),
        };
        assert_eq!(row(&[]).preset(), "guest");
        assert_eq!(row(&GRANTS).preset(), "owner");
        assert_eq!(row(&OWNER).preset(), "owner");
        assert_eq!(row(&[HOST_NETWORK]).preset(), "guest");
        assert_eq!(row(&["plugins.view"]).preset(), "custom");
        assert_eq!(
            row(&["devices.manage", "plugins.view", "plugins.logs"]).preset(),
            "custom"
        );
    }

    #[test]
    fn errors_show_until_the_next_success() {
        let mut m = host();
        m.apply_response(Response::Error {
            message: "no device x".into(),
        });
        assert_eq!(m.error, "no device x");
        m.apply_response(Response::Ok {
            message: "revoked d".into(),
        });
        assert!(m.error.is_empty());
    }

    #[test]
    fn the_cloud_shows_the_server_and_the_other_devices() {
        let mut m = DevicesModel::default();
        m.apply_response(Response::Cloud {
            data: serde_json::json!({
                "server": {"state": "stopped"},
                "devices": [
                    {"name": "This laptop", "current": true, "online": true},
                    {"name": "Phone", "current": false, "online": true, "last_used_at": 5},
                    {"name": " ", "online": false, "last_used_at": null},
                ]
            }),
        });
        let seen: Vec<_> = m
            .cloud
            .iter()
            .map(|r| (r.name.as_str(), r.server, r.state_text(100)))
            .collect();
        assert_eq!(
            seen,
            [
                ("Phone", false, "Online".to_string()),
                ("Your server", true, "Stopped".to_string()),
                ("Device without a name", false, "Offline".to_string()),
            ]
        );
        // signed out: nothing
        m.apply_response(Response::Cloud {
            data: serde_json::json!({"devices": [], "server": null}),
        });
        assert!(m.cloud.is_empty());
    }
}
