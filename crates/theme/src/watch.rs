//! Live palette and look: follow `theme.json`, `look.json` and the system appearance.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use notify::{RecursiveMode, Watcher};
use tokio::sync::{mpsc, watch as tokio_watch};
use tracing::{debug, warn};

use crate::look::{read_look, Look, LookState};
use crate::palette::Palette;
use crate::source::{read_theme, resolve_state, FileState, SystemAppearance};

const DEBOUNCE: Duration = Duration::from_millis(150);
/// re-reads of a file that does not parse (a writer that truncates, then writes)
const RETRIES: u32 = 3;

/// The current palette, updated when the file or the system appearance changes.
///
/// Watches the file's directory (created when missing), so an editor's
/// delete-and-rename and a file created later are seen. A file that exists but
/// does not parse keeps the previous palette. Must be called inside a tokio runtime;
/// the background task ends when every receiver is dropped.
pub fn watch(
    file: PathBuf,
    sys: Arc<dyn SystemAppearance>,
) -> Result<tokio_watch::Receiver<Palette>> {
    let sys_changed = sys.changes();
    watch_file(
        file,
        read_theme,
        |s| match s {
            FileState::Invalid(why) => Some(why.as_str()),
            _ => None,
        },
        move |s| resolve_state(s, sys.as_ref()),
        sys_changed,
    )
}

/// The current look, updated when `look.json` changes; same rules as [`watch`]
/// (a deleted file means the default look, an unparsable one keeps the previous).
pub fn watch_look(file: PathBuf) -> Result<tokio_watch::Receiver<Look>> {
    watch_file(
        file,
        read_look,
        |s| match s {
            LookState::Invalid(why) => Some(why.as_str()),
            _ => None,
        },
        |s| match s {
            LookState::Valid(f) => Look::resolve(Some(f)),
            _ => Look::default(),
        },
        None,
    )
}

/// Follow one file: `read` it on every change (debounced, retried while `invalid`),
/// keep the last usable state, publish `compute(state)` when it differs. `extra`
/// wakes a recompute without a file change (the system appearance).
fn watch_file<S, T>(
    file: PathBuf,
    read: fn(&Path) -> S,
    invalid: fn(&S) -> Option<&str>,
    compute: impl Fn(&S) -> T + Send + 'static,
    extra: Option<Arc<tokio::sync::Notify>>,
) -> Result<tokio_watch::Receiver<T>>
where
    S: Send + 'static,
    T: PartialEq + Send + Sync + 'static,
{
    let dir = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let name = file.file_name().map(|n| n.to_owned());

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if ev.paths.iter().any(|p| p.file_name() == name.as_deref()) {
                let _ = ev_tx.send(());
            }
        }
    })
    .context("start the file watcher")?;
    watcher
        .watch(&dir, RecursiveMode::NonRecursive)
        .with_context(|| format!("watch {}", dir.display()))?;

    let mut state = read(&file);
    let (tx, rx) = tokio_watch::channel(compute(&state));

    tokio::spawn(async move {
        // the watcher stops when dropped
        let _watcher = watcher;
        loop {
            let extra_wait = async {
                match &extra {
                    Some(n) => n.notified().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = tx.closed() => return,
                got = ev_rx.recv() => {
                    if got.is_none() { return; }
                    // let a multi-step write finish, then collapse the burst
                    tokio::time::sleep(DEBOUNCE).await;
                    while ev_rx.try_recv().is_ok() {}
                    let mut next = read(&file);
                    for _ in 0..RETRIES {
                        if invalid(&next).is_none() { break; }
                        tokio::time::sleep(DEBOUNCE).await;
                        while ev_rx.try_recv().is_ok() {}
                        next = read(&file);
                    }
                    if let Some(why) = invalid(&next) {
                        warn!(%why, file = %file.display(), "file unusable, keeping the previous state");
                        continue;
                    }
                    state = next;
                }
                _ = extra_wait => debug!("system appearance changed"),
            }
            let value = compute(&state);
            tx.send_if_modified(|cur| {
                let changed = *cur != value;
                if changed {
                    *cur = value;
                }
                changed
            });
        }
    });
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{scheme_from_seed, Origin, Rgb};
    use crate::source::NoSystem;

    async fn changed(rx: &mut tokio_watch::Receiver<Palette>) -> Palette {
        tokio::time::timeout(Duration::from_secs(5), rx.changed())
            .await
            .expect("palette update in time")
            .unwrap();
        rx.borrow_and_update().clone()
    }

    fn red() -> Rgb {
        Rgb(255, 0, 0)
    }

    #[tokio::test]
    async fn rewrites_are_picked_up() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("theme.json");
        let mut rx = watch(f.clone(), Arc::new(NoSystem)).unwrap();
        assert_eq!(rx.borrow().origin, Origin::Builtin);
        std::fs::write(&f, r##"{"seed":"#FF0000"}"##).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.origin, Origin::File);
        assert_eq!(p.light, scheme_from_seed(red(), false));
        std::fs::write(&f, r##"{"seed":"#0000FF"}"##).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.light, scheme_from_seed(Rgb(0, 0, 255), false));
    }

    #[tokio::test]
    async fn truncated_write_keeps_previous_palette() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("theme.json");
        std::fs::write(&f, r##"{"seed":"#FF0000"}"##).unwrap();
        let mut rx = watch(f.clone(), Arc::new(NoSystem)).unwrap();
        let before = rx.borrow().clone();
        assert_eq!(before.light, scheme_from_seed(red(), false));
        // truncate, then a half of a document that never completes
        std::fs::write(&f, "").unwrap();
        std::fs::write(&f, r##"{"seed":"#FF"##).unwrap();
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(*rx.borrow(), before, "must not flash to the built-in theme");
        // a later complete write is still picked up
        std::fs::write(&f, r##"{"seed":"#0000FF"}"##).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.light, scheme_from_seed(Rgb(0, 0, 255), false));
    }

    #[tokio::test]
    async fn delete_and_recreate_still_watched() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("theme.json");
        std::fs::write(&f, r##"{"seed":"#FF0000"}"##).unwrap();
        let mut rx = watch(f.clone(), Arc::new(NoSystem)).unwrap();
        std::fs::remove_file(&f).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.origin, Origin::Builtin);
        // an editor's atomic save: write a temp file, rename over the target
        let tmp = d.path().join("theme.json.tmp");
        std::fs::write(&tmp, r##"{"seed":"#0000FF"}"##).unwrap();
        std::fs::rename(&tmp, &f).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.light, scheme_from_seed(Rgb(0, 0, 255), false));
        std::fs::remove_file(&f).unwrap();
        std::fs::write(&f, r##"{"seed":"#00FF00"}"##).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.light, scheme_from_seed(Rgb(0, 255, 0), false));
    }

    #[tokio::test]
    async fn missing_dir_is_created() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("nope/vynkor/theme.json");
        let mut rx = watch(f.clone(), Arc::new(NoSystem)).unwrap();
        assert!(f.parent().unwrap().is_dir());
        assert_eq!(rx.borrow().origin, Origin::Builtin);
        std::fs::write(&f, r##"{"seed":"#FF0000"}"##).unwrap();
        let p = changed(&mut rx).await;
        assert_eq!(p.origin, Origin::File);
    }

    #[tokio::test]
    async fn system_change_recomputes() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Sys(AtomicBool, Arc<tokio::sync::Notify>);
        impl SystemAppearance for Sys {
            fn accent(&self) -> Option<Rgb> {
                None
            }
            fn prefers_dark(&self) -> Option<bool> {
                Some(self.0.load(Ordering::SeqCst))
            }
            fn changes(&self) -> Option<Arc<tokio::sync::Notify>> {
                Some(self.1.clone())
            }
        }
        let d = tempfile::tempdir().unwrap();
        let sys = Arc::new(Sys(
            AtomicBool::new(false),
            Arc::new(tokio::sync::Notify::new()),
        ));
        let mut rx = watch(d.path().join("theme.json"), sys.clone()).unwrap();
        assert!(!rx.borrow().dark_active);
        sys.0.store(true, Ordering::SeqCst);
        sys.1.notify_one();
        assert!(changed(&mut rx).await.dark_active);
    }

    async fn look_changed(rx: &mut tokio_watch::Receiver<crate::look::Look>) -> crate::look::Look {
        tokio::time::timeout(Duration::from_secs(5), rx.changed())
            .await
            .expect("look update in time")
            .unwrap();
        rx.borrow_and_update().clone()
    }

    #[tokio::test]
    async fn look_rewrites_are_picked_up() {
        use crate::look::{Look, Nav, Orb};
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("look.json");
        let mut rx = watch_look(f.clone()).unwrap();
        assert_eq!(*rx.borrow(), Look::default());
        std::fs::write(&f, r#"{"preset":"night"}"#).unwrap();
        assert_eq!(look_changed(&mut rx).await.nav, Nav::Dock);
        std::fs::write(&f, r#"{"orb":"sphere"}"#).unwrap();
        let l = look_changed(&mut rx).await;
        assert_eq!((l.nav, l.orb), (Nav::Auto, Orb::Sphere));
    }

    #[tokio::test]
    async fn look_truncated_write_keeps_previous() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("look.json");
        std::fs::write(&f, r#"{"text_scale":1.2}"#).unwrap();
        let mut rx = watch_look(f.clone()).unwrap();
        let before = rx.borrow().clone();
        assert_eq!(before.text_scale, 1.2);
        std::fs::write(&f, "").unwrap();
        std::fs::write(&f, r#"{"text_sc"#).unwrap();
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert_eq!(*rx.borrow(), before);
        std::fs::write(&f, r#"{"text_scale":0.9}"#).unwrap();
        assert_eq!(look_changed(&mut rx).await.text_scale, 0.9);
    }

    #[tokio::test]
    async fn deleted_look_file_resets() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("look.json");
        std::fs::write(&f, r#"{"preset":"night"}"#).unwrap();
        let mut rx = watch_look(f.clone()).unwrap();
        assert_eq!(rx.borrow().preset, crate::look::Preset::Night);
        std::fs::remove_file(&f).unwrap();
        assert_eq!(look_changed(&mut rx).await, crate::look::Look::default());
    }
}
