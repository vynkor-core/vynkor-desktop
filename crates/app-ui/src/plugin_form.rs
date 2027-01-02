//! the settings of the open plugin: what the app sent, what the person changed and
//! how each setting is called.

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};

use crate::i18n::{current, tr, trf, Lang};
use crate::ui::PluginFieldData;

pub const TEXT: i32 = 0;
pub const NUMBER: i32 = 1;
pub const SWITCH: i32 = 2;
pub const CHOICE: i32 = 3;
pub const SECRET: i32 = 4;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub hint: String,
    pub kind: i32,
    /// as saved; a secret has none
    pub value: String,
    pub default: String,
    pub options: Vec<String>,
    pub required: bool,
    /// a secret is there
    pub set: bool,
    /// for people who know what it is: shown under «More settings»
    pub more: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Form {
    pub fields: Vec<Field>,
    /// settings that something else on the page takes care of
    pub hidden: Vec<String>,
    draft: BTreeMap<String, String>,
}

impl Form {
    pub fn parse(id: &str, data: &Value) -> Form {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let fields: Vec<Field> = data["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                let key = text(&f["key"]);
                let kind = match f["kind"].as_str() {
                    Some("integer" | "number") => NUMBER,
                    Some("bool") => SWITCH,
                    Some("choice") => CHOICE,
                    Some("secret") => SECRET,
                    _ => TEXT,
                };
                let known = own_words(&f["words"]).or_else(|| copy(id, &key, kind));
                let required = f["required"] == true;
                let more = known.is_none() && !required && kind != SECRET;
                let (label, hint) = known.unwrap_or_else(|| {
                    let title = text(&f["title"]);
                    let title = if title.is_empty() {
                        plain(id, &key)
                    } else {
                        title
                    };
                    (title, text(&f["description"]))
                });
                Field {
                    key,
                    label,
                    hint,
                    kind,
                    value: text(&f["value"]),
                    default: text(&f["default"]),
                    options: f["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(text)
                        .collect(),
                    required,
                    set: f["set"] == true,
                    more,
                }
            })
            .collect();
        Form {
            fields,
            hidden: Vec::new(),
            draft: BTreeMap::new(),
        }
    }

    fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.key == key)
    }

    /// what the control shows now
    pub fn value(&self, f: &Field) -> String {
        self.draft.get(&f.key).unwrap_or(&f.value).clone()
    }

    pub fn edit(&mut self, key: &str, text: &str) {
        let Some(f) = self.field(key) else { return };
        // «0,5» is how people here write it
        let text = if f.kind == NUMBER {
            text.trim().replace(',', ".")
        } else {
            text.to_string()
        };
        // an empty secret field means «as it was»: removing one is a button
        let same = if f.kind == SECRET {
            text.is_empty()
        } else {
            text == f.value
        };
        if same {
            self.draft.remove(key);
        } else {
            self.draft.insert(key.to_string(), text);
        }
    }

    pub fn switch_on(&self, f: &Field) -> bool {
        let v = self.value(f);
        (if v.is_empty() { &f.default } else { &v }) == "true"
    }

    pub fn toggle(&mut self, key: &str) {
        if let Some(f) = self.field(key) {
            let next = (!self.switch_on(f)).to_string();
            self.edit(key, &next);
        }
    }

    /// the texts of a choice and the one in use; without a default «Not set» comes first
    pub fn choices(&self, f: &Field) -> (Vec<String>, i32) {
        let v = self.value(f);
        let v = if v.is_empty() { &f.default } else { &v };
        let at = f.options.iter().position(|o| o == v);
        if f.default.is_empty() {
            let mut all = vec![tr("Not set")];
            all.extend(f.options.iter().cloned());
            (all, at.map_or(0, |i| i as i32 + 1))
        } else {
            (f.options.clone(), at.map_or(-1, |i| i as i32))
        }
    }

    pub fn choose(&mut self, key: &str, at: i32) {
        let Some(f) = self.field(key) else { return };
        let at = at - i32::from(f.default.is_empty());
        let next = usize::try_from(at)
            .ok()
            .and_then(|i| f.options.get(i))
            .cloned()
            .unwrap_or_default();
        self.edit(key, &next);
    }

    /// removes a saved secret, or takes that back
    pub fn forget(&mut self, key: &str) {
        if self.draft.get(key).is_some_and(String::is_empty) {
            self.draft.remove(key);
        } else if self.field(key).is_some_and(|f| f.kind == SECRET && f.set) {
            self.draft.insert(key.to_string(), String::new());
        }
    }

    pub fn placeholder(&self, f: &Field) -> String {
        match f.kind {
            SECRET if self.draft.get(&f.key).is_some_and(String::is_empty) => {
                tr("Will be removed when you save")
            }
            SECRET if f.set => tr("Saved. Type to replace it"),
            _ => f.default.clone(),
        }
    }

    pub fn changed(&self) -> bool {
        !self.draft.is_empty()
    }

    pub fn changes(&self) -> Value {
        serde_json::json!(self.draft)
    }

    /// something it can't work without is still empty
    pub fn incomplete(&self) -> bool {
        self.fields
            .iter()
            .any(|f| f.required && !f.set && f.default.is_empty() && !self.hidden.contains(&f.key))
    }

    /// «EMAIL_PLUGIN_DEFAULT_IMAP_PORT: must be a whole number» for a person
    pub fn explain(&self, raw: &str) -> String {
        let Some((f, why)) = raw
            .split_once(": ")
            .and_then(|(key, why)| Some((self.field(key)?, why)))
        else {
            return raw.to_string();
        };
        let why = if let Some(n) = why.strip_prefix("at least ") {
            trf("at least {}", &[&n])
        } else if let Some(n) = why.strip_prefix("at most ") {
            trf("at most {}", &[&n])
        } else {
            match why {
                "must be a whole number" => tr("must be a whole number"),
                "must be a number" => tr("must be a number"),
                "must start with https://" => tr("must start with https://"),
                "must be one line" => tr("must be one line"),
                other => other.to_string(),
            }
        };
        format!("{}: {why}", f.label)
    }
}

/// a field as the window draws it
pub fn row(form: &Form, f: &Field) -> PluginFieldData {
    let (options, current) = if f.kind == CHOICE {
        form.choices(f)
    } else {
        Default::default()
    };
    let options: Vec<SharedString> = options.iter().map(Into::into).collect();
    PluginFieldData {
        key: f.key.as_str().into(),
        label: f.label.as_str().into(),
        hint: f.hint.as_str().into(),
        kind: f.kind,
        value: form.value(f).into(),
        placeholder: form.placeholder(f).into(),
        on: form.switch_on(f),
        options: ModelRc::new(VecModel::from(options)),
        current,
        missing: f.required && !f.set && f.default.is_empty(),
        set: f.set && f.kind == SECRET,
    }
}

pub type Rows = Rc<VecModel<PluginFieldData>>;

/// the rows of the form and the ones under «More settings»
pub fn rows(form: &Form) -> (Rows, Rows) {
    let pick = |more: bool| {
        let rows: Vec<_> = form
            .fields
            .iter()
            .filter(|f| f.more == more && !form.hidden.contains(&f.key))
            .map(|f| row(form, f))
            .collect();
        Rc::new(VecModel::from(rows))
    };
    (pick(false), pick(true))
}

/// What the assistant changes in `{plugin, changes: [{key, from, to}]}`: «Weather» and a
/// line «Cache secs: 30 → 120» for each. None when it is not that
pub fn changes_text(params: &Value, between: &str) -> Option<String> {
    let id = params["plugin"].as_str()?;
    // models write 30 and true without quotes
    let shown = |v: &Value| match v {
        Value::String(s) if s.trim().is_empty() => tr("not set"),
        Value::String(s) => s.trim().to_string(),
        other => other.to_string(),
    };
    let lines: Vec<String> = params["changes"]
        .as_array()?
        .iter()
        .map(|c| {
            let key = c["key"].as_str().unwrap_or_default();
            let label = copy(id, key, TEXT).map_or_else(|| plain(id, key), |(l, _)| l);
            let line = format!("{label}: {} → {}", shown(&c["from"]), shown(&c["to"]));
            line.chars().filter(|c| !c.is_control()).collect()
        })
        .collect();
    let name = crate::store::plugin_copy(id, id, "").0;
    Some(format!("{name}{between}{}", lines.join(between)))
}

/// `CALENDAR_PLUGIN_SCAN_SECS` -> `Scan secs`: better than nothing
fn plain(id: &str, key: &str) -> String {
    let own = id.to_uppercase().replace(['-', '.'], "_");
    let rest = key
        .split_once("_PLUGIN_")
        .map(|(_, rest)| rest)
        .or_else(|| key.strip_prefix(&format!("{own}_")))
        .unwrap_or(key);
    let words = rest.to_lowercase().replace('_', " ");
    let mut chars = words.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// the same from the plugin itself
fn own_words(words: &Value) -> Option<(String, String)> {
    let own = &words[match current() {
        Lang::Ru => "ru",
        Lang::En => "en",
    }];
    let w = if own.is_object() { own } else { &words["en"] };
    let text = |k: &str| w[k].as_str().unwrap_or_default().to_string();
    Some((text("title"), text("hint"))).filter(|(t, _)| !t.is_empty())
}

/// the settings most people touch, in plain words: a name and a line about it
fn copy(id: &str, key: &str, kind: i32) -> Option<(String, String)> {
    let one = |label: String| Some((label, String::new()));
    let two = |label: String, hint: String| Some((label, hint));
    match key {
        "EMAIL_PLUGIN_DEFAULT_ACCOUNT" => one(tr("Your address")),
        "EMAIL_PLUGIN_DEFAULT_IMAP_HOST" => two(
            tr("Incoming mail server (IMAP)"),
            tr("For example imap.gmail.com"),
        ),
        "EMAIL_PLUGIN_DEFAULT_IMAP_PORT" => two(tr("Incoming port"), tr("Usually 993")),
        "EMAIL_PLUGIN_DEFAULT_SMTP_HOST" => two(
            tr("Outgoing mail server (SMTP)"),
            tr("For example smtp.gmail.com"),
        ),
        "EMAIL_PLUGIN_DEFAULT_SMTP_PORT" => two(tr("Outgoing port"), tr("Usually 465 or 587")),
        "WEATHER_PLUGIN_DEFAULT_LAT" | "MAPS_PLUGIN_HOME_LAT" => two(
            tr("Home latitude"),
            tr("For example 41.31. Used when you name no place"),
        ),
        "WEATHER_PLUGIN_DEFAULT_LON" | "MAPS_PLUGIN_HOME_LON" => {
            two(tr("Home longitude"), tr("For example 69.28"))
        }
        "TIMERS_PLUGIN_TIMEZONE" | "TASKS_PLUGIN_TIMEZONE" => two(
            tr("Time zone"),
            tr("For example Asia/Tashkent. Empty: the computer's own"),
        ),
        "TIMERS_PLUGIN_RING_SECS" => one(tr("How long to ring, seconds")),
        "CALENDAR_PLUGIN_NOTIFY" => one(tr("Remind about events")),
        "CALENDAR_PLUGIN_GOOGLE_ENABLED" => one(tr("Google Calendar")),
        "CALENDAR_PLUGIN_GOOGLE_WRITE" => one(tr("May change Google Calendar")),
        "TELEGRAM_BOT_PLUGIN_TOKEN" => two(tr("Bot token"), tr("@BotFather in Telegram gives one")),
        "TELEGRAM_BOT_PLUGIN_ALLOWED_CHATS" => two(
            tr("Who may write to the bot"),
            tr("Chat numbers separated by commas"),
        ),
        "TELEGRAM_BOT_PLUGIN_VOICE_REPLY" => one(tr("Answer with voice")),
        "TG_API_ID" => two(tr("API ID"), tr("From my.telegram.org")),
        "TG_API_HASH" => two(tr("API hash"), tr("From my.telegram.org")),
        "MQTT_PLUGIN_BROKER_HOST" => one(tr("Broker address")),
        "MQTT_PLUGIN_BROKER_PORT" => two(tr("Broker port"), tr("Usually 1883, with TLS 8883")),
        "MQTT_PLUGIN_TLS" => one(tr("Encrypted connection (TLS)")),
        "MQTT_PLUGIN_USERNAME" | "CLOUD_SYNC_PLUGIN_USERNAME" => one(tr("User name")),
        "MQTT_PLUGIN_PASSWORD" | "CLOUD_SYNC_PLUGIN_PASSWORD" => one(tr("Password")),
        "NOTIFY_PLUGIN_NTFY_TOKEN" => one(tr("ntfy token")),
        "NOTIFY_PLUGIN_GOTIFY_TOKEN" => one(tr("Gotify token")),
        "CLOUD_SYNC_PLUGIN_BACKEND" => one(tr("Where to keep the copy")),
        "CLOUD_SYNC_PLUGIN_URL" => one(tr("Address")),
        "CLOUD_SYNC_PLUGIN_S3_BUCKET" => one(tr("S3 bucket")),
        "CLOUD_SYNC_PLUGIN_S3_ACCESS_KEY_ID" => one(tr("S3 key ID")),
        "CLOUD_SYNC_PLUGIN_S3_SECRET_ACCESS_KEY" => one(tr("S3 secret key")),
        "CLOUD_SYNC_PLUGIN_ENCRYPTION_KEY" => two(
            tr("Encryption key"),
            tr("Keep a copy: without it the cloud copy can't be opened"),
        ),
        "FILES_PLUGIN_ALLOWED_ROOTS" => two(
            tr("Folders it may open"),
            tr("Full paths separated by commas. Empty: none"),
        ),
        "LIBRARY_PLUGIN_ALLOWED_ROOTS" | "INDEXER_PLUGIN_ROOTS" => two(
            tr("Folders to look through"),
            tr("Full paths separated by commas"),
        ),
        "BACKUP_PLUGIN_SOURCES" => two(tr("What to copy"), tr("Full paths separated by commas")),
        "BACKUP_PLUGIN_DIR" => one(tr("Where to put the copies")),
        "BACKUP_PLUGIN_KEEP" => one(tr("How many copies to keep")),
        "BACKUP_PLUGIN_EVERY_HOURS" => one(tr("Copy every, hours")),
        "CAPTURE_PLUGIN_DIR" => one(tr("Folder for screenshots")),
        "NETWORK_PLUGIN_ALLOWED_HOSTS" => two(
            tr("Sites plugins may reach"),
            tr("Addresses separated by commas. Others are blocked"),
        ),
        // a name the app or the person made up, not a setting of the plugin
        _ if kind == SECRET && !key.contains("_PLUGIN_") => match id {
            "email" => two(
                tr("Mailbox password"),
                tr("Gmail, Yandex and Mail.ru want an app password, not the usual one"),
            ),
            "github" => two(
                tr("GitHub token"),
                tr("Create one on GitHub: Settings, Developer settings"),
            ),
            "search" => one(tr("Service key")),
            _ => None,
        }
        // two passwords with one name could not be told apart
        .map(|(label, hint)| {
            let usual = ["_SECRET", "_TOKEN"]
                .iter()
                .any(|end| key == format!("{}{end}", id.to_uppercase()));
            (
                if usual {
                    label
                } else {
                    format!("{label} ({key})")
                },
                hint,
            )
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn form() -> Form {
        Form::parse(
            "email",
            &json!({"fields": [
                {"key": "EMAIL_SECRET", "kind": "secret", "required": true, "set": false},
                {"key": "WORK_PASS", "kind": "secret", "set": true},
                {"key": "EMAIL_PLUGIN_DEFAULT_IMAP_PORT", "kind": "integer", "value": "993"},
                {"key": "EMAIL_PLUGIN_TLS_MODE", "kind": "choice", "options": ["tls", "none"], "default": "tls"},
                {"key": "EMAIL_PLUGIN_COLOR", "kind": "choice", "options": ["red"]},
                {"key": "EMAIL_PLUGIN_FAST", "kind": "bool", "default": "true"},
                {"key": "EMAIL_PLUGIN_MAX_READ_BYTES", "kind": "integer", "description": "Cap"},
            ]}),
        )
    }

    #[test]
    fn a_plugin_names_its_settings_and_a_card_takes_their_place() {
        let data = json!({"fields": [
            {"key": "FIND_PROVIDER", "kind": "choice", "required": true,
             "words": {"en": {"title": "Service", "hint": "which one"}}},
            {"key": "FIND_LIMIT", "kind": "integer"}
        ]});
        let mut f = Form::parse("find", &data);
        assert_eq!(
            (f.fields[0].label.as_str(), f.fields[0].more),
            ("Service", false)
        );
        assert!(f.fields[1].more && f.incomplete());
        f.hidden = vec!["FIND_PROVIDER".into()];
        let (main, more) = rows(&f);
        use slint::Model;
        assert_eq!((main.row_count(), more.row_count()), (0, 1));
        assert!(!f.incomplete());
    }

    #[test]
    fn known_settings_have_plain_names_and_the_rest_wait_below() {
        let f = form();
        let seen: Vec<_> = f
            .fields
            .iter()
            .map(|f| (f.label.as_str(), f.more))
            .collect();
        assert_eq!(
            seen,
            [
                ("Mailbox password", false),
                ("Mailbox password (WORK_PASS)", false),
                ("Incoming port", false),
                ("Tls mode", true),
                ("Color", true),
                ("Fast", true),
                ("Max read bytes", true),
            ]
        );
        assert_eq!(f.fields[6].hint, "Cap");
        assert!(f.incomplete());
        assert_eq!(plain("cloud-sync", "CLOUD_SYNC_LIMIT"), "Limit");
    }

    #[test]
    fn only_what_changed_is_sent() {
        let mut f = form();
        assert!(!f.changed());
        f.edit("EMAIL_PLUGIN_DEFAULT_IMAP_PORT", "143");
        f.edit("EMAIL_PLUGIN_DEFAULT_IMAP_PORT", "993");
        assert!(!f.changed(), "typed back");
        f.edit("EMAIL_SECRET", "x");
        f.edit("EMAIL_SECRET", "");
        assert!(!f.changed(), "an emptied secret is as it was");
        f.edit("EMAIL_SECRET", "pass");
        f.toggle("EMAIL_PLUGIN_FAST");
        f.choose("EMAIL_PLUGIN_TLS_MODE", 1);
        f.choose("EMAIL_PLUGIN_COLOR", 1);
        f.edit("NOT_A_FIELD", "x");
        assert_eq!(
            f.changes(),
            json!({
                "EMAIL_SECRET": "pass",
                "EMAIL_PLUGIN_FAST": "false",
                "EMAIL_PLUGIN_TLS_MODE": "none",
                "EMAIL_PLUGIN_COLOR": "red",
            })
        );
        f.choose("EMAIL_PLUGIN_COLOR", 0);
        assert!(f.changes().get("EMAIL_PLUGIN_COLOR").is_none());
    }

    #[test]
    fn a_saved_secret_is_removed_by_its_button_only() {
        let mut f = form();
        f.forget("EMAIL_SECRET");
        assert!(!f.changed(), "nothing to remove");
        f.forget("WORK_PASS");
        assert_eq!(f.changes(), json!({"WORK_PASS": ""}));
        f.forget("WORK_PASS");
        assert!(!f.changed(), "taken back");
    }

    #[test]
    fn choices_and_errors_speak_plainly() {
        let f = form();
        assert_eq!(
            f.choices(&f.fields[3]),
            (vec!["tls".into(), "none".into()], 0)
        );
        assert_eq!(
            f.choices(&f.fields[4]),
            (vec!["Not set".into(), "red".into()], 0)
        );
        assert_eq!(
            f.explain("EMAIL_PLUGIN_DEFAULT_IMAP_PORT: at most 65535"),
            "Incoming port: at most 65535"
        );
        assert_eq!(
            f.explain("cannot write x: denied"),
            "cannot write x: denied"
        );
    }
}
