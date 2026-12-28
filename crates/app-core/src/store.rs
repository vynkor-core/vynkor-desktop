//! Plugin store: the signed registry `vynm` uses, read and installed from the
//! app. Same config keys, ledger, plugin dir and drop-ins as `vynm`, so the
//! two never disagree about what is installed. A plugin installed here runs
//! after the next kernel start (the kernel reads `plugins.d/` when it starts).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use vynkor_manager::cli::Ctx;
use vynkor_manager::dropin::{
    remove_plugin_config, uninstall, write_plugin_config, DropinParams, DropinWrite,
};
use vynkor_manager::installer::install as vynm_install;
use vynkor_manager::registry::{fetch_registry, registry_cache_path, RegistryCache, RegistryEntry};
use vynkor_manager::source::RegistrySource;
use vynkor_manager::state::load_state;
use vynkor_manager::VynmError;

use crate::config::LoadedConfig;

pub use ipc_local::BASE_PLUGINS;

const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 100_000;

/// one plugin of the catalog, newest version only
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoreItem {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    /// `stable|beta|deprecated`
    pub status: String,
    pub version: String,
    pub source_url: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub versions: Vec<String>,
    /// installed version; `""` when a drop-in exists that the store did not
    /// write (a hand-made or locally built plugin); `None` when not installed
    pub installed: Option<String>,
    /// a newer version than the installed one is in the store
    pub update: bool,
}

/// the result of one install
#[derive(Debug, PartialEq)]
pub enum Installed {
    Done {
        slug: String,
        version: String,
        /// the drop-in already existed and was kept as it is
        kept_dropin: bool,
        /// plugins it needs that are not installed
        missing: Vec<String>,
        /// plugins it can do without, but does more with, that are not installed
        helpful: Vec<String>,
    },
    /// this version is installed already and has its drop-in; nothing to do
    Current { slug: String, version: String },
    /// the plugin asks for permissions the caller has not accepted; nothing
    /// was written
    NeedsConsent {
        slug: String,
        permissions: Vec<String>,
    },
}

pub struct Store {
    source: RegistrySource,
    plugins_dir: PathBuf,
    tmp_dir: PathBuf,
}

impl Store {
    /// the first registry source of the config, as `vynm` would pick it
    pub fn from_config(cfg: &LoadedConfig) -> Result<Store, String> {
        #[cfg(target_os = "macos")]
        vynkor_manager::data_snapshot::set_config_data_dir(cfg.kernel.data_dir.clone());

        let ctx = Ctx::load(&cfg.path.to_string_lossy()).map_err(|e| e.to_string())?;
        let source = ctx.resolve_source(None).map_err(|e| e.to_string())?;
        let plugins_dir = cfg
            .kernel
            .plugins_dir
            .clone()
            .unwrap_or_else(|| cfg.path.with_file_name("plugins.d"));
        Ok(Store {
            source,
            plugins_dir,
            tmp_dir: ctx.tmp_dir,
        })
    }

    /// the catalog, merged with what is installed here. `refresh` skips the
    /// registry cache; a network failure falls back to the last verified copy
    pub async fn catalog(&self, refresh: bool) -> Result<Vec<StoreItem>, String> {
        let entries = fetch_registry(&self.source, refresh, &self.tmp_dir)
            .await
            .map_err(|e| format!("the plugin store is unreachable: {e}"))?;
        Ok(self.items(&entries))
    }

    /// Display metadata for the local plugins screen without a network request.
    pub(crate) fn cached_entries(&self) -> Vec<RegistryEntry> {
        let path = registry_cache_path(&self.tmp_dir, &self.source);
        std::fs::read(path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<RegistryCache>(&raw).ok())
            .map_or_else(Vec::new, |cache| latest(&cache.entries))
    }

    fn items(&self, entries: &[RegistryEntry]) -> Vec<StoreItem> {
        let state = load_state(&self.tmp_dir);
        latest(entries)
            .iter()
            .map(|e| {
                let installed = match state.get(&e.slug) {
                    Some(rec) => Some(rec.version.clone()),
                    None if self.dropin(&e.slug).exists() => Some(String::new()),
                    None => None,
                };
                let update = installed
                    .as_deref()
                    .is_some_and(|v| !v.is_empty() && newer(&e.version, v));
                let mut versions: Vec<_> = entries
                    .iter()
                    .filter(|candidate| {
                        candidate.slug == e.slug
                            && !candidate.is_revoked()
                            && candidate.status != "hidden"
                    })
                    .filter_map(|candidate| {
                        semver(&candidate.version).map(|version| (version, &candidate.version))
                    })
                    .collect();
                versions.sort_unstable_by(|a, b| b.cmp(a));
                versions.dedup();
                StoreItem {
                    slug: e.slug.clone(),
                    name: if e.name.is_empty() {
                        e.slug.clone()
                    } else {
                        e.name.clone()
                    },
                    description: e.description.clone(),
                    category: e.category.clone(),
                    tags: e.tags.clone(),
                    status: e.status.clone(),
                    version: e.version.clone(),
                    source_url: e.source_url.clone(),
                    permissions: e.permissions.clone(),
                    versions: versions
                        .into_iter()
                        .map(|(_, version)| version.clone())
                        .collect(),
                    installed,
                    update,
                }
            })
            .collect()
    }

    fn dropin(&self, slug: &str) -> PathBuf {
        self.plugins_dir.join(format!("{slug}.yaml"))
    }

    fn is_installed(&self, slug: &str) -> bool {
        load_state(&self.tmp_dir).get(slug).is_some() || self.dropin(slug).exists()
    }

    /// download, verify (signature + sha256 against the pinned key), unpack
    /// and add the drop-in. `accepted`: the permissions the user agreed to;
    /// asking for more returns `NeedsConsent` before anything is written
    pub async fn install(&self, slug: &str, accepted: &[String]) -> Result<Installed, String> {
        let entries = fetch_registry(&self.source, false, &self.tmp_dir)
            .await
            .map_err(|e| format!("the plugin store is unreachable: {e}"))?;
        let entry = latest(&entries)
            .into_iter()
            .find(|e| e.slug == slug)
            .ok_or_else(|| format!("'{slug}' is not in the plugin store"))?;
        let same = load_state(&self.tmp_dir)
            .get(slug)
            .is_some_and(|r| r.version == entry.version);
        if !cfg!(target_os = "macos") && same && self.dropin(slug).exists() {
            return Ok(Installed::Current {
                slug: slug.to_string(),
                version: entry.version,
            });
        }
        let asked: Mutex<Option<Vec<String>>> = Mutex::new(None);
        let result = vynm_install(
            std::slice::from_ref(&entry),
            slug,
            &self.source,
            &self.tmp_dir,
            MAX_ARCHIVE_BYTES,
            MAX_EXTRACTED_BYTES,
            MAX_ARCHIVE_ENTRIES,
            |manifest| {
                let extra: Vec<String> = manifest
                    .permissions
                    .iter()
                    .filter(|p| !accepted.contains(p))
                    .cloned()
                    .collect();
                if extra.is_empty() {
                    return Ok(());
                }
                if let Ok(mut a) = asked.lock() {
                    *a = Some(manifest.permissions.clone());
                }
                Err(VynmError::InvalidInput("permissions not accepted".into()))
            },
        )
        .await;
        if let Some(permissions) = asked.into_inner().ok().flatten() {
            return Ok(Installed::NeedsConsent {
                slug: slug.to_string(),
                permissions,
            });
        }
        let done = result.map_err(|e| e.to_string())?;
        let written = write_plugin_config(
            &self.plugins_dir,
            &DropinParams {
                slug: &done.slug,
                plugin_id: &done.plugin_id,
                binary_path: &done.binary_path,
                sandbox: done.sandbox_hint,
            },
        )
        .map_err(|e| e.to_string())?;
        let absent = |key| -> Vec<String> {
            manifest_list(&done.binary_path, key)
                .into_iter()
                // `tts@1` is an interface: several plugins can provide it
                .filter(|r| !r.contains('@') && !self.is_installed(r))
                .collect()
        };
        let (missing, helpful) = (absent("requires"), absent("uses"));
        Ok(Installed::Done {
            slug: done.slug,
            version: done.version,
            kept_dropin: !matches!(written, DropinWrite::Written(_)),
            missing,
            helpful,
        })
    }

    /// drop the drop-in, the files and the ledger record. A running instance
    /// keeps going until the kernel restarts
    pub fn remove(&self, slug: &str) -> Result<(), String> {
        let had_dropin =
            remove_plugin_config(&self.plugins_dir, slug).map_err(|e| e.to_string())?;
        match uninstall(slug, &self.tmp_dir) {
            Ok(()) => Ok(()),
            // a hand-made drop-in with no files of ours: removing it is enough
            Err(VynmError::PluginNotFound(_)) if had_dropin => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// the base plugins that are in the store and not installed yet
    pub async fn missing_base(&self) -> Result<(Vec<String>, Vec<String>), String> {
        let items = self.catalog(false).await?;
        let mut missing = Vec::new();
        let mut absent = Vec::new();
        for slug in BASE_PLUGINS {
            match items.iter().find(|i| i.slug == slug) {
                Some(i) if i.installed.is_none() => missing.push(slug.to_string()),
                Some(_) => {}
                None if !self.is_installed(slug) => absent.push(slug.to_string()),
                None => {}
            }
        }
        Ok((missing, absent))
    }
}

/// a list of plugin ids (`requires`, `uses`) in the installed manifest next to
/// the binary
fn manifest_list(binary: &Path, key: &str) -> Vec<String> {
    let Some(dir) = binary.parent() else {
        return Vec::new();
    };
    std::fs::read_to_string(dir.join("plugin.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| {
            v.get(key)?.as_array().map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(String::from))
                    .collect()
            })
        })
        .unwrap_or_default()
}

fn semver(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// `a` is a newer version than `b`; unparsable versions never count as newer
pub fn newer(a: &str, b: &str) -> bool {
    match (semver(a), semver(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// the newest installable version of every plugin: revoked entries and
/// `hidden` plugins are left out; sorted by display name
pub fn latest(entries: &[RegistryEntry]) -> Vec<RegistryEntry> {
    let mut out: Vec<RegistryEntry> = Vec::new();
    for e in entries {
        if e.is_revoked() || e.status == "hidden" || semver(&e.version).is_none() {
            continue;
        }
        match out.iter_mut().find(|o| o.slug == e.slug) {
            Some(o) if newer(&e.version, &o.version) => *o = e.clone(),
            Some(_) => {}
            None => out.push(e.clone()),
        }
    }
    out.sort_by_key(|e| {
        if e.name.is_empty() {
            e.slug.to_lowercase()
        } else {
            e.name.to_lowercase()
        }
    });
    out
}

/// every word of `query` is found in the name, slug, description, category
/// or a tag (any case); an empty query matches everything
pub fn matches(item: &StoreItem, query: &str) -> bool {
    let hay = format!(
        "{} {} {} {} {}",
        item.name,
        item.slug,
        item.description,
        item.category,
        item.tags.join(" ")
    )
    .to_lowercase();
    query
        .split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

/// `ctl store` lines: name, version, state, category, description; only the
/// items matching `query`
pub fn render(items: &[serde_json::Value], query: &str) -> String {
    let mut out = Vec::new();
    for item in items
        .iter()
        .filter_map(|v| serde_json::from_value::<StoreItem>(v.clone()).ok())
        .filter(|i| matches(i, query))
    {
        let state = match (&item.installed, item.update) {
            (Some(v), true) => format!("installed {v}, update"),
            (Some(v), false) if v.is_empty() => "installed (not from the store)".into(),
            (Some(_), false) => "installed".into(),
            (None, _) => String::new(),
        };
        let status = if item.status == "stable" {
            String::new()
        } else {
            format!(" [{}]", item.status)
        };
        out.push(format!(
            "{} ({}) {}{status}  {}  {}\n    {}",
            item.name, item.slug, item.version, state, item.category, item.description
        ));
    }
    if out.is_empty() {
        "no plugins found".into()
    } else {
        out.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slug: &str, version: &str, status: &str) -> RegistryEntry {
        RegistryEntry {
            id: slug.into(),
            slug: slug.into(),
            name: String::new(),
            description: String::new(),
            version: version.into(),
            permissions: vec![],
            archive_url: String::new(),
            source_url: String::new(),
            sha256: String::new(),
            min_kernel_version: String::new(),
            max_kernel_version: String::new(),
            signature: String::new(),
            status: status.into(),
            category: String::new(),
            tags: vec![],
        }
    }

    #[test]
    fn latest_picks_newest_and_skips_revoked_and_hidden() {
        let got = latest(&[
            entry("agent", "0.1.2", "stable"),
            entry("agent", "0.1.10", "stable"),
            entry("agent", "0.1.9", "stable"),
            entry("agent", "0.2.0", "revoked"),
            entry("secret", "1.0.0", "hidden"),
            entry("ai", "x", "stable"),
        ]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].version, "0.1.10");
    }

    #[test]
    fn detail_lists_only_distinct_available_versions_in_numeric_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            source: RegistrySource::default(),
            plugins_dir: dir.path().join("plugins.d"),
            tmp_dir: dir.path().into(),
        };
        let mut current = entry("notes", "1.0.10", "stable");
        current.permissions.push("events".into());
        let items = store.items(&[
            entry("notes", "1.0.9", "stable"),
            entry("notes", "1.0.9", "stable"),
            entry("notes", "1.0.11", "revoked"),
            entry("notes", "1.0.12", "hidden"),
            entry("notes", "invalid", "stable"),
            entry("tasks", "2.0.0", "stable"),
            current,
        ]);
        assert_eq!(items[0].versions, ["1.0.10", "1.0.9"]);
        assert_eq!(items[0].permissions, ["events"]);
    }

    #[test]
    fn newer_compares_numerically() {
        assert!(newer("0.1.10", "0.1.9"));
        assert!(!newer("0.1.9", "0.1.9"));
        assert!(!newer("bad", "0.1.0"));
    }

    #[test]
    fn search_needs_every_word_anywhere() {
        let item = StoreItem {
            slug: "vector-db".into(),
            name: "Vector DB".into(),
            description: "Embedding store with cosine similarity".into(),
            category: "storage".into(),
            tags: vec!["memory".into()],
            status: "stable".into(),
            version: "0.1.0".into(),
            source_url: String::new(),
            permissions: Vec::new(),
            versions: Vec::new(),
            installed: None,
            update: false,
        };
        assert!(matches(&item, ""));
        assert!(matches(&item, "COSINE memory"));
        assert!(matches(&item, "storage vector"));
        assert!(!matches(&item, "memory email"));
    }
}
