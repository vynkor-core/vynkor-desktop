//! the Store screen's state: the catalog, search and category filter, one
//! install or removal at a time, the permission and removal dialogs. No
//! drawing here, so it is testable.

use ipc_local::{Request, Response};
use serde::Deserialize;

use crate::{groups, sets};

/// one catalog entry as app-core sends it (`Response::Store`)
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Item {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub status: String,
    pub version: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub versions: Vec<String>,
    /// installed version; `""` for a plugin the store did not install
    #[serde(default)]
    pub installed: Option<String>,
    #[serde(default)]
    pub update: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Update,
    Remove,
}

impl Action {
    /// `install|update|remove`, for the button's style
    pub fn kind(self) -> &'static str {
        match self {
            Action::Install => "install",
            Action::Update => "update",
            Action::Remove => "remove",
        }
    }

    pub fn label(self) -> String {
        crate::i18n::tr(match self {
            Action::Install => "Install",
            Action::Update => "Update",
            Action::Remove => "Remove",
        })
    }
}

/// a registry category (`integration`, `iot`, …) as the filter chip shows it
pub fn category_label(category: &str) -> String {
    let english = match category {
        "ai" => "AI".to_string(),
        "audio" => "Audio".to_string(),
        "automation" => "Automation".to_string(),
        "data" => "Data".to_string(),
        "desktop" => "Desktop".to_string(),
        "hardware" => "Hardware".to_string(),
        "integration" => "Integrations".to_string(),
        "iot" => "Smart home".to_string(),
        "media" => "Media".to_string(),
        "network" => "Network".to_string(),
        "productivity" => "Productivity".to_string(),
        "security" => "Security".to_string(),
        "system" => "System".to_string(),
        "utility" => "Utilities".to_string(),
        "voice" => "Voice".to_string(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    };
    // the catalog key says it is a category: «System» the category, not the mode
    let key = format!("{english} (category)");
    let t = crate::i18n::tr(&key);
    if t == key {
        english
    } else {
        t
    }
}

/// the group the screen puts it in
pub fn group(item: &Item) -> &'static str {
    groups::of(&item.slug, &item.category)
}

/// what the item's button does
pub fn action(item: &Item) -> Action {
    match (&item.installed, item.update) {
        (None, _) => Action::Install,
        (Some(_), true) => Action::Update,
        (Some(_), false) => Action::Remove,
    }
}

/// the line under the name: what is installed
pub fn state_text(item: &Item) -> String {
    match (&item.installed, item.update) {
        (None, _) => String::new(),
        (Some(v), true) => crate::i18n::trf("Installed {}, {} available", &[v, &item.version]),
        (Some(v), false) if v.is_empty() => crate::i18n::tr("Installed (not from the store)"),
        (Some(_), false) => crate::i18n::tr("Installed"),
    }
}

/// Short catalog descriptions also used on the public marketplace.
/// Keep the registry name and description as fallbacks for new plugins.
pub fn catalog_copy(item: &Item) -> (String, String) {
    plugin_copy(&item.slug, &item.name, &item.description)
}

pub fn plugin_copy(slug: &str, fallback: &str, description: &str) -> (String, String) {
    let (name, summary) = match slug {
        "home" => (
            Some("Home"),
            "Lights, plugs, covers and locks on ESPHome, Tasmota and Zigbee",
        ),
        "presence" => (
            Some("Presence"),
            "Knows who came home by their phone on the Wi-Fi",
        ),
        "mqtt" => (
            None,
            "Talks to MQTT devices: sensors, relays, firmware updates",
        ),
        "email" => (Some("Email"), "Reads your inbox and sends mail"),
        "calendar" => (Some("Calendar"), "Events, reminders, repeats; imports .ics"),
        "tasks" => (Some("Tasks"), "To-do lists with due dates and tags"),
        "notes" => (Some("Notes"), "Quick notes you can search later"),
        "contacts" => (
            Some("Contacts"),
            "Names, phones and emails the assistant can use",
        ),
        "telegram" => (
            None,
            "Your Telegram account: read, search and send messages",
        ),
        "telegram-bot" => (
            Some("Telegram Bot"),
            "Talk to your assistant from Telegram, by text or voice",
        ),
        "media" => (Some("Media"), "Play, pause, skip and volume in any player"),
        "library" => (Some("Library"), "Finds your music, photos and videos"),
        "capture" => (
            Some("Capture"),
            "Screenshots, screen recording, text from images",
        ),
        "system" => (
            Some("System"),
            "Battery, volume, brightness, lock and power",
        ),
        "launcher" => (Some("Launcher"), "Opens apps and Steam games by name"),
        "window" => (Some("Windows"), "Focus, move, maximize and close windows"),
        "filesystem" => (Some("Files"), "Reads and tidies files in folders you allow"),
        "clipboard" => (Some("Clipboard"), "Copy, paste and clipboard history"),
        "browser" => (Some("Browser"), "Opens and reads tabs in your own browser"),
        "connectivity" => (
            Some("Wi-Fi and Bluetooth"),
            "Connect networks and pair headphones",
        ),
        "hotkey" => (
            Some("Hotkeys"),
            "A key to start talking, and your own shortcuts",
        ),
        "input" => (
            Some("Keyboard and mouse"),
            "Types and clicks for you, each step confirmed",
        ),
        "a11y" => (
            Some("App control"),
            "Presses buttons and fills fields in other apps",
        ),
        "notify" => (
            Some("Notifications"),
            "Desktop alerts, spoken alerts and pushes to your phone",
        ),
        "timers" => (Some("Timers"), "Timers and alarms that ring on time"),
        "maps" => (Some("Maps"), "Places, driving routes and what is nearby"),
        "money" => (Some("Money"), "Spending, budgets and exchange rates"),
        "youtube" => (None, "Finds videos and reads what is said in them"),
        "pdf" => (None, "Reads, joins and splits PDF files"),
        "backup" => (
            Some("Snapshots"),
            "Copies the assistant's data on a schedule",
        ),
        "docker" => (None, "Containers: state, logs, start and stop"),
        "mcp" => (None, "Connects tools of outside MCP servers"),
        "cloud-sync" => (Some("Backup"), "Encrypted backups to WebDAV or S3"),
        "automations" => (Some("Automations"), "When this happens, do that"),
        "scheduler" => (Some("Scheduler"), "Timers and repeating jobs"),
        "weather" => (
            Some("Weather"),
            "Weather now and for the week, no key needed",
        ),
        "rss" => (
            Some("News feeds"),
            "Follows RSS feeds and tells you what is new",
        ),
        "search" => (
            Some("Web search"),
            "Searches the web through Brave or Tavily",
        ),
        "uptime" => (
            Some("Uptime"),
            "Checks your sites and warns when one is down",
        ),
        "metrics" => (Some("Metrics"), "CPU, memory, disk and battery over time"),
        "github" => (None, "Issues, pull requests and CI runs"),
        "ai" => (
            Some("AI"),
            "Connects any model: Vynkor AI, your key or a local one",
        ),
        "agent" => (
            Some("Agent"),
            "Does tasks of several steps using other plugins",
        ),
        "speech" => (
            Some("Speech"),
            "Hears you and speaks back, on your computer or in the cloud",
        ),
        "indexer" => (
            Some("Document search"),
            "Finds things in your notes, documents and PDFs by meaning",
        ),
        "chats" => (
            Some("Chats"),
            "Conversation history shared by all your devices",
        ),
        "daemon" => (
            Some("Voice service"),
            "An always-on voice assistant without a window",
        ),
        "secrets" => (Some("Secrets"), "Keeps passwords and API keys encrypted"),
        "database" => (Some("Database"), "Storage for other plugins"),
        "vector-db" => (Some("Vector DB"), "Search by meaning for other plugins"),
        "sync" => (Some("Sync"), "Keeps settings the same on every device"),
        "sync-client" => (Some("Sync Client"), "The device side of sync"),
        "network" => (Some("Network"), "Safe internet access for other plugins"),
        "mic" => (Some("Microphone"), "Records sound for other plugins"),
        "sound" => (Some("Sound"), "Plays sound for other plugins"),
        "stt" => (Some("STT (old)"), "Replaced by Speech"),
        "tts" => (Some("TTS (old)"), "Replaced by Speech"),
        _ => (None, description),
    };
    let localized_name = name
        .map(|name| {
            let key = format!("{name} (plugin name)");
            let localized = crate::i18n::tr(&key);
            if localized == key {
                name.to_owned()
            } else {
                localized
            }
        })
        .unwrap_or_else(|| fallback.to_owned());
    (localized_name, crate::i18n::tr(summary))
}

/// every word of `query` is in the name, slug, description, category or a tag
pub fn matches(item: &Item, query: &str) -> bool {
    let (name, summary) = catalog_copy(item);
    let hay = format!(
        "{} {} {} {} {} {} {} {}",
        item.name,
        item.slug,
        item.description,
        item.category,
        item.tags.join(" "),
        category_label(&item.category),
        name,
        summary,
    )
    .to_lowercase();
    query
        .split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

/// a permission in words, for the consent dialog
pub fn permission_label(p: &str) -> String {
    let key = p
        .strip_prefix("PERMISSION_")
        .unwrap_or(p)
        .to_ascii_lowercase();
    let text = match key.as_str() {
        "network" => "Reach the internet",
        "storage" => "Keep its own data",
        "secrets" => "Use saved keys and passwords",
        "files_read" => "Read your files",
        "files_write" => "Change your files",
        "home" => "Control smart home devices",
        "audio" => "Play sound",
        "audio_stream" => "Stream audio (microphone or speakers)",
        "screen" => "See your screen",
        "clipboard" => "Read and change the clipboard",
        "launch" => "Start apps",
        "system" => "Control this computer (volume, power, processes)",
        "notify" => "Show notifications",
        "scheduler" => "Run things on a schedule",
        "event_publish" => "Send events to other plugins",
        "ipc_send" => "Call other plugins",
        "ai" => "Use the AI",
        "browser" => "Control the browser",
        "kernel_admin" => "Manage Vynkor itself",
        _ => return p.to_string(),
    };
    crate::i18n::tr(text)
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct StoreModel {
    pub items: Vec<Item>,
    pub runtime: Option<Result<Vec<crate::plugins::Row>, String>>,
    /// a list request is out
    pub loading: bool,
    /// a list has arrived at least once
    pub loaded: bool,
    pub query: String,
    pub selected: Option<String>,
    /// one of `groups`; `""` = all
    pub group: String,
    /// 0 the catalog, 1 what is installed, 2 what has an update
    pub view: i32,
    /// the plugin an install or removal is running for
    pub busy: Option<String>,
    pub error: String,
    /// the last success, in words
    pub notice: String,
    /// something was installed or removed since the app started
    pub restart_needed: bool,
    /// the plugin and the permissions it asks for
    pub consent: Option<(String, Vec<String>)>,
    pub confirm_remove: Option<String>,
    /// «Update all» at work
    pub batch: Option<Batch>,
    /// the set whose permissions are on show, not accepted yet
    pub asked_set: Option<&'static str>,
}

/// every plugin with an update, one after another
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Batch {
    /// the set being installed; empty for «Update all»
    pub set: &'static str,
    waiting: std::collections::VecDeque<String>,
    updated: usize,
    /// what went wrong, a sentence for each plugin
    failed: Vec<String>,
}

impl Batch {
    /// the ones still to do, with the one being updated now
    pub fn left(&self) -> usize {
        self.waiting.len() + 1
    }
}

impl StoreModel {
    pub fn runtime_text(&self, item: &Item) -> String {
        let Some(runtime) = &self.runtime else {
            return state_text(item);
        };
        let Ok(rows) = runtime else {
            return if item.installed.is_some() {
                crate::i18n::tr("Runtime status unavailable")
            } else {
                state_text(item)
            };
        };
        let row = rows
            .iter()
            .find(|row| row.id == item.slug && (row.device.is_empty() || row.device == "local"));
        if let Some(row) = row {
            return if item.update {
                state_text(item)
            } else {
                row.state_line()
            };
        }
        if item.installed.is_some() {
            crate::i18n::tr("Installed, not loaded yet")
        } else {
            state_text(item)
        }
    }

    pub fn scenario_text(&self, item: &Item) -> String {
        let dependencies: &[&str] = match item.slug.as_str() {
            "tasks" => &["database", "notify"],
            "automations" => &["scheduler", "calendar", "notify"],
            _ => return String::new(),
        };
        let Some(Ok(rows)) = &self.runtime else {
            return String::new();
        };
        let unavailable = dependencies
            .iter()
            .copied()
            .filter(|id| {
                !rows.iter().any(|row| {
                    row.id == *id
                        && (row.device.is_empty() || row.device == "local")
                        && matches!(
                            row.state.as_str(),
                            "registered" | "running" | "lazy" | "dormant"
                        )
                })
            })
            .collect::<Vec<_>>();
        if unavailable.is_empty() {
            return String::new();
        }
        crate::i18n::trf(
            "This scenario needs {}. Install it here or start it in Plugins.",
            &[&unavailable.join(", ")],
        )
    }

    pub fn list_request(&mut self, refresh: bool) -> Request {
        self.loading = true;
        Request::StoreList { refresh }
    }

    pub fn apply_list(&mut self, resp: Response) {
        self.loading = false;
        match resp {
            Response::Store { items } => {
                self.items = items
                    .into_iter()
                    .filter_map(|v| serde_json::from_value(v).ok())
                    .collect();
                if !self.group.is_empty() && !self.groups().iter().any(|(g, _)| *g == self.group) {
                    self.group.clear();
                }
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|slug| !self.items.iter().any(|item| &item.slug == slug))
                {
                    self.selected = None;
                }
                self.loaded = true;
                self.error.clear();
            }
            Response::Error { message } => self.error = message,
            other => self.error = format!("unexpected reply: {other:?}"),
        }
    }

    /// in the chosen view; a replaced plugin shows only where it is installed or
    /// searched for
    fn in_view(&self, item: &Item) -> bool {
        match self.view {
            1 => item.installed.is_some(),
            2 => item.update,
            _ => {
                item.status != "deprecated"
                    || item.installed.is_some()
                    || !self.query.trim().is_empty()
            }
        }
    }

    pub fn visible(&self) -> Vec<&Item> {
        self.items
            .iter()
            .filter(|i| self.in_view(i))
            .filter(|i| self.group.is_empty() || group(i) == self.group)
            .filter(|i| matches(i, &self.query))
            .collect()
    }

    /// what is shown, group by group
    pub fn sections(&self) -> Vec<(&'static str, Vec<&Item>)> {
        groups::split(self.visible(), |i| group(i))
    }

    /// the groups of the chosen view and how much is in each, for the filter chips
    pub fn groups(&self) -> Vec<(&'static str, usize)> {
        let shown = self.items.iter().filter(|i| self.in_view(i)).collect();
        groups::split(shown, |i: &&Item| group(i))
            .into_iter()
            .map(|(g, items)| (g, items.len()))
            .collect()
    }

    pub fn set_view(&mut self, view: i32) {
        self.view = view;
        self.group.clear();
    }

    /// installed, and with an update
    pub fn counts(&self) -> (usize, usize) {
        let n = |f: fn(&&Item) -> bool| self.items.iter().filter(f).count();
        (n(|i| i.installed.is_some()), n(|i| i.update))
    }

    /// how many of the base plugins are in the store and not installed
    pub fn missing_base(&self) -> usize {
        let base = |i: &&Item| ipc_local::BASE_PLUGINS.contains(&i.slug.as_str());
        let missing = |i: &&Item| i.installed.is_none();
        self.items.iter().filter(base).filter(missing).count()
    }

    /// the button of `slug` was pressed: an install starts at once, a removal
    /// asks first. `None` while another operation runs
    pub fn press(&mut self, slug: &str) -> Option<Request> {
        if self.busy.is_some() {
            return None;
        }
        let item = self.items.iter().find(|i| i.slug == slug)?;
        match action(item) {
            Action::Remove => {
                self.confirm_remove = Some(slug.to_string());
                None
            }
            Action::Install | Action::Update => Some(self.start_install(slug, Vec::new())),
        }
    }

    fn start_install(&mut self, slug: &str, accept: Vec<String>) -> Request {
        self.busy = Some(slug.to_string());
        self.error.clear();
        self.notice.clear();
        Request::StoreInstall {
            slug: slug.to_string(),
            accept,
        }
    }

    /// update everything that has a newer version
    pub fn update_all(&mut self) -> Option<Request> {
        if self.busy.is_some() || self.batch.is_some() {
            return None;
        }
        let waiting = self.items.iter().filter(|i| i.update);
        self.batch = Some(Batch {
            waiting: waiting.map(|i| i.slug.clone()).collect(),
            ..Batch::default()
        });
        self.next_update()
    }

    /// the next plugin of «Update all»; after the last one, how it went
    pub fn next_update(&mut self) -> Option<Request> {
        if self.busy.is_some() || self.consent.is_some() {
            return None;
        }
        if let Some(slug) = self.batch.as_mut()?.waiting.pop_front() {
            let set = self.batch.as_ref().is_some_and(|b| !b.set.is_empty());
            // the set's dialog showed exactly these; more than that asks again
            let accepted = match self.items.iter().find(|i| i.slug == slug) {
                Some(item) if set => item.permissions.clone(),
                _ => Vec::new(),
            };
            return Some(self.start_install(&slug, accepted));
        }
        let done = self.batch.take()?;
        self.error = done.failed.join("\n");
        self.notice = if done.updated == 0 {
            String::new()
        } else if !done.set.is_empty() {
            crate::i18n::trf("Plugins installed: {}", &[&done.updated])
        } else {
            crate::i18n::trf("Plugins updated: {}", &[&done.updated])
        };
        None
    }

    /// the set's own plugins that this store has
    pub fn set_items(&self, set: &sets::Set) -> Vec<&Item> {
        set.plugins
            .iter()
            .filter_map(|slug| self.items.iter().find(|i| i.slug == *slug))
            .filter(|i| i.status != "deprecated")
            .collect()
    }

    /// what installing the set adds, the foundations first
    fn set_missing(&self, set: &sets::Set) -> Vec<&Item> {
        set.needs
            .iter()
            .filter_map(|slug| self.items.iter().find(|i| i.slug == *slug))
            .chain(self.set_items(set))
            .filter(|i| i.installed.is_none())
            .collect()
    }

    /// the sets worth offering: a set of one is just a plugin
    pub fn sets(&self) -> impl Iterator<Item = &'static sets::Set> + '_ {
        sets::ALL.iter().filter(|set| self.set_items(set).len() > 1)
    }

    /// «Install» on a set: one dialog with every permission its plugins ask for
    pub fn press_set(&mut self, id: &str) {
        if self.busy.is_some() || self.batch.is_some() {
            return;
        }
        let Some(set) = sets::find(id) else { return };
        let missing = self.set_missing(set);
        if missing.is_empty() {
            return;
        }
        let mut permissions: Vec<String> = Vec::new();
        for p in missing.iter().flat_map(|i| &i.permissions) {
            if !permissions.contains(p) {
                permissions.push(p.clone());
            }
        }
        self.asked_set = Some(set.id);
        self.consent = Some((set.id.to_string(), permissions));
    }

    pub fn accept_consent(&mut self) -> Option<Request> {
        if let Some(set) = self.asked_set.take().and_then(sets::find) {
            self.consent = None;
            let missing = self.set_missing(set);
            self.batch = Some(Batch {
                set: set.id,
                waiting: missing.iter().map(|i| i.slug.clone()).collect(),
                ..Batch::default()
            });
            return self.next_update();
        }
        let (slug, permissions) = self.consent.take()?;
        Some(self.start_install(&slug, permissions))
    }

    pub fn confirm_removal(&mut self) -> Option<Request> {
        let slug = self.confirm_remove.take()?;
        if self.busy.is_some() {
            return None;
        }
        self.busy = Some(slug.clone());
        self.error.clear();
        self.notice.clear();
        Some(Request::StoreRemove { slug })
    }

    pub fn install_base(&mut self) -> Option<Request> {
        if self.busy.is_some() {
            return None;
        }
        self.busy = Some(String::new());
        self.error.clear();
        self.notice.clear();
        Some(Request::StoreBase)
    }

    pub fn cancel_dialog(&mut self) {
        self.consent = None;
        self.asked_set = None;
        self.confirm_remove = None;
    }

    /// the reply to an install, removal or base install; `true` = read the
    /// catalog again (what is installed changed)
    pub fn apply_op(&mut self, resp: Response) -> bool {
        let slug = self.busy.take().unwrap_or_default();
        let name = self.name_of(&slug);
        if let Some(b) = &mut self.batch {
            match &resp {
                Response::Ok { .. } => b.updated += 1,
                Response::Consent { .. } => {}
                Response::Error { message } => {
                    b.failed.push(format!("{name}: {}", sentence(message)))
                }
                other => b
                    .failed
                    .push(format!("{name}: unexpected reply: {other:?}")),
            }
        }
        match resp {
            Response::Consent { slug, permissions } => {
                self.consent = Some((slug, permissions));
                false
            }
            Response::Ok { message } => {
                // app-core says "restart" only when the kernel cannot pick the
                // change up by itself
                self.restart_needed |= message.contains("restart");
                self.notice = sentence(&message);
                true
            }
            Response::Error { message } => {
                self.error = sentence(&message);
                // a base install can fail half way
                true
            }
            other => {
                self.error = format!("unexpected reply: {other:?}");
                false
            }
        }
    }

    pub fn name_of(&self, slug: &str) -> String {
        self.items
            .iter()
            .find(|i| i.slug == slug)
            .map_or_else(|| slug.to_string(), |i| i.name.clone())
    }
}

/// app-core answers in lower-case fragments; the screen shows sentences
fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => {
            let mut out: String = f.to_uppercase().collect();
            out.push_str(c.as_str());
            if !out.ends_with('.') {
                out.push('.');
            }
            out
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn listed() -> StoreModel {
        let mut m = StoreModel::default();
        let req = m.list_request(false);
        assert_eq!(req, Request::StoreList { refresh: false });
        assert!(m.loading);
        m.apply_list(Response::Store {
            items: vec![
                json!({"slug":"notes","name":"Notes","description":"Note CRUD","category":"productivity",
                       "tags":["memo"],"status":"stable","version":"0.1.0","installed":null,"update":false}),
                json!({"slug":"agent","name":"Agent","description":"Goal loop","category":"ai",
                       "tags":[],"status":"stable","version":"0.1.8","installed":"0.1.3","update":true}),
                json!({"slug":"ai","name":"AI","description":"LLM","category":"ai",
                       "tags":[],"status":"beta","version":"0.1.3","installed":"0.1.3","update":false}),
                json!({"slug":"mine","name":"Mine","category":"","version":"1.0.0","installed":""}),
            ],
        });
        m
    }

    #[test]
    fn a_set_asks_once_and_installs_what_is_missing() {
        let item = |slug: &str, installed: bool, permissions: &[&str]| Item {
            installed: installed.then(|| "0.1.0".to_string()),
            ..serde_json::from_value(json!({"slug": slug, "name": slug, "version": "0.1.0",
                "permissions": permissions}))
            .unwrap()
        };
        let mut m = StoreModel {
            items: vec![
                item("tasks", false, &["STORAGE", "NOTIFY"]),
                item("notes", true, &["STORAGE"]),
                item("contacts", false, &["STORAGE"]),
                item("database", false, &["STORAGE"]),
                item("github", false, &["NETWORK"]),
            ],
            ..StoreModel::default()
        };
        // a set with a single plugin in this store is not offered
        assert_eq!(m.sets().map(|s| s.id).collect::<Vec<_>>(), ["organizer"]);

        m.press_set("organizer");
        let (name, permissions) = m.consent.clone().unwrap();
        assert_eq!(name, "organizer");
        assert_eq!(permissions, ["STORAGE", "NOTIFY"]);
        m.cancel_dialog();
        assert!(m.next_update().is_none() && m.accept_consent().is_none());

        m.press_set("organizer");
        let mut request = m.accept_consent();
        let mut seen = Vec::new();
        while let Some(Request::StoreInstall { slug, accept }) = request {
            assert!(m.next_update().is_none(), "one at a time");
            seen.push((slug, accept.len()));
            m.apply_op(Response::Ok {
                message: "installed".into(),
            });
            request = m.next_update();
        }
        let want = [("database", 1), ("tasks", 2), ("contacts", 1)];
        assert_eq!(seen, want.map(|(s, n)| (s.to_string(), n)));
        assert!(m.batch.is_none());
        assert_eq!(m.notice, "Plugins installed: 3");
    }

    #[test]
    fn list_filters_by_words_and_category() {
        let mut m = listed();
        assert!(!m.loading && m.loaded);
        assert_eq!(
            m.groups(),
            [("everyday", 1), ("assistant", 2), ("other", 1)]
        );
        m.query = "MEMO".into();
        assert_eq!(m.visible().len(), 1);
        m.query.clear();
        m.group = "assistant".into();
        let v: Vec<&str> = m.visible().iter().map(|i| i.slug.as_str()).collect();
        assert_eq!(v, ["agent", "ai"]);
    }

    #[test]
    fn search_matches_the_localized_catalog_copy_and_original_metadata() {
        crate::i18n::set(crate::i18n::Lang::Ru);
        let mut m = listed();
        let notes = &m.items[0];
        assert_eq!(catalog_copy(notes).0, "Заметки");
        for query in ["заметки поиском", "Note CRUD", "memo"] {
            m.query = query.into();
            let slugs: Vec<_> = m.visible().iter().map(|item| item.slug.as_str()).collect();
            assert_eq!(slugs, ["notes"]);
        }
        assert_eq!(catalog_copy(&m.items[3]), ("Mine".into(), String::new()));
    }

    #[test]
    fn views_show_what_is_installed_and_what_has_an_update() {
        let mut m = listed();
        assert_eq!(m.counts(), (3, 1));
        assert_eq!(m.missing_base(), 0);
        m.items[0].status = "deprecated".into();
        let slugs = |m: &StoreModel| -> Vec<String> {
            m.visible().iter().map(|i| i.slug.clone()).collect()
        };
        assert_eq!(slugs(&m), ["agent", "ai", "mine"]);
        m.query = "note".into();
        assert_eq!(slugs(&m), ["notes"], "a replaced plugin is still found");
        m.query.clear();
        m.group = "assistant".into();
        m.set_view(2);
        assert_eq!(slugs(&m), ["agent"]);
        assert!(m.group.is_empty());
        m.set_view(1);
        assert_eq!(m.sections().len(), 2);
        m.items[2].installed = None;
        assert_eq!(m.missing_base(), 1);
    }

    #[test]
    fn refreshed_catalog_clears_removed_detail_and_category() {
        let mut m = listed();
        m.group = "everyday".into();
        m.selected = Some("notes".into());
        let agent = json!({"slug":"agent","name":"Agent","category":"ai","version":"0.1.8"});
        m.apply_list(Response::Store {
            items: vec![agent.clone()],
        });
        assert!(m.group.is_empty());
        assert!(m.selected.is_none());
        assert_eq!(m.visible()[0].slug, "agent");

        m.selected = Some("agent".into());
        m.group = "assistant".into();
        m.apply_list(Response::Store { items: vec![agent] });
        assert_eq!(m.group, "assistant");
        assert_eq!(m.selected.as_deref(), Some("agent"));
    }

    #[test]
    fn button_and_state_follow_what_is_installed() {
        let m = listed();
        let by = |s: &str| m.items.iter().find(|i| i.slug == s).unwrap().clone();
        assert_eq!(action(&by("notes")), Action::Install);
        assert_eq!(action(&by("agent")), Action::Update);
        assert_eq!(state_text(&by("agent")), "Installed 0.1.3, 0.1.8 available");
        assert_eq!(action(&by("ai")), Action::Remove);
        assert_eq!(state_text(&by("mine")), "Installed (not from the store)");
    }

    #[test]
    fn install_asks_for_permissions_then_needs_restart() {
        let mut m = listed();
        let req = m.press("notes").unwrap();
        assert_eq!(
            req,
            Request::StoreInstall {
                slug: "notes".into(),
                accept: vec![]
            }
        );
        assert!(m.press("agent").is_none(), "one operation at a time");
        let reload = m.apply_op(Response::Consent {
            slug: "notes".into(),
            permissions: vec!["PERMISSION_STORAGE".into()],
        });
        assert!(!reload && m.busy.is_none());
        let req = m.accept_consent().unwrap();
        assert_eq!(
            req,
            Request::StoreInstall {
                slug: "notes".into(),
                accept: vec!["PERMISSION_STORAGE".into()]
            }
        );
        assert!(m.consent.is_none());
        assert!(m.apply_op(Response::Ok {
            message: "installed notes 0.1.0, starting it".into()
        }));
        assert!(!m.restart_needed, "the kernel starts it live");
        assert_eq!(m.notice, "Installed notes 0.1.0, starting it.");
        // no config file to reload from: the restart banner shows
        m.apply_op(Response::Ok {
            message: "installed notes 0.1.0; restart Vynkor to run it".into(),
        });
        assert!(m.restart_needed);
    }

    #[test]
    fn update_all_goes_through_every_plugin() {
        let mut m = listed();
        for i in &mut m.items {
            i.update = i.slug != "mine";
        }
        let slug = |r: Option<Request>| match r {
            Some(Request::StoreInstall { slug, accept }) => (slug, accept.len()),
            other => panic!("{other:?}"),
        };
        assert_eq!(slug(m.update_all()).0, "notes");
        assert!(m.update_all().is_none() && m.press("ai").is_none());
        assert_eq!(m.batch.as_ref().unwrap().left(), 3);
        // one fails: the others still get theirs
        m.apply_op(Response::Error {
            message: "no network".into(),
        });
        assert_eq!(slug(m.next_update()).0, "agent");
        // one asks for more permissions: the rest wait for the answer
        m.apply_op(Response::Consent {
            slug: "agent".into(),
            permissions: vec!["PERMISSION_STORAGE".into()],
        });
        assert!(m.next_update().is_none() && m.batch.is_some());
        assert_eq!(slug(m.accept_consent()), ("agent".into(), 1));
        m.apply_op(Response::Ok {
            message: "updated".into(),
        });
        assert_eq!(slug(m.next_update()).0, "ai");
        // refused: that one stays as it is
        m.apply_op(Response::Consent {
            slug: "ai".into(),
            permissions: vec![],
        });
        m.cancel_dialog();
        assert!(m.next_update().is_none() && m.batch.is_none());
        assert_eq!(m.notice, "Plugins updated: 1");
        assert!(m.error.ends_with(": No network."), "{}", m.error);
    }

    #[test]
    fn removal_asks_first_and_cancel_does_nothing() {
        let mut m = listed();
        assert!(m.press("ai").is_none());
        assert_eq!(m.confirm_remove.as_deref(), Some("ai"));
        m.cancel_dialog();
        assert!(m.confirm_removal().is_none());
        m.press("ai");
        assert_eq!(
            m.confirm_removal(),
            Some(Request::StoreRemove { slug: "ai".into() })
        );
        assert_eq!(m.busy.as_deref(), Some("ai"));
        m.apply_op(Response::Error {
            message: "permission denied".into(),
        });
        assert_eq!(m.error, "Permission denied.");
        assert!(!m.restart_needed);
    }

    #[test]
    fn unreachable_store_is_shown_and_nothing_to_install_needs_no_restart() {
        let mut m = StoreModel::default();
        m.list_request(true);
        m.apply_list(Response::Error {
            message: "the plugin store is unreachable: network error".into(),
        });
        assert!(!m.loaded && m.error.contains("unreachable"));
        m.install_base().unwrap();
        m.apply_op(Response::Ok {
            message: "nothing to install".into(),
        });
        assert!(!m.restart_needed);
    }

    #[test]
    fn permissions_read_as_words() {
        assert_eq!(permission_label("PERMISSION_NETWORK"), "Reach the internet");
        assert_eq!(permission_label("files_write"), "Change your files");
        assert_eq!(
            permission_label("PERMISSION_NEW_THING"),
            "PERMISSION_NEW_THING"
        );
    }
}

#[test]
fn store_uses_local_runtime_status_for_scenarios() {
    let item: Item = serde_json::from_value(serde_json::json!({
        "slug":"tasks","name":"Tasks","version":"0.1.1","installed":"0.1.1"
    }))
    .unwrap();
    let row = |id: &str, state: &str, device: &str| crate::plugins::Row {
        id: id.into(),
        state: state.into(),
        device: device.into(),
        ..Default::default()
    };
    let mut model = StoreModel {
        runtime: Some(Ok(vec![
            row("tasks", "stopped", "local"),
            row("database", "running", "local"),
            row("notify", "running", "phone"),
        ])),
        ..Default::default()
    };
    assert_eq!(model.runtime_text(&item), "Stopped");
    assert!(model.scenario_text(&item).contains("notify"));
    let Some(Ok(rows)) = &mut model.runtime else {
        panic!("expected runtime rows")
    };
    rows.push(row("notify", "lazy", "local"));
    assert!(model.scenario_text(&item).is_empty());
}
