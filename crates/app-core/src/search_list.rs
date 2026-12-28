//! Which services the assistant can search the web with. The list is a signed
//! file on dl.vynkor.win, so that one can be added or taken away without a new
//! version of the app. It is looked at when the page is opened, once a day at
//! most; the last good copy is kept, and the app brings one of its own.
//!
//! The list only names services. The key a person enters stays on this computer,
//! in the settings of the `search` plugin.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::warn;

use crate::config::LoadedConfig;
use crate::plugin_settings;

const MAX_LIST: usize = 64 * 1024;
const MAX_SERVICES: usize = 30;
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);
/// the page waits for it
const WAIT: Duration = Duration::from_secs(5);
/// goes before the signed text, see `update_list::PURPOSE`
pub const PURPOSE: &str = "vynkor-search-v1\n";
const BUILT_IN: &str = include_str!("search_list.json");

const PLUGIN: &str = "search";
const PROVIDER: &str = "SEARCH_PLUGIN_PROVIDER";
const ADDRESS: &str = "SEARCH_PLUGIN_SEARXNG_URL";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    pub name: String,
    /// `key`: works with a key from the service; `address`: a server of one's own
    pub kind: String,
    /// what the `search` plugin calls it
    pub provider: String,
    #[serde(default)]
    pub key_env: String,
    /// the address the `network` plugin has to let through
    #[serde(default)]
    pub host: String,
    /// by language
    pub text: BTreeMap<String, String>,
    /// where to get the key or the server
    pub link: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub providers: Vec<Service>,
}

impl Service {
    fn fits(&self) -> bool {
        // a list must not be able to name another secret of this computer
        let key = self.key_env.strip_prefix("SEARCH_").is_some_and(|k| {
            k.ends_with("_KEY")
                && !k.starts_with("PLUGIN_")
                && k.len() <= 60
                && k.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        });
        // a name on the internet: not this computer or its network
        let host = self.host.len() <= 100
            && self.host.split('.').count() >= 2
            && self.host.split('.').all(|p| {
                !p.is_empty()
                    && p.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            && self.host.ends_with(|c: char| c.is_ascii_lowercase())
            && ![".local", ".lan", ".internal", ".localhost", ".home"]
                .iter()
                .any(|end| self.host.ends_with(end));
        let short = |s: &str, max: usize| !s.is_empty() && s.chars().count() <= max;
        (self.kind == "key" && key && host || self.kind == "address")
            && short(&self.id, 40)
            && short(&self.name, 60)
            && short(&self.provider, 40)
            && self.text.values().all(|t| t.chars().count() <= 400)
            && self.link.len() <= 300
            && url::Url::parse(&self.link).is_ok_and(|u| u.scheme() == "https")
    }

    /// where its key or address is kept
    fn setting(&self) -> &str {
        if self.kind == "key" {
            &self.key_env
        } else {
            ADDRESS
        }
    }
}

fn read(text: &str) -> anyhow::Result<List> {
    let raw: Value = serde_json::from_str(text).context("the list is damaged")?;
    let all = raw["providers"].as_array().context("the list is damaged")?;
    ensure!(all.len() <= MAX_SERVICES, "the list is damaged");
    // an entry of a kind this version does not know is for a newer one
    let providers = all
        .iter()
        .filter_map(|p| serde_json::from_value::<Service>(p.clone()).ok())
        .filter(Service::fits)
        .collect();
    Ok(List { providers })
}

pub struct SearchList {
    file: PathBuf,
    origin: String,
    key: String,
    /// when it was last asked for in this run, and whether that worked
    asked: tokio::sync::Mutex<Option<(SystemTime, bool)>>,
}

impl SearchList {
    pub fn new(data_dir: &Path) -> SearchList {
        let (origin, key) = crate::updates::source();
        SearchList {
            file: data_dir.join("search-list.json"),
            origin,
            key,
            asked: Default::default(),
        }
    }

    fn open(&self, signed: &[u8]) -> anyhow::Result<List> {
        read(&update_list::signed_text(signed, &self.key, PURPOSE)?)
    }

    fn kept(&self) -> List {
        std::fs::read(&self.file)
            .ok()
            .and_then(|b| {
                self.open(&b)
                    .inspect_err(|e| warn!(error = %e, "the kept list of search services"))
                    .ok()
            })
            .unwrap_or_else(|| read(BUILT_IN).expect("the list the app brings"))
    }

    async fn download(&self) -> anyhow::Result<()> {
        let mut resp = crate::updates::client()?
            .get(format!("{}search.json", self.origin))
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
        self.open(&body)?;
        theme::look_edit::write_atomic(&self.file, std::str::from_utf8(&body)?)
    }

    /// the newest list there is; never fails and never waits long
    pub async fn get(&self) -> List {
        let mut asked = self.asked.lock().await;
        let past = |t: SystemTime| t.elapsed().unwrap_or(Duration::MAX);
        let fresh = match *asked {
            Some((at, worked)) => past(at) < if worked { EVERY } else { RETRY },
            None => std::fs::metadata(&self.file)
                .and_then(|m| m.modified())
                .is_ok_and(|at| past(at) < EVERY),
        };
        if !fresh {
            let got = tokio::time::timeout(WAIT, self.download())
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in time")));
            if let Err(e) = &got {
                warn!(error = %format!("{e:#}"), "the list of search services was not updated");
            }
            *asked = Some((SystemTime::now(), got.is_ok()));
        }
        self.kept()
    }
}

/// the settings of the plugin by name, and the providers it knows; None: not installed
fn plugin(cfg: &LoadedConfig) -> Option<(BTreeMap<String, Value>, Vec<Value>)> {
    let form = plugin_settings::get(cfg, PLUGIN).ok()?;
    let fields: BTreeMap<String, Value> = form["fields"]
        .as_array()?
        .iter()
        .map(|f| (f["key"].as_str().unwrap_or_default().into(), f.clone()))
        .collect();
    let knows = fields.get(PROVIDER)?["options"].as_array()?.clone();
    Some((fields, knows))
}

/// `{here, current, services: [{id, name, kind, text, link, set, known}]}`
pub fn view(cfg: &LoadedConfig, list: &List) -> Value {
    let Some((fields, knows)) = plugin(cfg) else {
        return json!({"here": false, "current": "", "services": []});
    };
    let is_set = |s: &Service| {
        fields.get(s.setting()).is_some_and(|f| f["set"] == true)
            // a key that is not the one in use is not among the fields
            || plugin_settings::is_set(cfg, PLUGIN, s.setting())
    };
    let provider = fields[PROVIDER]["value"]
        .as_str()
        .filter(|p| !p.is_empty())
        .unwrap_or("brave");
    let current = list
        .providers
        .iter()
        .find(|s| s.provider == provider && is_set(s));
    let services: Vec<Value> = list
        .providers
        .iter()
        .map(|s| {
            json!({
                "id": s.id, "name": s.name, "kind": s.kind, "text": s.text, "link": s.link,
                "set": is_set(s), "known": knows.iter().any(|k| *k == s.provider),
            })
        })
        .collect();
    json!({"here": true, "current": current.map(|s| s.id.as_str()).unwrap_or_default(), "services": services})
}

/// search with service `id` from now on; an empty `value` keeps the key it has
pub fn choose(cfg: &LoadedConfig, list: &List, id: &str, value: &str) -> Result<bool, String> {
    let s = list
        .providers
        .iter()
        .find(|s| s.id == id)
        .ok_or("this service is not in the list any more")?;
    let (_, knows) = plugin(cfg).ok_or("the `search` plugin is not set up on this computer")?;
    if !knows.iter().any(|k| *k == s.provider) {
        return Err("search_plugin_too_old".into());
    }
    let value = value.trim();
    if value.is_empty() && !plugin_settings::is_set(cfg, PLUGIN, s.setting()) {
        return Err("a key or an address is needed".into());
    }
    if s.kind == "address" && !value.is_empty() {
        let ok = url::Url::parse(value).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
        if !ok {
            return Err("the address must start with http:// or https://".into());
        }
    }
    let host = if s.kind == "key" {
        Some(s.host.clone())
    } else {
        crate::ai_setup::allowed_host(value)
    };
    let opened = host.map_or(Ok(false), |h| plugin_settings::let_through(cfg, &h, true))?;
    let key = (s.kind == "key").then_some(s.key_env.as_str());
    plugin_settings::choose_search(cfg, PLUGIN, &s.provider, key, s.setting(), value)
        .map(|changed| changed || opened)
}

/// take the key or the address of service `id` out
pub fn forget(cfg: &LoadedConfig, list: &List, id: &str) -> Result<bool, String> {
    let s = list
        .providers
        .iter()
        .find(|s| s.id == id)
        .ok_or("this service is not in the list any more")?;
    // one's own server may be used for something else too
    let closed = s.kind == "key" && plugin_settings::let_through(cfg, &s.host, false)?;
    Ok(plugin_settings::remove(cfg, PLUGIN, s.setting())? || closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn signed(payload: &str, purpose: &str) -> (Vec<u8>, String) {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let sig = hex(key.sign(format!("{purpose}{payload}").as_bytes()).as_ref());
        let list = json!({"payload": payload, "signature": sig}).to_string();
        (list.into_bytes(), hex(key.public_key().as_ref()))
    }

    /// answers every request with `body` and counts them
    async fn server(
        status: &'static str,
        body: Vec<u8>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", l.local_addr().unwrap());
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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

    fn list_at(dir: &Path, origin: String, key: String) -> SearchList {
        SearchList {
            file: dir.join("search-list.json"),
            origin,
            key,
            asked: Default::default(),
        }
    }

    fn one(id: &str) -> Value {
        json!({"id": id, "name": id, "kind": "key", "provider": "brave",
               "key_env": "SEARCH_NEW_KEY", "host": "api.x.y", "text": {"en": "t"}, "link": "https://x.y/"})
    }

    #[test]
    fn the_list_the_app_brings_is_whole() {
        let raw: Value = serde_json::from_str(BUILT_IN).unwrap();
        let n = raw["providers"].as_array().unwrap().len();
        let list = read(BUILT_IN).unwrap();
        assert_eq!(list.providers.len(), n);
        for s in &list.providers {
            assert!(s.text.contains_key("en") && s.text.contains_key("ru"));
        }
    }

    #[test]
    fn an_entry_that_could_harm_is_left_out() {
        let with = |k: &str, v: Value| {
            let mut p = one("a");
            p[k] = v;
            read(&json!({ "providers": [p, one("good")] }).to_string())
                .unwrap()
                .providers
                .len()
        };
        assert_eq!(with("name", "fine".into()), 2);
        for (k, v) in [
            ("key_env", "DEEPSEEK_API_KEY"),
            ("key_env", "SEARCH_PLUGIN_PROVIDER_KEY"),
            ("key_env", "SEARCH_a=b_KEY"),
            ("host", "127.0.0.1"),
            ("host", "localhost"),
            ("host", "nas.local"),
            ("host", "a.b,evil.c"),
            ("host", ""),
            ("link", "http://x.y/"),
            ("link", "file:///etc/passwd"),
            ("link", "--help"),
            ("kind", "of a newer version"),
            ("id", ""),
        ] {
            assert_eq!(with(k, v.into()), 1, "{k}={v}");
        }
        assert!(read("[]").is_err());
    }

    #[tokio::test]
    async fn a_signed_list_is_taken_kept_and_not_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let (body, key) = signed(&json!({"providers": [one("new")]}).to_string(), PURPOSE);
        let (origin, count) = server("200 OK", body).await;
        let l = list_at(dir.path(), origin, key.clone());
        assert_eq!(l.get().await.providers[0].id, "new");
        assert_eq!(l.get().await.providers[0].id, "new");
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        // the next start, the server is gone, the copy is young
        let l = list_at(dir.path(), "http://127.0.0.1:1/".into(), key.clone());
        assert_eq!(l.get().await.providers[0].id, "new");
        assert!(l.asked.lock().await.is_none());
        // a copy somebody changed does not count
        std::fs::write(dir.path().join("search-list.json"), "{}").unwrap();
        assert_eq!(l.get().await.providers[0].id, "brave");
    }

    #[tokio::test]
    async fn a_wrong_signature_or_no_file_leaves_what_there_is() {
        let dir = tempfile::tempdir().unwrap();
        let text = json!({"providers": [one("new")]}).to_string();
        // signed, but as something else
        let (body, key) = signed(&text, "vynkor-widgets-v1\n");
        for (status, body, worked) in [("200 OK", body, false), ("404 Not Found", vec![], true)] {
            let (origin, _) = server(status, body).await;
            let l = list_at(dir.path(), origin, key.clone());
            assert_eq!(l.get().await.providers[0].id, "brave");
            assert_eq!(l.asked.lock().await.unwrap().1, worked);
            assert!(!dir.path().join("search-list.json").exists());
        }
    }
}
