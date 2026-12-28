//! A plugin that works with one of several services shows them on its page: a card
//! for each, with a line about it and the place for its key. The app knows none of
//! them. What a choice means for the plugin is in its `config_schema`:
//!
//! ```json
//! "x-choices": {
//!   "list": "maps",
//!   "check": {"action": "map_find", "params": {"query": "Paris"}},
//!   "options": {"one": {
//!     "set": {"MAPS_PLUGIN_PROVIDER": "one"},
//!     "secret": "MAPS_ONE_KEY",
//!     "host": "api.one.com"
//!   }}
//! }
//! ```
//!
//! `address` instead of `secret` names the setting that takes a server's address.
//! Names, words, links and the order come from a signed file on dl.vynkor.win, so
//! they change without a new version of anything. It is looked at when the page is
//! opened, once a day at most, and the last good copy is kept. Without the file the
//! page has the plain form of the plugin.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::warn;

use crate::config::LoadedConfig;
use crate::plugin_settings;

const MAX_LIST: usize = 64 * 1024;
const MAX_ITEMS: usize = 30;
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(10 * 60);
/// the page waits for it
const WAIT: Duration = Duration::from_secs(5);
/// goes before the signed text, see `update_list::PURPOSE`
pub const PURPOSE: &str = "vynkor-choices-v1\n";

/// what the plugin's manifest says
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Wiring {
    pub list: String,
    pub check: Option<Check>,
    #[serde(default)]
    pub options: BTreeMap<String, Choice>,
    /// it opens pages anywhere on the web, not only at the service in use
    #[serde(default)]
    pub reads_pages: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Check {
    pub action: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Choice {
    #[serde(default)]
    pub set: BTreeMap<String, String>,
    pub secret: Option<String>,
    pub address: Option<String>,
    /// the address the `network` plugin has to let through
    pub host: Option<String>,
}

impl Choice {
    /// where its key or address is kept
    pub fn input(&self) -> Option<&str> {
        self.secret.as_deref().or(self.address.as_deref())
    }
}

/// what the signed file says
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub plugin: String,
    /// by language, like every text here
    #[serde(default)]
    pub title: BTreeMap<String, String>,
    #[serde(default)]
    pub text: BTreeMap<String, String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub text: BTreeMap<String, String>,
    /// where to get the key or the server
    pub link: String,
}

fn list_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn read(text: &str, plugin: &str) -> anyhow::Result<List> {
    let mut list: List = serde_json::from_str(text).context("the list is damaged")?;
    ensure!(list.plugin == plugin, "the list is for another plugin");
    ensure!(list.items.len() <= MAX_ITEMS, "the list is damaged");
    list.items.retain(|i| {
        !i.id.is_empty()
            && !i.name.is_empty()
            && i.name.chars().count() <= 60
            && i.text.values().all(|t| t.chars().count() <= 400)
            && url::Url::parse(&i.link).is_ok_and(|u| u.scheme() == "https")
    });
    Ok(list)
}

pub struct Lists {
    dir: PathBuf,
    origin: String,
    key: String,
    /// when each was last asked for in this run, and whether that worked
    asked: tokio::sync::Mutex<HashMap<String, (SystemTime, bool)>>,
}

impl Lists {
    pub fn new(data_dir: &Path) -> Lists {
        let (origin, key) = crate::updates::source();
        Lists {
            dir: data_dir.join("choices"),
            origin,
            key,
            asked: Default::default(),
        }
    }

    fn open(&self, signed: &[u8], plugin: &str) -> anyhow::Result<List> {
        read(
            &update_list::signed_text(signed, &self.key, PURPOSE)?,
            plugin,
        )
    }

    async fn download(&self, name: &str, plugin: &str) -> anyhow::Result<()> {
        let mut resp = crate::updates::client()?
            .get(format!("{}choices/{name}.json", self.origin))
            .send()
            .await?;
        // nothing was published yet
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        ensure!(resp.status().is_success(), "HTTP {}", resp.status());
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            ensure!(body.len() <= MAX_LIST, "the list is damaged");
        }
        self.open(&body, plugin)?;
        std::fs::create_dir_all(&self.dir)?;
        let file = self.dir.join(format!("{name}.json"));
        theme::look_edit::write_atomic(&file, std::str::from_utf8(&body)?)
    }

    /// the newest list there is, empty when there is none; never waits long
    pub async fn get(&self, plugin: &str, name: &str) -> List {
        if !list_name(name) {
            return List::default();
        }
        let file = self.dir.join(format!("{name}.json"));
        let mut asked = self.asked.lock().await;
        let past = |t: SystemTime| t.elapsed().unwrap_or(Duration::MAX);
        let fresh = match asked.get(name) {
            Some((at, worked)) => past(*at) < if *worked { EVERY } else { RETRY },
            None => std::fs::metadata(&file)
                .and_then(|m| m.modified())
                .is_ok_and(|at| past(at) < EVERY),
        };
        if !fresh {
            let got = tokio::time::timeout(WAIT, self.download(name, plugin))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in time")));
            if let Err(e) = &got {
                warn!(name, error = %format!("{e:#}"), "a list of choices was not updated");
            }
            asked.insert(name.into(), (SystemTime::now(), got.is_ok()));
        }
        std::fs::read(&file)
            .ok()
            .and_then(|b| {
                self.open(&b, plugin)
                    .inspect_err(|e| warn!(name, error = %e, "a kept list of choices"))
                    .ok()
            })
            .unwrap_or_default()
    }
}

/// `{title, text, check, covers, current, items: [{id, name, text, link, address, set,
/// known, host}]}`; `covers`: the settings that need no line of their own
pub fn view(cfg: &LoadedConfig, id: &str, wiring: &Wiring, list: &List) -> Value {
    let env = plugin_settings::values(cfg, id);
    let has = |c: &Choice| {
        c.input()
            .is_none_or(|k| env.get(k).is_some_and(|v| !v.is_empty()))
    };
    let chosen = |c: &Choice| has(c) && c.set.iter().all(|(k, v)| env.get(k) == Some(v));
    let current = wiring.options.iter().find(|(_, c)| chosen(c));
    // the plain form also has a place for a key without a name of its own
    let form = plugin_settings::get(cfg, id).unwrap_or_default();
    let nameless = form["fields"].as_array().into_iter().flatten().filter(|f| {
        f["kind"] == "secret"
            && f["set"] == false
            && wiring.options.values().any(|c| c.secret.is_some())
    });
    let covers: std::collections::BTreeSet<&str> = wiring
        .options
        .values()
        .flat_map(|c| c.set.keys().map(String::as_str).chain(c.input()))
        .chain(nameless.filter_map(|f| f["key"].as_str()))
        .collect();
    let items: Vec<Value> = list
        .items
        .iter()
        .map(|i| {
            let c = wiring.options.get(&i.id);
            json!({
                "id": i.id, "name": i.name, "text": i.text, "link": i.link,
                "known": c.is_some(),
                "address": c.is_some_and(|c| c.address.is_some()),
                "host": c.and_then(|c| c.host.as_deref()).unwrap_or_default(),
                "set": c.is_some_and(has),
            })
        })
        .collect();
    json!({
        "title": list.title, "text": list.text, "items": items,
        "check": wiring.check.is_some(),
        "covers": if list.items.is_empty() { Default::default() } else { covers },
        "current": current.map(|(k, _)| k.as_str()).unwrap_or_default(),
    })
}

/// work with `choice` from now on; an empty `value` keeps the key it has
pub fn choose(
    cfg: &LoadedConfig,
    id: &str,
    wiring: &Wiring,
    choice: &str,
    value: &str,
) -> Result<bool, String> {
    let c = wiring.options.get(choice).ok_or("plugin_too_old")?;
    let value = value.trim();
    if c.address.is_some() && !value.is_empty() {
        let ok = url::Url::parse(value).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
        if !ok {
            return Err("the address must start with http:// or https://".into());
        }
    }
    let changed = plugin_settings::choose(cfg, id, c, value)?;
    Ok(open_host(cfg, id, wiring)? || changed)
}

/// plugins may reach the service that is in use, also when it was set in the plain form
pub fn open_host(cfg: &LoadedConfig, id: &str, wiring: &Wiring) -> Result<bool, String> {
    let env = plugin_settings::values(cfg, id);
    let filled = |k: &str| env.get(k).filter(|v| !v.is_empty());
    // what every option sets is what tells them apart; a key under another name is the
    // person's own way to do it
    let tells = |k: &str| wiring.options.values().all(|c| c.set.contains_key(k));
    let current = wiring.options.values().find(|c| {
        let mut of_all = c.set.iter().filter(|(k, _)| tells(k)).peekable();
        of_all.peek().is_some() && of_all.all(|(k, v)| env.get(k) == Some(v))
    });
    let host = current.and_then(|c| match (&c.host, &c.address) {
        (Some(h), _) => Some(h.clone()),
        (None, Some(a)) => filled(a).and_then(|a| crate::ai_setup::allowed_host(a)),
        _ => None,
    });
    let Some(host) = host else { return Ok(false) };
    let pages = wiring.reads_pages && plugin_settings::let_read(cfg, id)?;
    Ok(plugin_settings::let_through(cfg, &host, true)? || pages)
}

/// take the key or the address of `choice` out
pub fn forget(cfg: &LoadedConfig, id: &str, wiring: &Wiring, choice: &str) -> Result<bool, String> {
    let c = wiring.options.get(choice).ok_or("plugin_too_old")?;
    // one's own server may be used for something else too
    let closed = match &c.host {
        Some(h) => plugin_settings::let_through(cfg, h, false)?,
        None => false,
    };
    let removed = match c.input() {
        Some(k) => plugin_settings::remove(cfg, id, k)?,
        None => false,
    };
    Ok(closed || removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn signed(payload: &str, purpose: &str) -> (Vec<u8>, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let sig = hex(key.sign(format!("{purpose}{payload}").as_bytes()).as_ref());
        let list = json!({"payload": payload, "signature": sig}).to_string();
        (list.into_bytes(), hex(key.public_key().as_ref()))
    }

    /// answers every request with `body` and counts them
    async fn server(status: &'static str, body: Vec<u8>) -> (String, Arc<AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", l.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = c.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = c.write_all(head.as_bytes()).await;
                let _ = c.write_all(&body).await;
            }
        });
        (origin, count)
    }

    fn lists(dir: &Path, origin: String, key: String) -> Lists {
        Lists {
            dir: dir.join("choices"),
            origin,
            key,
            asked: Default::default(),
        }
    }

    fn payload() -> String {
        json!({"plugin": "p", "items": [
            {"id": "a", "name": "A", "text": {"en": "t"}, "link": "https://x.y/"},
            {"id": "b", "name": "B", "link": "http://x.y/"},
            {"id": "c", "name": "C", "link": "--help"}
        ]})
        .to_string()
    }

    #[tokio::test]
    async fn a_signed_list_is_taken_kept_and_not_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let (body, key) = signed(&payload(), PURPOSE);
        let (origin, count) = server("200 OK", body).await;
        let l = lists(dir.path(), origin, key.clone());
        // only links that open a web page
        assert_eq!(l.get("p", "one").await.items.len(), 1);
        assert_eq!(l.get("p", "one").await.items[0].id, "a");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        // it does not speak for another plugin
        assert!(l.get("other", "one").await.items.is_empty());
        // the next start, the server is gone, the copy is young
        let l = lists(dir.path(), "http://127.0.0.1:1/".into(), key);
        assert_eq!(l.get("p", "one").await.items.len(), 1);
        assert!(l.asked.lock().await.is_empty());
        // a copy somebody changed does not count
        std::fs::write(dir.path().join("choices/one.json"), "{}").unwrap();
        assert!(l.get("p", "one").await.items.is_empty());
        assert!(l.get("p", "../one").await.items.is_empty());
    }

    #[tokio::test]
    async fn without_a_good_list_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        // signed, but as something else
        let (body, key) = signed(&payload(), "vynkor-widgets-v1\n");
        for (status, body, worked) in [("200 OK", body, false), ("404 Not Found", vec![], true)] {
            let (origin, _) = server(status, body).await;
            let l = lists(dir.path(), origin, key.clone());
            assert!(l.get("p", "one").await.items.is_empty());
            assert_eq!(l.asked.lock().await["one"].1, worked);
            assert!(!dir.path().join("choices").exists());
        }
    }
}
