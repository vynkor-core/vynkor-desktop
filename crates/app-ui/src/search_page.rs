//! The page «Search» of the settings: which service the assistant searches the web
//! with. The app's answer (`Response::Search`) in words. No Slint in here.

use serde_json::Value;

use crate::i18n::{tr, trf, Lang};

#[derive(Debug, Clone, PartialEq)]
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

#[derive(Debug, Default)]
pub struct SearchModel {
    data: Option<Value>,
    pub error: String,
    /// the answer to «Check»
    pub checked: String,
    pub checking: bool,
}

impl SearchModel {
    pub fn apply(&mut self, resp: &ipc_local::Response) {
        match resp {
            ipc_local::Response::Search { data } => {
                self.data = Some(data.clone());
                self.error.clear();
            }
            ipc_local::Response::Error { message } => self.error = in_words(message),
            _ => {}
        }
    }

    pub fn apply_check(&mut self, resp: &ipc_local::Response) {
        self.checking = false;
        match resp {
            ipc_local::Response::Error { message } => self.error = in_words(message),
            _ => {
                self.error.clear();
                self.checked = tr("Search works.");
            }
        }
    }

    /// what was said about the old state is no longer true
    pub fn changing(&mut self) {
        self.error.clear();
        self.checked.clear();
    }

    pub fn loaded(&self) -> bool {
        self.data.is_some()
    }

    /// the `search` plugin is on this computer
    pub fn here(&self) -> bool {
        self.data.as_ref().is_some_and(|d| d["here"] == true)
    }

    pub fn services(&self) -> Vec<Service> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let russian = crate::i18n::current() == Lang::Ru;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        data["services"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                let words = &s["text"][if russian { "ru" } else { "en" }];
                Service {
                    id: text(&s["id"]),
                    name: text(&s["name"]),
                    text: text(if words.is_string() {
                        words
                    } else {
                        &s["text"]["en"]
                    }),
                    address: s["kind"] == "address",
                    set: s["set"] == true,
                    known: s["known"] == true,
                    current: s["id"] == data["current"],
                }
            })
            .collect()
    }
}

fn in_words(message: &str) -> String {
    let has = |parts: &[&str]| parts.iter().any(|p| message.contains(p));
    if message == "search_plugin_too_old" {
        tr("This service needs a newer Search plugin. Update it in the Store.")
    } else if message.contains("must start with http") {
        tr("The address must start with http:// or https://")
    } else if has(&["ERR_SEARCH_NETWORK"]) {
        tr("The service cannot be reached. Check the internet connection and the address.")
    } else if has(&[
        "HTTP 401",
        "HTTP 403",
        "status 401",
        "status 403",
        "HTTP 422",
    ]) {
        tr("The service does not accept this key.")
    } else if has(&[
        "HTTP 429",
        "HTTP 402",
        "status 429",
        "status 402",
        "HTTP 432",
    ]) {
        tr("The service says the limit of requests is used up.")
    } else {
        trf("The search did not work: {}", &[&message])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ipc_local::Response;
    use serde_json::json;

    #[test]
    fn services_with_the_one_in_use() {
        let mut m = SearchModel::default();
        assert!(!m.loaded() && m.services().is_empty());
        m.apply(&Response::Search {
            data: json!({"here": true, "current": "b", "services": [
                {"id": "a", "name": "A", "kind": "key", "text": {"en": "one"}, "set": false, "known": true},
                {"id": "b", "name": "B", "kind": "address", "text": {"en": "two"}, "set": true, "known": false}
            ]}),
        });
        let s = m.services();
        assert!(m.here() && !s[0].current && s[1].current && s[1].address && !s[1].known);
        assert_eq!(s[0].text, "one");
    }

    #[test]
    fn a_check_ends_in_words() {
        let mut m = SearchModel {
            checking: true,
            ..Default::default()
        };
        m.apply_check(&Response::Error {
            message: "provider returned HTTP 401: nope".into(),
        });
        assert!(m.error.contains("key") && !m.checking);
        m.apply_check(&Response::Ok {
            message: "search works".into(),
        });
        assert!(m.error.is_empty() && !m.checked.is_empty());
        m.changing();
        assert!(m.checked.is_empty());
    }
}
