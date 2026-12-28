//! The services the open plugin can work with: the app's answer (`Response::Choices`)
//! in words. No Slint in here.

use serde_json::Value;

use crate::i18n::{tr, trf, Lang};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Service {
    pub id: String,
    pub name: String,
    pub text: String,
    /// a server's address instead of a key
    pub address: bool,
    /// has its key or address
    pub set: bool,
    pub known: bool,
    pub current: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choices {
    pub title: String,
    pub text: String,
    /// the plugin can be tried
    pub check: bool,
    /// the settings that need no line of their own
    pub covers: Vec<String>,
    pub items: Vec<Service>,
}

impl Choices {
    pub fn parse(data: &Value, lang: Lang) -> Choices {
        let plain = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let words = |v: &Value| {
            let own = &v[if lang == Lang::Ru { "ru" } else { "en" }];
            plain(if own.is_string() { own } else { &v["en"] })
        };
        let all = |k: &str| data[k].as_array().cloned().unwrap_or_default();
        Choices {
            title: words(&data["title"]),
            text: words(&data["text"]),
            check: data["check"] == true,
            covers: all("covers").iter().map(plain).collect(),
            items: all("items")
                .iter()
                .map(|s| Service {
                    id: plain(&s["id"]),
                    name: plain(&s["name"]),
                    text: words(&s["text"]),
                    address: s["address"] == true,
                    set: s["set"] == true,
                    known: s["known"] == true,
                    current: s["id"] == data["current"],
                })
                .collect(),
        }
    }
}

/// why a service was not taken or did not answer
pub fn in_words(message: &str) -> String {
    let has = |parts: &[&str]| parts.iter().any(|p| message.contains(p));
    if message == "plugin_too_old" {
        tr("The plugin is too old for this service. Update it in the Store.")
    } else if message.contains("must start with http") {
        tr("The address must start with http:// or https://")
    } else if has(&["_NETWORK:"]) {
        tr("The service cannot be reached. Check the internet connection and the address.")
    } else if has(&["HTTP 401", "HTTP 403", "HTTP 422"]) {
        tr("The service does not accept this key.")
    } else if has(&["HTTP 402", "HTTP 429", "HTTP 432"]) {
        tr("The service says the limit of requests is used up.")
    } else {
        trf("It did not work: {}", &[&message])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn services_with_the_one_in_use_in_the_language_of_the_window() {
        let data = json!({"title": {"en": "Where", "ru": "Где"}, "check": true, "current": "b",
            "covers": ["X"], "items": [
            {"id": "a", "name": "A", "text": {"en": "one", "ru": "раз"}, "known": true},
            {"id": "b", "name": "B", "text": {"en": "two"}, "address": true, "set": true}
        ]});
        let c = Choices::parse(&data, Lang::Ru);
        assert_eq!((c.title.as_str(), c.items[0].text.as_str()), ("Где", "раз"));
        assert_eq!(c.items[1].text, "two");
        assert!(!c.items[0].current && c.items[1].current && c.items[1].address);
        assert!(c.items[0].known && !c.items[1].known && c.check);
        assert_eq!(Choices::parse(&json!({}), Lang::En), Choices::default());
    }

    #[test]
    fn a_refused_key_is_said_in_words() {
        assert!(in_words("ERR_SEARCH_HTTP: HTTP 401 unauthorized").contains("key"));
        assert!(in_words("ERR_SEARCH_NETWORK: check").contains("reached"));
        assert!(in_words("something").contains("something"));
    }
}
