//! the GlobalShortcuts portal: KDE, GNOME 48 and later. The desktop owns the key
//! and may show a dialog; what it settled on comes back and is what we report.

use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use ashpd::desktop::ResponseError;
use ashpd::zbus;
use futures_util::StreamExt;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use super::{gnome, Ctx};
use crate::linux::APP_ID;
use crate::trigger::{Trigger, DEFAULT};
use crate::{HotkeyEvent, HotkeyState};

pub(super) const PTT_ID: &str = "ptt";
const PTT_DESCRIPTION: &str = "Talk to Vynkor";
const MIN_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(30);

pub(super) async fn run(trigger: &Trigger, ctx: &Ctx, changed: &mut watch::Receiver<String>) {
    if available().await {
        gnome::remove().await;
        let id = shortcut_id(trigger);
        tokio::select! {
            () = keep_session(&id, trigger, ctx, Some(trigger)) => {}
            _ = changed.changed() => {}
        }
    } else if gnome::is_gnome(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref()) {
        gnome::run(trigger, ctx, changed).await;
    } else {
        ctx.manual();
        tokio::select! {
            _ = changed.changed() => {}
            _ = ctx.tx.closed() => {}
        }
    }
}

/// a desktop asks about a key once per id and then keeps its answer, so another
/// key needs another id to be asked about
fn shortcut_id(t: &Trigger) -> String {
    let text = t.to_string();
    if text == DEFAULT {
        PTT_ID.into()
    } else {
        format!("{PTT_ID}-{}", text.to_ascii_lowercase().replace('+', "-"))
    }
}

/// the portal is there and knows global shortcuts
pub(super) async fn available() -> bool {
    let version = async {
        let conn = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.GlobalShortcuts",
        )
        .await?;
        proxy.get_property::<u32>("version").await
    };
    match tokio::time::timeout(Duration::from_secs(25), version).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            info!(error = %e, "no GlobalShortcuts portal");
            false
        }
        Err(_) => false,
    }
}

/// keeps the shortcut alive: a lost session (portal restart) is made again with
/// backoff, and each loss is logged once. `report`: the portal decides the key,
/// so its state is ours to show. Ends when the app stopped listening
pub(super) async fn keep_session(id: &str, trigger: &Trigger, ctx: &Ctx, report: Option<&Trigger>) {
    let mut delay = MIN_RETRY;
    let (mut ever_bound, mut reported) = (false, false);
    loop {
        let mut bound = false;
        let err = match session(id, trigger, ctx, report, &mut bound).await {
            Ok(()) => return,
            Err(e) => e,
        };
        if refused(&err) {
            // asking again would only bring the dialog back
            ctx.set(
                HotkeyState::Failed,
                "",
                "The desktop did not allow the shortcut",
            );
            ctx.tx.closed().await;
            return;
        }
        if bound {
            (ever_bound, reported, delay) = (true, false, MIN_RETRY);
        }
        if reported {
            debug!(error = %format!("{err:#}"), "hotkey portal retry failed");
        } else {
            warn!(error = %format!("{err:#}"), "hotkey portal session lost, reconnecting");
            if !ever_bound {
                ctx.set(HotkeyState::Failed, "", &format!("{err:#}"));
                ctx.notifier.show(
                    "The push-to-talk shortcut does not work",
                    "Open Vynkor, Settings, Shortcuts to see why.",
                    false,
                );
            }
        }
        reported = true;
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = ctx.tx.closed() => return,
        }
        delay = (delay * 2).min(MAX_RETRY);
    }
}

/// GNOME repeats the press while the key is held: after half a second, then many times
/// a second. A press that comes later than that is a new one, even if the release of
/// the last got lost
#[derive(Default)]
struct Held(Option<Instant>);

impl Held {
    const REPEAT: Duration = Duration::from_millis(700);

    fn is_news(&mut self, ev: HotkeyEvent, now: Instant) -> bool {
        match ev {
            HotkeyEvent::Pressed => {
                let last = self.0.replace(now);
                last.is_none_or(|t| now.saturating_duration_since(t) >= Self::REPEAT)
            }
            HotkeyEvent::Released => self.0.take().is_some(),
        }
    }
}

/// GNOME describes a key as `Press <Control><Alt>F9`
fn readable(description: &str) -> String {
    let keys = description.strip_prefix("Press ").unwrap_or(description);
    [
        ("<Control>", "Ctrl+"),
        ("<Primary>", "Ctrl+"),
        ("<Super>", "Super+"),
        ("<Alt>", "Alt+"),
        ("<Shift>", "Shift+"),
    ]
    .iter()
    .fold(keys.to_string(), |s, (gtk, name)| s.replace(gtk, name))
}

fn refused(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ashpd::Error>(),
        Some(ashpd::Error::Response(ResponseError::Cancelled))
    )
}

/// Ok only when the receiver is gone; any portal trouble is an Err
async fn session(
    id: &str,
    trigger: &Trigger,
    ctx: &Ctx,
    report: Option<&Trigger>,
    bound: &mut bool,
) -> anyhow::Result<()> {
    // a fresh connection per attempt: the portal ties the app id to the
    // connection, even a failed registration, and forgets it on a restart
    let conn = zbus::Connection::session()
        .await
        .context("connecting to the session bus")?;
    ashpd::register_host_app_with_connection(conn.clone(), APP_ID.parse()?)
        .await
        .context("registering the app id")?;
    let portal = GlobalShortcuts::with_connection(conn)
        .await
        .context("connecting")?;
    let session = portal
        .create_session(Default::default())
        .await
        .context("creating a session")?;
    let wanted = trigger.portal();
    let shortcut = NewShortcut::new(id, PTT_DESCRIPTION).preferred_trigger(wanted.as_str());
    if report.is_some() && ctx.status.borrow().state == HotkeyState::Starting {
        ctx.set(HotkeyState::Asking, "", "");
    }
    let mut activated = portal.receive_activated().await?;
    let mut deactivated = portal.receive_deactivated().await?;
    let mut changed = portal.receive_shortcuts_changed().await?;
    let answer = portal
        .bind_shortcuts(&session, &[shortcut], None, Default::default())
        .await
        .and_then(|r| r.response());
    let given = match answer {
        Ok(a) => a.shortcuts().to_vec(),
        // GNOME 48 says «failed» both when the user closed its window and when it did
        // set the key; in the second case it has just announced the shortcut
        Err(ashpd::Error::Response(ResponseError::Other)) => {
            match tokio::time::timeout(Duration::from_millis(500), changed.next()).await {
                Ok(Some(c)) if c.shortcuts().iter().any(|s| s.id() == id) => c.shortcuts().to_vec(),
                _ => {
                    return Err(ashpd::Error::Response(ResponseError::Cancelled))
                        .context("binding the shortcut")
                }
            }
        }
        Err(e) => return Err(e).context("binding the shortcut"),
    };
    let mut closed = session.receive_closed().await?;
    let mut owner = portal.receive_owner_changed().await?;
    *bound = true;
    let show = |list: &[ashpd::desktop::global_shortcuts::Shortcut]| {
        if report.is_none() {
            return;
        }
        let keys = list
            .iter()
            .find(|s| s.id() == id)
            .map_or("", |s| s.trigger_description());
        ctx.set(HotkeyState::System, &readable(keys), "");
    };
    show(&given);
    let mut held = Held::default();
    loop {
        let ev = tokio::select! {
            Some(a) = activated.next() => (a.shortcut_id() == id).then_some(HotkeyEvent::Pressed),
            Some(d) = deactivated.next() => (d.shortcut_id() == id).then_some(HotkeyEvent::Released),
            Some(c) = changed.next() => {
                show(c.shortcuts());
                None
            }
            _ = closed.next() => bail!("the portal closed the session"),
            Some(None) = owner.next() => bail!("the portal left the bus"),
            _ = ctx.tx.closed() => return Ok(()),
            else => bail!("the portal signal streams ended"),
        };
        if let Some(ev) = ev {
            if !held.is_news(ev, Instant::now()) {
                continue;
            }
            if ctx.tx.send(ev).await.is_err() {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_key_is_another_shortcut_for_the_desktop() {
        let id = |t: &str| shortcut_id(&Trigger::parse(t).unwrap());
        assert_eq!(id("ALT+SUPER+space"), "ptt");
        assert_eq!(id("CTRL+F9"), "ptt-ctrl-f9");
    }

    #[test]
    fn a_held_key_is_one_press_and_a_lost_release_costs_nothing() {
        use HotkeyEvent::{Pressed, Released};
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut held = Held::default();
        assert!(held.is_news(Pressed, at(0)));
        assert!(!held.is_news(Pressed, at(500)));
        assert!(!held.is_news(Pressed, at(530)));
        assert!(held.is_news(Released, at(560)));
        assert!(!held.is_news(Released, at(561)));
        assert!(held.is_news(Pressed, at(600)), "a quick second press");
        assert!(held.is_news(Pressed, at(5000)), "the release got lost");
    }

    #[test]
    fn the_key_reads_the_same_on_every_desktop() {
        assert_eq!(readable("Press <Control><Alt>F9"), "Ctrl+Alt+F9");
        assert_eq!(readable("Meta+Alt+Space"), "Meta+Alt+Space");
    }

    #[test]
    fn a_refusal_is_recognised_through_the_context() {
        let e = Err::<(), _>(ashpd::Error::Response(ResponseError::Cancelled))
            .context("binding the shortcut")
            .unwrap_err();
        assert!(refused(&e));
        assert!(!refused(&anyhow::anyhow!("no bus")));
    }
}
