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
    let (ready_tx, ready) = oneshot::channel::<Result<(), (HotkeyState, String)>>();
    let grabbed = trigger
        .w3c()
        .parse::<HotKey>()
        .map_err(|e| (HotkeyState::Failed, e.to_string()));
    let key = match grabbed {
        Ok(key) => key,
        Err((state, why)) => {
            ctx.set(state, "", &why);
            let _ = changed.changed().await;
            return;
        }
    };
    let tx = ctx.tx.clone();
    // the old key is free before the next one is grabbed
    beside(move |stop| grab(key, ready_tx, tx, stop), async {
        match ready.await {
            Ok(Ok(())) => ctx.set(HotkeyState::Active, &trigger.to_string(), ""),
            Ok(Err((state, why))) => ctx.set(state, "", &why),
            Err(_) => ctx.set(HotkeyState::Failed, "", "the X11 key grab ended"),
        }
        tokio::select! {
            _ = changed.changed() => {}
            _ = ctx.tx.closed() => {}
        }
    })
    .await;
}

/// Runs `work` on its own thread until `until` is over, then waits for it. `work` is told to
/// stop also when this future is dropped: a runtime that shuts down drops its tasks and then
/// waits for such threads, so without it the app would never quit.
async fn beside(
    work: impl FnOnce(&AtomicBool) + Send + 'static,
    until: impl std::future::Future<Output = ()>,
) {
    struct StopOnDrop(Arc<AtomicBool>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let stop = StopOnDrop(Arc::default());
    let seen = stop.0.clone();
    let thread = tokio::task::spawn_blocking(move || work(&seen));
    until.await;
    drop(stop);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thread_ends_with_a_runtime_that_shuts_down() {
        let (done_tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let (up_tx, up) = std::sync::mpsc::channel();
            rt.spawn(beside(
                move |stop| {
                    up_tx.send(()).unwrap();
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                },
                std::future::pending(),
            ));
            up.recv().unwrap();
            drop(rt);
            done_tx.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(10))
            .expect("the runtime still waits for the thread");
    }
}
