//! connection diagnosis (bridge status -> user copy) and the policy for when
//! a change is worth an os notification.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use platform::Platform;
use tokio::sync::watch;
use vynkor::bridge::{BridgeFailure, BridgeStatus, TransportKind};
use vynkor::utils::config::{Config, TransportConfig};

use crate::config::AppRole;

pub use platform::Health;

/// a drop shorter than this never reaches the user
pub const NOTIFY_GRACE: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_secs(1);

/// bridge status -> app state -> notifications and `out` (read by ctl and
/// `run_tray`); ends when the kernel's status sender is gone
pub async fn run_status(
    role: AppRole,
    host: String,
    mut bridge: watch::Receiver<BridgeStatus>,
    platform: Arc<dyn Platform>,
    out: watch::Sender<AppState>,
) {
    let mut tracker = StatusTracker::new(NOTIFY_GRACE);
    let mut tick = tokio::time::interval(TICK);
    loop {
        let s = bridge.borrow_and_update().clone();
        // only a network failure asks the os (getifaddrs) about tailscale
        let facts = LocalFacts {
            tailscale_up: matches!(s, BridgeStatus::Failed { .. }) && platform.tailscale_up(),
        };
        let state = diagnose(role, &s, &host, &facts);
        match tracker.observe(Instant::now(), &state) {
            Some(Notify::Loss { title, body }) => platform.notify(&title, &body, true),
            Some(Notify::Restored { body }) => {
                let title =
                    blocks::lang::current().pick("Connection restored", "Связь восстановлена");
                platform.notify(title, &body, false)
            }
            None => {}
        }
        out.send_replace(state);
        tokio::select! {
            r = bridge.changed() => if r.is_err() { return },
            _ = tick.tick() => {}
        }
    }
}

/// the tray icon and tooltip: connection state, plus the voice phase while
/// not idle. Outlives `run_status`, which ends at once in host role
pub async fn run_tray(
    platform: Arc<dyn Platform>,
    mut state: watch::Receiver<AppState>,
    mut voice: watch::Receiver<crate::voice::VoiceStatus>,
) {
    let (mut state_live, mut voice_live) = (true, true);
    loop {
        let s = state.borrow_and_update().clone();
        let tip = match voice.borrow_and_update().tooltip() {
            Some(v) => format!("{} — {v}", s.summary()),
            None => s.summary(),
        };
        platform.set_tray(s.health, &tip);
        tokio::select! {
            r = state.changed(), if state_live => state_live = r.is_ok(),
            r = voice.changed(), if voice_live => voice_live = r.is_ok(),
            else => return,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub role: AppRole,
    pub health: Health,
    pub title: String,
    pub body: String,
    pub transport: Option<TransportKind>,
    /// `host:port` the copy talks about; empty in host role
    pub host: String,
}

impl AppState {
    /// `title — body`, or the title alone
    pub fn summary(&self) -> String {
        if self.body.is_empty() {
            self.title.clone()
        } else {
            format!("{} — {}", self.title, self.body)
        }
    }
}

/// what chat and voice call on a host; without them every turn fails
const HOST_NEEDS: [&str; 2] = ["agent", "ai"];

/// the start-up warning for a host whose kernel config lacks the assistant
/// plugins, given the configured plugin ids; None when nothing is missing
/// or this is a client (its host answers)
pub fn host_plugins_warning(role: AppRole, plugin_ids: &[String]) -> Option<String> {
    if role != AppRole::Host {
        return None;
    }
    let missing: Vec<&str> = HOST_NEEDS
        .into_iter()
        .filter(|need| !plugin_ids.iter().any(|id| id == need))
        .collect();
    let tail = "or every request ends in \"action not found\".";
    match missing.as_slice() {
        [] => None,
        [one] => Some(format!(
            "Chat and voice need the {one} plugin, and this host's kernel config has none. \
             Install it in Store or add it to the config, {tail}"
        )),
        _ => Some(format!(
            "Chat and voice need the agent and ai plugins, and this host's kernel config has \
             neither. Install them in Store or add them to the config, {tail}"
        )),
    }
}

pub struct LocalFacts {
    pub tailscale_up: bool,
}

pub fn diagnose(role: AppRole, s: &BridgeStatus, host: &str, facts: &LocalFacts) -> AppState {
    let state = |health, title: String, body: String, transport| AppState {
        role,
        health,
        title,
        body,
        transport,
        host: host.to_string(),
    };
    let l = blocks::lang::current();
    if role == AppRole::Host {
        return state(
            Health::Ok,
            l.pick("Host is running", "Vynkor работает").into(),
            String::new(),
            None,
        );
    }
    match s {
        BridgeStatus::Connected { transport } => state(
            Health::Ok,
            l.fill("Connected to {}", "Подключено к {}", host),
            String::new(),
            Some(*transport),
        ),
        BridgeStatus::Connecting { transport } => state(
            Health::Connecting,
            l.pick("Connecting…", "Подключение…").into(),
            String::new(),
            Some(*transport),
        ),
        BridgeStatus::Disabled => state(
            Health::Down,
            l.pick("Bridge is not configured", "Подключение не настроено")
                .into(),
            l.pick(
                "The config has no bridge section.",
                "В настройках нет раздела bridge.",
            )
            .into(),
            None,
        ),
        BridgeStatus::Failed { kind, detail, .. } => {
            let (title, body) = failure_copy(*kind, detail, host, facts);
            state(Health::Down, title.into(), body, None)
        }
    }
}

fn failure_copy(
    kind: BridgeFailure,
    detail: &str,
    host: &str,
    facts: &LocalFacts,
) -> (&'static str, String) {
    use BridgeFailure::*;
    let l = blocks::lang::current();
    let network = matches!(kind, Unreachable | NoRoute | Timeout);
    if network && host_is_tailnet(host) && !facts.tailscale_up {
        return (
            l.pick("Tailscale is not running", "Tailscale не запущен"),
            l.fill(
                "Host {} is on your Tailscale network. Start Tailscale.",
                "Компьютер {} в вашей сети Tailscale. Запустите Tailscale.",
                host,
            ),
        );
    }
    match kind {
        Unreachable => (
            l.pick("Host unreachable", "Компьютер недоступен"),
            l.fill(
                "Cannot connect to {}. Check that the host is on.",
                "Нет связи с {}. Проверьте, что он включён.",
                host,
            ),
        ),
        NoRoute => (
            l.pick("No network path to host", "Нет пути до компьютера"),
            l.fill(
                "No route to {}. Check the network or VPN.",
                "Нет маршрута до {}. Проверьте сеть или VPN.",
                host,
            ),
        ),
        Timeout => (
            l.pick("Host not responding", "Компьютер не отвечает"),
            l.fill("{} stopped responding.", "{} перестал отвечать.", host),
        ),
        Tls => (
            l.pick("Host certificate mismatch", "Сертификат не совпадает"),
            l.fill(
                "The certificate of {} does not match the pinned one. Pair the device again.",
                "Сертификат {} не совпадает с сохранённым. Привяжите устройство заново.",
                host,
            ),
        ),
        Auth => (
            l.pick(
                "Host rejected this device",
                "Компьютер отклонил это устройство",
            ),
            l.pick(
                "The secret or token is wrong. Pair the device again.",
                "Неверный ключ. Привяжите устройство заново.",
            )
            .into(),
        ),
        Protocol => (
            l.pick("Connection to host broken", "Связь прервалась"),
            l.fill("Protocol error: {}", "Ошибка протокола: {}", detail),
        ),
        Unsupported => (
            l.pick("Transport not supported", "Способ связи не поддерживается"),
            detail.to_string(),
        ),
    }
}

/// `host` (`ip:port` or bare ip) is an IPv4 literal in 100.64.0.0/10
pub fn host_is_tailnet(host: &str) -> bool {
    let ip = host.rsplit_once(':').map_or(host, |(ip, _)| ip);
    ip.parse::<Ipv4Addr>().is_ok_and(platform::is_cgnat)
}

/// `host:port` of the first bridge transport; empty without a bridge
pub fn bridge_host(k: &Config) -> String {
    let Some(b) = &k.bridge else {
        return String::new();
    };
    let url = match b.effective_transports().into_iter().next() {
        Some(TransportConfig::Direct { url, .. } | TransportConfig::Relay { url, .. }) => url,
        None => return String::new(),
    };
    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, h)| h)
        .to_string()
}

pub enum Notify {
    Loss { title: String, body: String },
    Restored { body: String },
}

/// one notification per outage (plus one per change of cause), none for a
/// blip shorter than the grace, "restored" only after a shown loss
pub struct StatusTracker {
    grace: Duration,
    loss_since: Option<Instant>,
    shown: Option<String>,
}

impl StatusTracker {
    pub fn new(grace: Duration) -> Self {
        StatusTracker {
            grace,
            loss_since: None,
            shown: None,
        }
    }

    /// call on every status change and on a periodic tick
    pub fn observe(&mut self, now: Instant, s: &AppState) -> Option<Notify> {
        match s.health {
            Health::Ok => {
                self.loss_since = None;
                self.shown.take().map(|_| Notify::Restored {
                    body: s.host.clone(),
                })
            }
            // the bridge passes through Connecting between retries: still the same outage
            Health::Connecting => None,
            Health::Down => {
                let since = *self.loss_since.get_or_insert(now);
                if now.duration_since(since) < self.grace
                    || self.shown.as_deref() == Some(s.title.as_str())
                {
                    return None;
                }
                self.shown = Some(s.title.clone());
                Some(Notify::Loss {
                    title: s.title.clone(),
                    body: s.body.clone(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_without_assistant_plugins_is_warned() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            host_plugins_warning(AppRole::Host, &ids(&["mic", "sound"])).as_deref(),
            Some(
                "Chat and voice need the agent and ai plugins, and this host's \
                 kernel config has neither. Install them in Store or add them to \
                 the config, or every request ends in \"action not found\"."
            )
        );
        assert_eq!(
            host_plugins_warning(AppRole::Host, &ids(&["agent"])).as_deref(),
            Some(
                "Chat and voice need the ai plugin, and this host's kernel config \
                 has none. Install it in Store or add it to the config, or every \
                 request ends in \"action not found\"."
            )
        );
        assert_eq!(
            host_plugins_warning(AppRole::Host, &ids(&["agent", "ai"])),
            None
        );
        // a client relays to its host, which has its own
        assert_eq!(host_plugins_warning(AppRole::Client, &ids(&[])), None);
    }

    const HOST: &str = "10.0.0.5:8080";
    const TAILNET: &str = "100.101.1.2:8080";

    fn failed(kind: BridgeFailure, detail: &str) -> BridgeStatus {
        BridgeStatus::Failed {
            kind,
            detail: detail.into(),
            retry_in: Duration::from_secs(1),
        }
    }

    fn client(s: &BridgeStatus, host: &str, tailscale_up: bool) -> AppState {
        diagnose(AppRole::Client, s, host, &LocalFacts { tailscale_up })
    }

    fn copy(s: &BridgeStatus, host: &str, tailscale_up: bool) -> (String, String) {
        let a = client(s, host, tailscale_up);
        assert_eq!(a.health, Health::Down);
        (a.title, a.body)
    }

    fn pair(t: &str, b: &str) -> (String, String) {
        (t.into(), b.into())
    }

    #[test]
    fn diagnose_unreachable() {
        assert_eq!(
            copy(&failed(BridgeFailure::Unreachable, "x"), HOST, false),
            pair(
                "Host unreachable",
                "Cannot connect to 10.0.0.5:8080. Check that the host is on."
            )
        );
    }

    #[test]
    fn diagnose_tailscale_down() {
        for kind in [
            BridgeFailure::Unreachable,
            BridgeFailure::NoRoute,
            BridgeFailure::Timeout,
        ] {
            assert_eq!(
                copy(&failed(kind, "x"), TAILNET, false),
                pair(
                    "Tailscale is not running",
                    "Host 100.101.1.2:8080 is on your Tailscale network. Start Tailscale."
                )
            );
        }
        // tailscale up: the plain network copy
        assert_eq!(
            copy(&failed(BridgeFailure::Timeout, "x"), TAILNET, true).0,
            "Host not responding"
        );
        // not a network failure: tailscale is not the cause
        assert_eq!(
            copy(&failed(BridgeFailure::Auth, "x"), TAILNET, false).0,
            "Host rejected this device"
        );
    }

    #[test]
    fn diagnose_no_route() {
        assert_eq!(
            copy(&failed(BridgeFailure::NoRoute, "x"), HOST, false),
            pair(
                "No network path to host",
                "No route to 10.0.0.5:8080. Check the network or VPN."
            )
        );
    }

    #[test]
    fn diagnose_timeout() {
        assert_eq!(
            copy(&failed(BridgeFailure::Timeout, "x"), HOST, false),
            pair("Host not responding", "10.0.0.5:8080 stopped responding.")
        );
    }

    #[test]
    fn diagnose_tls() {
        assert_eq!(
            copy(&failed(BridgeFailure::Tls, "x"), HOST, false),
            pair(
                "Host certificate mismatch",
                "The certificate of 10.0.0.5:8080 does not match the pinned one. Pair the device again."
            )
        );
    }

    #[test]
    fn diagnose_auth() {
        assert_eq!(
            copy(&failed(BridgeFailure::Auth, "x"), HOST, false),
            pair(
                "Host rejected this device",
                "The secret or token is wrong. Pair the device again."
            )
        );
    }

    #[test]
    fn diagnose_protocol() {
        assert_eq!(
            copy(&failed(BridgeFailure::Protocol, "bad frame"), HOST, false),
            pair("Connection to host broken", "Protocol error: bad frame")
        );
    }

    #[test]
    fn diagnose_unsupported() {
        assert_eq!(
            copy(
                &failed(BridgeFailure::Unsupported, "relay later"),
                HOST,
                false
            ),
            pair("Transport not supported", "relay later")
        );
    }

    #[test]
    fn diagnose_connected_and_connecting() {
        let a = client(
            &BridgeStatus::Connected {
                transport: TransportKind::Direct,
            },
            HOST,
            false,
        );
        assert_eq!(a.health, Health::Ok);
        assert_eq!(a.title, "Connected to 10.0.0.5:8080");
        assert_eq!(a.transport, Some(TransportKind::Direct));
        let a = client(
            &BridgeStatus::Connecting {
                transport: TransportKind::Relay,
            },
            HOST,
            false,
        );
        assert_eq!(
            (a.health, a.title.as_str()),
            (Health::Connecting, "Connecting…")
        );
    }

    #[test]
    fn diagnose_host_role_is_ok() {
        let a = diagnose(
            AppRole::Host,
            &BridgeStatus::Disabled,
            "",
            &LocalFacts {
                tailscale_up: false,
            },
        );
        assert_eq!(
            (a.health, a.title.as_str()),
            (Health::Ok, "Host is running")
        );
    }

    #[test]
    fn host_is_tailnet_boundaries() {
        assert!(host_is_tailnet("100.64.0.0"));
        assert!(host_is_tailnet("100.127.255.255:8080"));
        assert!(!host_is_tailnet("100.128.0.1"));
        assert!(!host_is_tailnet("100.63.255.255"));
        assert!(!host_is_tailnet("host.tailnet.ts.net:8080"));
    }

    #[test]
    fn bridge_host_is_authority_of_first_transport() {
        let mut k = Config::default();
        assert_eq!(bridge_host(&k), "");
        k.bridge = Some(serde_yaml::from_str("host_url: https://u@100.64.1.1:8443/x").unwrap());
        assert_eq!(bridge_host(&k), "100.64.1.1:8443");
        k.bridge = Some(serde_yaml::from_str("host_url: wss://h:9/ws?a=b").unwrap());
        assert_eq!(bridge_host(&k), "h:9");
    }

    // ---- notification policy

    const GRACE: Duration = Duration::from_secs(5);

    fn st(s: &BridgeStatus) -> AppState {
        client(s, HOST, true)
    }

    fn down(kind: BridgeFailure) -> AppState {
        st(&failed(kind, "x"))
    }

    fn up() -> AppState {
        st(&BridgeStatus::Connected {
            transport: TransportKind::Direct,
        })
    }

    fn connecting() -> AppState {
        st(&BridgeStatus::Connecting {
            transport: TransportKind::Direct,
        })
    }

    fn secs(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn blip_under_grace_is_silent() {
        let t0 = Instant::now();
        let mut t = StatusTracker::new(GRACE);
        assert!(t.observe(t0, &up()).is_none());
        assert!(t
            .observe(secs(t0, 1), &down(BridgeFailure::Unreachable))
            .is_none());
        assert!(t.observe(secs(t0, 3), &connecting()).is_none());
        assert!(t.observe(secs(t0, 4), &up()).is_none());
        // a fresh drop starts a fresh grace
        assert!(t
            .observe(secs(t0, 10), &down(BridgeFailure::Unreachable))
            .is_none());
        assert!(t
            .observe(secs(t0, 14), &down(BridgeFailure::Unreachable))
            .is_none());
    }

    #[test]
    fn loss_after_grace_notifies_once() {
        let t0 = Instant::now();
        let mut t = StatusTracker::new(GRACE);
        let d = down(BridgeFailure::Unreachable);
        assert!(t.observe(t0, &d).is_none());
        match t.observe(secs(t0, 5), &d) {
            Some(Notify::Loss { title, body }) => {
                assert_eq!((title, body), (d.title.clone(), d.body.clone()))
            }
            _ => panic!("expected a loss notification"),
        }
        assert!(t.observe(secs(t0, 6), &d).is_none());
    }

    #[test]
    fn retries_do_not_renotify() {
        let t0 = Instant::now();
        let mut t = StatusTracker::new(GRACE);
        let d = down(BridgeFailure::Unreachable);
        t.observe(t0, &d);
        assert!(matches!(
            t.observe(secs(t0, 6), &d),
            Some(Notify::Loss { .. })
        ));
        // an hour of 30 s retries: Connecting -> Failed, same cause
        for i in 0..120 {
            let at = secs(t0, 10 + i * 30);
            assert!(t.observe(at, &connecting()).is_none());
            assert!(t.observe(at, &d).is_none());
        }
    }

    #[test]
    fn connecting_between_retries_keeps_the_outage_clock() {
        // early backoff: each Failed lasts less than the grace, the outage does not
        let t0 = Instant::now();
        let mut t = StatusTracker::new(GRACE);
        let d = down(BridgeFailure::Unreachable);
        assert!(t.observe(t0, &d).is_none());
        assert!(t.observe(secs(t0, 1), &connecting()).is_none());
        assert!(t.observe(secs(t0, 2), &d).is_none());
        assert!(t.observe(secs(t0, 4), &connecting()).is_none());
        assert!(matches!(
            t.observe(secs(t0, 5), &d),
            Some(Notify::Loss { .. })
        ));
    }

    #[test]
    fn kind_change_renotifies() {
        let t0 = Instant::now();
        let mut t = StatusTracker::new(GRACE);
        t.observe(t0, &down(BridgeFailure::Unreachable));
        assert!(t
            .observe(secs(t0, 6), &down(BridgeFailure::Unreachable))
            .is_some());
        match t.observe(secs(t0, 40), &down(BridgeFailure::Tls)) {
            Some(Notify::Loss { title, .. }) => assert_eq!(title, "Host certificate mismatch"),
            _ => panic!("expected a second loss notification"),
        }
        assert!(t.observe(secs(t0, 70), &down(BridgeFailure::Tls)).is_none());
    }

    #[test]
    fn restore_only_after_shown_loss() {
        let t0 = Instant::now();
        let mut t = StatusTracker::new(GRACE);
        // startup and a silent blip: no "restored"
        assert!(t.observe(t0, &up()).is_none());
        t.observe(secs(t0, 1), &down(BridgeFailure::Unreachable));
        assert!(t.observe(secs(t0, 2), &up()).is_none());
        // a shown loss: exactly one "restored"
        t.observe(secs(t0, 10), &down(BridgeFailure::Unreachable));
        assert!(t
            .observe(secs(t0, 16), &down(BridgeFailure::Unreachable))
            .is_some());
        match t.observe(secs(t0, 17), &up()) {
            Some(Notify::Restored { body }) => assert_eq!(body, HOST),
            _ => panic!("expected restored"),
        }
        assert!(t.observe(secs(t0, 18), &up()).is_none());
    }
}
