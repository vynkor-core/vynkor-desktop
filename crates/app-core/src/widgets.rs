//! The catalog of ready-made widgets on dl.vynkor.win: one signed file, looked at twice a
//! day like the app's own updates (and not at all when those are off). It is checked here,
//! kept beside the widgets, and unchanged copies on home go to the new versions.

use std::time::Duration;

use anyhow::{ensure, Context};
use blocks::presets::{downloaded_path, Published};
use blocks::Catalog;
use theme::look_change::{Entry, Files};
use tracing::{info, warn};

const MAX_CATALOG: usize = 1024 * 1024;
const MAX_WIDGETS: usize = 200;
const FIRST_LOOK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(12 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);
/// goes before the signed text, see `update_list::PURPOSE`
pub const PURPOSE: &str = "vynkor-widgets-v1\n";

/// what a signed file offers; a widget that does not pass the checks is left out
pub fn open(list: &[u8], key: &str) -> anyhow::Result<Published> {
    let text = update_list::signed_text(list, key, PURPOSE)?;
    let mut all: Published = serde_json::from_str(&text).context("the catalog is damaged")?;
    ensure!(all.widgets.len() <= MAX_WIDGETS, "the catalog is damaged");
    all.widgets.retain(|p| {
        // the compiler must not take the app down with it
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.check()))
            .unwrap_or_else(|_| Err("the compiler crashed".into()));
        if let Err(e) = &checked {
            warn!(widget = %p.name, error = %e, "a widget of the catalog is left out");
        }
        checked.is_ok()
    });
    Ok(all)
}

/// None: nothing was published yet
async fn download(origin: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let mut resp = crate::updates::client()?
        .get(format!("{origin}widgets.json"))
        .send()
        .await
        .context("cannot reach dl.vynkor.win")?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    ensure!(resp.status().is_success(), "HTTP {}", resp.status());
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        body.extend_from_slice(&chunk);
        ensure!(body.len() <= MAX_CATALOG, "the catalog is damaged");
    }
    Ok(Some(body))
}

fn store(files: &Files, all: &Published) -> anyhow::Result<()> {
    let path = downloaded_path(files);
    let text = serde_json::to_string(all)?;
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    info!(widgets = all.widgets.len(), "new widget catalog");
    theme::look_edit::write_atomic(&path, &text)
}

/// unchanged copies on home → the newest version of their originals
pub fn update_home(files: &Files) -> Vec<Entry> {
    blocks::lang::follow(files);
    blocks::origin::update_unchanged(files, &Catalog::load(files))
        .into_iter()
        .filter_map(|r| {
            r.inspect(|e| info!(summary = %e.summary, "widget updated"))
                .inspect_err(|e| warn!(error = %e, "widget not updated"))
                .ok()
        })
        .collect()
}

/// `auto`: may it look by itself; `changed` hears of every widget that was updated
pub async fn run(
    files: Files,
    auto: impl Fn() -> bool + Send,
    changed: impl Fn(Entry) + Send + 'static,
) {
    let (origin, key) = crate::updates::source();
    // the app itself may have brought newer ones
    let update = |files: Files| async move {
        tokio::task::spawn_blocking(move || update_home(&files))
            .await
            .unwrap_or_default()
    };
    update(files.clone()).await.into_iter().for_each(&changed);
    tokio::time::sleep(FIRST_LOOK).await;
    loop {
        let mut wait = EVERY;
        if auto() {
            if let Err(e) = look(&files, &origin, &key).await {
                warn!(error = %format!("{e:#}"), "the widget catalog was not updated");
                wait = RETRY;
            }
            update(files.clone()).await.into_iter().for_each(&changed);
        }
        tokio::time::sleep(wait).await;
    }
}

/// fetch the catalog, check it and keep it
async fn look(files: &Files, origin: &str, key: &str) -> anyhow::Result<()> {
    let Some(body) = download(origin).await? else {
        return Ok(());
    };
    let (files, key) = (files.clone(), key.to_string());
    tokio::task::spawn_blocking(move || store(&files, &open(&body, &key)?)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn signed(payload: &str, purpose: &str) -> (Vec<u8>, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let sig = hex(key.sign(format!("{purpose}{payload}").as_bytes()).as_ref());
        let list = json!({"payload": payload, "signature": sig}).to_string();
        (list.into_bytes(), hex(key.public_key().as_ref()))
    }

    fn catalog() -> Published {
        let mut p = blocks::builtin()[0].clone();
        p.version += 1;
        p.slint.push_str("// next\n");
        let mut bad = p.clone();
        bad.name = "bad".into();
        bad.slint = "nonsense".into();
        Published {
            widgets: vec![p, bad],
        }
    }

    #[test]
    fn only_a_signed_catalog_is_opened_and_bad_widgets_are_left_out() {
        let text = serde_json::to_string(&catalog()).unwrap();
        let (list, key) = signed(&text, PURPOSE);
        let all = open(&list, &key).unwrap();
        assert_eq!(all.widgets.len(), 1);
        assert!(open(&list, update_list::UPDATE_KEY).is_err());
        // a signature made for the list of updates does not fit here
        let (list, key) = signed(&text, update_list::PURPOSE);
        assert!(open(&list, &key).is_err());
    }

    #[test]
    fn a_new_catalog_reaches_the_copy_on_home() {
        let d = tempfile::tempdir().unwrap();
        let files = Files::new(d.path().join("look.json"), d.path().join("theme.json"));
        let mine = &blocks::builtin()[0];
        blocks::origin::install(&files, mine, "mine", None, None, "you", "Added").unwrap();
        assert!(update_home(&files).is_empty());
        let mut all = catalog();
        all.widgets.truncate(1);
        store(&files, &all).unwrap();
        assert_eq!(update_home(&files).len(), 1);
        let now = blocks::store::get(&files, "mine").unwrap();
        assert!(now.slint.ends_with("// next\n"));
    }

    /// one answer to one request
    async fn serve(status: &'static str, body: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let _ = s.read(&mut [0; 4096]).await;
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            s.write_all(head.as_bytes()).await.unwrap();
            s.write_all(&body).await.unwrap();
        });
        origin
    }

    #[tokio::test]
    async fn the_catalog_is_fetched_and_a_forged_one_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let files = Files::new(d.path().join("look.json"), d.path().join("theme.json"));
        std::fs::create_dir_all(&files.blocks).unwrap();
        let kept = downloaded_path(&files);
        let (list, key) = signed(&serde_json::to_string(&catalog()).unwrap(), PURPOSE);

        let nothing = serve("404 Not Found", Vec::new()).await;
        look(&files, &nothing, &key).await.unwrap();
        let forged = serve("200 OK", list.clone()).await;
        let other = update_list::UPDATE_KEY;
        assert!(look(&files, &forged, other).await.is_err());
        assert!(!kept.exists());

        let good = serve("200 OK", list).await;
        look(&files, &good, &key).await.unwrap();
        assert!(kept.exists());
    }

    /// what packaging/sign-widgets.py wrote, before it is published:
    /// VYNKOR_WIDGETS=<file> VYNKOR_UPDATE_KEY=<public key> cargo test -- --ignored
    #[test]
    #[ignore = "needs a signed file"]
    fn a_catalog_of_the_script_is_whole() {
        let list = std::fs::read(std::env::var("VYNKOR_WIDGETS").unwrap()).unwrap();
        let key = crate::updates::source().1;
        let mut mine = blocks::builtin().to_vec();
        mine.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(open(&list, &key).unwrap().widgets, mine);
    }
}
