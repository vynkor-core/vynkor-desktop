//! keeps the local copy in step with the host: `chat_sync` pages applied one
//! transaction each. One task owns the loop, so only one sync runs at a time.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tracing::{debug, warn};
use vynkor::bridge::BridgeStatus;

use super::store::{parse_changes, HistoryStore};
use crate::agent_link::AgentLink;

const PAGE: u64 = 500;

/// raises a desktop notification: `(title, body)`
pub type Notifier = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct SyncConfig {
    /// periodic resync while connected
    pub interval: Duration,
    /// wait after a failed sync before trying again on our own
    pub retry: Duration,
    /// after a turn: the agent writes the turn to chats in the background
    pub kick_delay: Duration,
    /// upper bound for one whole sync
    pub max_run: Duration,
}

impl Default for SyncConfig {
    fn default() -> Self {
        SyncConfig {
            interval: Duration::from_secs(300),
            retry: Duration::from_secs(30),
            kick_delay: Duration::from_secs(1),
            max_run: Duration::from_secs(60),
        }
    }
}

enum Msg {
    Kick,
    Now(oneshot::Sender<Result<(), String>>),
}

#[derive(Clone)]
pub struct SyncHandle {
    tx: mpsc::UnboundedSender<Msg>,
    bridge: watch::Receiver<BridgeStatus>,
}

pub struct Syncer;

impl Syncer {
    pub fn spawn(
        link: AgentLink,
        store: Arc<HistoryStore>,
        bridge: watch::Receiver<BridgeStatus>,
        notifier: Notifier,
    ) -> SyncHandle {
        Self::spawn_with(link, store, bridge, SyncConfig::default(), notifier)
    }

    /// also hooks `link`: every finished turn kicks a sync
    pub fn spawn_with(
        link: AgentLink,
        store: Arc<HistoryStore>,
        bridge: watch::Receiver<BridgeStatus>,
        cfg: SyncConfig,
        notifier: Notifier,
    ) -> SyncHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = SyncHandle {
            tx,
            bridge: bridge.clone(),
        };
        let hook = handle.clone();
        link.on_turn(move || hook.kick());
        let review = Arc::new(ReviewWatch::new(notifier));
        tokio::spawn(run(link, store, bridge, cfg, review, rx));
        handle
    }
}

fn connected(s: &BridgeStatus) -> bool {
    matches!(s, BridgeStatus::Connected { .. })
}

impl SyncHandle {
    /// sync soon (after `kick_delay`); a no-op while the host is unreachable
    pub fn kick(&self) {
        let _ = self.tx.send(Msg::Kick);
    }

    /// the bridge to the host is up right now
    pub fn host_connected(&self) -> bool {
        connected(&self.bridge.borrow())
    }

    /// sync now and wait at most `budget`; Err when the host cannot be reached in time
    pub async fn sync_now(&self, budget: Duration) -> Result<(), String> {
        if !connected(&self.bridge.borrow()) {
            return Err("host not connected".into());
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Msg::Now(reply))
            .map_err(|_| "sync stopped".to_string())?;
        match tokio::time::timeout(budget, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("sync stopped".into()),
            Err(_) => Err(format!("sync did not finish in {}s", budget.as_secs_f32())),
        }
    }
}

async fn run(
    link: AgentLink,
    store: Arc<HistoryStore>,
    mut bridge: watch::Receiver<BridgeStatus>,
    cfg: SyncConfig,
    review: Arc<ReviewWatch>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
) {
    let mut was_up = false;
    let mut bridge_open = true;
    // next unprompted sync; only honoured while connected
    let mut due = Instant::now();
    // after a failure nothing but an explicit `sync_now` runs before this
    let mut blocked_until = Instant::now();
    loop {
        let up = connected(&bridge.borrow_and_update());
        if up && !was_up {
            due = Instant::now();
            blocked_until = due;
        }
        was_up = up;
        let wake = tokio::time::sleep_until(due);
        tokio::select! {
            msg = rx.recv() => match msg {
                None => return,
                Some(Msg::Now(reply)) => {
                    // everyone waiting now is served by one sync
                    let mut waiting = vec![reply];
                    while let Ok(m) = rx.try_recv() {
                        if let Msg::Now(r) = m {
                            waiting.push(r);
                        }
                    }
                    let r = sync_once(&link, &store, &cfg, &review).await;
                    match &r {
                        Ok(()) => due = Instant::now() + cfg.interval,
                        Err(e) => {
                            warn!(error = %e, "history sync failed");
                            blocked_until = Instant::now() + cfg.retry;
                            due = blocked_until;
                        }
                    }
                    for w in waiting {
                        let _ = w.send(r.clone());
                    }
                }
                Some(Msg::Kick) => {
                    if up {
                        due = due.min(Instant::now() + cfg.kick_delay).max(blocked_until);
                    }
                }
            },
            r = bridge.changed(), if bridge_open => {
                bridge_open = r.is_ok();
            }
            _ = wake, if up => {
                due = match sync_once(&link, &store, &cfg, &review).await {
                    Ok(()) => Instant::now() + cfg.interval,
                    Err(e) => {
                        warn!(error = %e, "history sync failed");
                        blocked_until = Instant::now() + cfg.retry;
                        blocked_until
                    }
                };
            }
        }
    }
}

async fn sync_once(
    link: &AgentLink,
    store: &Arc<HistoryStore>,
    cfg: &SyncConfig,
    review: &ReviewWatch,
) -> Result<(), String> {
    match tokio::time::timeout(cfg.max_run, pull(link, store)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("history sync timed out".into()),
    }
    // the copy is complete: a pending review is news only once per review id.
    // Never fails the sync.
    if store.review_pending() {
        review.check(link, Some(store)).await;
    }
    Ok(())
}

const NOTE_TITLE: &str = "History review ready";
const NOTE_BODY: &str = "Run: vynkor-desktop ctl history review";

/// raises one notification per review id. The client role keeps the id in the
/// copy (survives restarts); the host role has no copy and remembers it in memory.
pub struct ReviewWatch {
    notifier: Notifier,
    /// last notified id when there is no copy
    seen: std::sync::Mutex<Option<String>>,
    warned: std::sync::atomic::AtomicBool,
}

impl ReviewWatch {
    pub fn new(notifier: Notifier) -> Self {
        ReviewWatch {
            notifier,
            seen: std::sync::Mutex::new(None),
            warned: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// ask the host for the pending review and notify if it is new; a failing host
    /// (or an old `chats` without the action) is only logged, once
    pub async fn check(&self, link: &AgentLink, store: Option<&Arc<HistoryStore>>) {
        let reply = match link.chats("chat_review_get", json!({})).await {
            Ok(r) => r,
            Err(e) => {
                if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    warn!(error = %e, "cannot read the history review, no notification");
                }
                return;
            }
        };
        let Some(id) = reply["review"]["id"].as_str().map(str::to_string) else {
            return;
        };
        let known = match store {
            Some(s) => s.review_notified(),
            None => self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        };
        if known.as_deref() == Some(id.as_str()) {
            return;
        }
        // remember first: a failing write must not turn into a notification per sync
        match store {
            Some(s) => {
                let id = id.clone();
                if let Err(e) = blocking(s, move |s| s.set_review_notified(&id)).await {
                    warn!(error = %e, "cannot remember the notified review");
                    return;
                }
            }
            None => *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(id),
        }
        let title = blocks::lang::current().pick(NOTE_TITLE, "Готов обзор истории");
        (self.notifier)(title, NOTE_BODY);
    }
}

/// host role (no local copy): look for a new review now and then while the
/// kernel is up
pub fn spawn_host_watch(link: AgentLink, notifier: Notifier, every: Duration) {
    tokio::spawn(async move {
        let watch = ReviewWatch::new(notifier);
        loop {
            if link.is_connected() {
                watch.check(&link, None).await;
            }
            tokio::time::sleep(every).await;
        }
    });
}

/// `chat_sync` until the host has nothing more; a `reset` wipes the copy first
async fn pull(link: &AgentLink, store: &Arc<HistoryStore>) -> Result<(), String> {
    let mut resets = 0;
    loop {
        let since = blocking(store, |s| Ok(s.rev())).await?;
        let reply = link
            .chats("chat_sync", json!({ "since_rev": since, "limit": PAGE }))
            .await?;
        let rev_of = reply["rev"].as_i64();
        // a host that went back in time without saying so (restored backup)
        let behind = rev_of.is_some_and(|r| r < since);
        if behind || reply["reset"].as_bool().unwrap_or(false) {
            resets += 1;
            if resets > 1 {
                return Err("host keeps asking for a reset".into());
            }
            debug!("host history was reset, dropping the local copy");
            blocking(store, |s| s.reset()).await?;
            continue;
        }
        let changes = parse_changes(&reply["changes"]).map_err(|e| format!("{e:#}"))?;
        let rev = reply["rev"].as_i64().ok_or("chat_sync reply without rev")?;
        let pending = reply["review_pending"].as_bool().unwrap_or(false);
        let more = reply["more"].as_bool().unwrap_or(false);
        let advanced = rev > since;
        blocking(store, move |s| s.apply_page(&changes, rev, pending)).await?;
        if !more {
            return Ok(());
        }
        if !advanced {
            return Err("chat_sync reports more but the revision did not advance".into());
        }
    }
}

async fn blocking<T: Send + 'static>(
    store: &Arc<HistoryStore>,
    f: impl FnOnce(&HistoryStore) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || f(&store))
        .await
        .map_err(|e| format!("history store task failed: {e}"))?
        .map_err(|e| format!("{e:#}"))
}
