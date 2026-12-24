//! a key grab on the X11 root window

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{Error, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tokio::sync::{mpsc, oneshot, watch};

use super::Ctx;
use crate::trigger::Trigger;
use crate::{HotkeyEvent, HotkeyState};

pub(super) async fn run(trigger: &Trigger, ctx: &Ctx, changed: &mut watch::Receiver<String>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready) = oneshot::channel();
    let grabbed = trigger
        .w3c()
        .parse::<HotKey>()
        .map_err(|e| (HotkeyState::Failed, e.to_string()));
    let thread = match grabbed {
        Ok(key) => {
            let (tx, stop) = (ctx.tx.clone(), stop.clone());
            tokio::task::spawn_blocking(move || grab(key, ready_tx, tx, &stop))
        }
        Err((state, why)) => {
            ctx.set(state, "", &why);
            let _ = changed.changed().await;
            return;
        }
    };
    match ready.await {
        Ok(Ok(())) => ctx.set(HotkeyState::Active, &trigger.to_string(), ""),
        Ok(Err((state, why))) => ctx.set(state, "", &why),
        Err(_) => ctx.set(HotkeyState::Failed, "", "the X11 key grab ended"),
    }
    tokio::select! {
        _ = changed.changed() => {}
        _ = ctx.tx.closed() => {}
    }
    stop.store(true, Ordering::Relaxed);
    // the old key is free before the next one is grabbed
    let _ = thread.await;
}

/// lives on its own thread: the crate hands events over a blocking channel
fn grab(
    key: HotKey,
    ready: oneshot::Sender<Result<(), (HotkeyState, String)>>,
    tx: mpsc::Sender<HotkeyEvent>,
    stop: &AtomicBool,
) {
    let made = GlobalHotKeyManager::new().and_then(|m| m.register(key).map(|()| m));
    let manager = match made {
        Ok(m) => m,
        Err(e) => {
            let state = match e {
                Error::AlreadyRegistered(_) => HotkeyState::Taken,
                _ => HotkeyState::Failed,
            };
            let _ = ready.send(Err((state, e.to_string())));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    while !stop.load(Ordering::Relaxed) {
        let Ok(ev) = GlobalHotKeyEvent::receiver().recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        if ev.id() != key.id() {
            continue;
        }
        let ev = match ev.state() {
            HotKeyState::Pressed => HotkeyEvent::Pressed,
            HotKeyState::Released => HotkeyEvent::Released,
        };
        if tx.blocking_send(ev).is_err() {
            break;
        }
    }
    let _ = manager.unregister(key);
}
