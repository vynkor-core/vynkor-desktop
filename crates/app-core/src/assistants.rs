//! The assistants the person made: each has a name it answers to, a character and a
//! conversation of its own. They share the agent, its tools and its permissions.

use serde::{Deserialize, Serialize};

pub const MAX: usize = 8;
const NAME_LETTERS: usize = 4;
const NAME_CHARS: usize = 40;
const CHARACTER_CHARS: usize = 1000;
const HEARD_MAX: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantsConfig {
    /// the microphone waits for the names; off until the person turns it on
    #[serde(default)]
    pub listen: bool,
    #[serde(default)]
    pub list: Vec<Assistant>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assistant {
    /// stays the same when the name changes: the conversation hangs on it
    pub id: String,
    pub name: String,
    /// other ways the name sounds
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heard: Vec<String>,
    /// in the person's own words
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub character: String,
    /// a profile of the `ai` plugin; None: the usual one
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<String>,
}

fn letters(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphabetic()).count()
}

fn plain(s: &str) -> String {
    let s = s.to_lowercase().replace('ё', "е");
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl AssistantsConfig {
    /// tidied up, or what is wrong with it
    pub fn checked(mut self) -> Result<Self, String> {
        let l = blocks::lang::current();
        if self.list.len() > MAX {
            let max = MAX.to_string();
            return Err(l.fill("{} agents at most", "Агентов может быть не больше {}", &max));
        }
        let (mut ids, mut names) = (Vec::new(), Vec::new());
        for a in &mut self.list {
            a.name = a.name.trim().to_string();
            a.character = a.character.trim().to_string();
            a.heard.retain(|h| !h.trim().is_empty());
            let id_ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if a.id.is_empty() || a.id.len() > 64 || !a.id.chars().all(id_ok) {
                return Err(format!("`{}` is not an assistant id", a.id));
            }
            if ids.contains(&a.id) {
                return Err(format!("two assistants have the id `{}`", a.id));
            }
            if a.heard.len() > HEARD_MAX || a.character.chars().count() > CHARACTER_CHARS {
                return Err(l.fill(
                    "Too much is written about {}",
                    "Слишком длинное описание: {}",
                    &a.name,
                ));
            }
            for n in std::iter::once(&a.name).chain(&a.heard) {
                if letters(n) < NAME_LETTERS || n.chars().count() > NAME_CHARS {
                    return Err(l.fill(
                        "“{}” will not do: a name needs 4 letters or more, or it is heard in other words",
                        "«{}» не подойдёт: в имени нужно хотя бы 4 буквы, иначе оно слышится в других словах",
                        n,
                    ));
                }
                if names.contains(&plain(n)) {
                    return Err(l.fill("“{}” is already taken", "Имя «{}» уже занято", n));
                }
                names.push(plain(n));
            }
            ids.push(a.id.clone());
        }
        Ok(self)
    }

    pub fn get(&self, id: &str) -> Option<&Assistant> {
        self.list.iter().find(|a| a.id == id)
    }

    /// the `names` of `stt_listen_start`; `russian`: for the model that knows Russian letters,
    /// or else for the one that knows English ones
    pub fn names(&self, russian: bool) -> serde_json::Value {
        let written = if russian { cyrillic } else { latin };
        self.list
            .iter()
            .map(|a| {
                let mut said: Vec<String> = Vec::new();
                for s in std::iter::once(&a.name).chain(&a.heard).map(|n| written(n)) {
                    if !said.contains(&s) {
                        said.push(s);
                    }
                }
                serde_json::json!({"id": a.id, "spellings": said})
            })
            .collect()
    }
}

/// a name in Latin letters the way a Russian ear hears it: the model that waits for names
/// knows Russian letters only. A person can always write the sound down themselves
pub fn cyrillic(name: &str) -> String {
    const PAIRS: [(&str, &str); 40] = [
        ("shch", "щ"),
        ("sch", "ш"),
        ("sh", "ш"),
        ("ch", "ч"),
        ("zh", "ж"),
        ("kh", "х"),
        ("ph", "ф"),
        ("th", "т"),
        ("ck", "к"),
        ("qu", "кв"),
        ("ee", "и"),
        ("oo", "у"),
        ("ya", "я"),
        ("yu", "ю"),
        ("yo", "е"),
        ("a", "а"),
        ("b", "б"),
        ("c", "к"),
        ("d", "д"),
        ("e", "е"),
        ("f", "ф"),
        ("g", "г"),
        ("h", "х"),
        ("i", "и"),
        ("j", "дж"),
        ("k", "к"),
        ("l", "л"),
        ("m", "м"),
        ("n", "н"),
        ("o", "о"),
        ("p", "п"),
        ("q", "к"),
        ("r", "р"),
        ("s", "с"),
        ("t", "т"),
        ("u", "у"),
        ("v", "в"),
        ("w", "в"),
        ("x", "кс"),
        ("z", "з"),
    ];
    let name = plain(name);
    let (mut rest, mut out) = (name.as_str(), String::new());
    while let Some(c) = rest.chars().next() {
        match PAIRS.iter().find(|(l, _)| rest.starts_with(l)) {
            Some((l, r)) => {
                out.push_str(r);
                rest = &rest[l.len()..];
            }
            None => {
                out.push(if c == 'y' { 'и' } else { c });
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// and the other way round, for the English model; accents are dropped
pub fn latin(name: &str) -> String {
    let mut out = String::new();
    for c in plain(&name.to_lowercase().replace("дж", "j").replace("кс", "x")).chars() {
        let said = match c {
            'а' | 'à' | 'á' | 'â' | 'ã' | 'å' | 'ą' => "a",
            'б' => "b",
            'в' => "v",
            'г' | 'ґ' | 'ğ' => "g",
            'д' => "d",
            'е' | 'э' | 'є' | 'è' | 'é' | 'ê' | 'ë' | 'ę' => "e",
            'ж' => "zh",
            'з' | 'ź' | 'ż' => "z",
            'и' | 'і' | 'ї' | 'ì' | 'í' | 'î' | 'ï' | 'ı' => "i",
            'й' | 'ы' | 'ý' => "y",
            'к' => "k",
            'л' | 'ł' => "l",
            'м' => "m",
            'н' | 'ñ' | 'ń' => "n",
            'о' | 'ò' | 'ó' | 'ô' | 'õ' => "o",
            'п' => "p",
            'р' => "r",
            'с' | 'ś' => "s",
            'т' => "t",
            'у' | 'ў' | 'ù' | 'ú' | 'û' => "u",
            'ф' => "f",
            'х' => "h",
            'ц' => "ts",
            'ч' | 'ć' => "ch",
            'ш' | 'щ' | 'ş' => "sh",
            'ь' | 'ъ' => "",
            'ю' => "yu",
            'я' => "ya",
            'ä' | 'æ' => "ae",
            'ö' | 'ø' | 'œ' => "oe",
            'ü' => "ue",
            'ß' => "ss",
            'ç' => "s",
            c => {
                out.push(c);
                continue;
            }
        };
        out.push_str(said);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(id: &str, name: &str) -> Assistant {
        Assistant {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        }
    }

    fn check(list: Vec<Assistant>) -> Result<AssistantsConfig, String> {
        AssistantsConfig { listen: true, list }.checked()
    }

    #[test]
    fn latin_names_become_what_is_heard() {
        assert_eq!(cyrillic("Jarvis"), "джарвис");
        assert_eq!(cyrillic("Vynkor"), "винкор");
        assert_eq!(cyrillic("Эй, Пятница!"), "эй пятница");
        assert_eq!(latin("Джарвис"), "jarvis");
        assert_eq!(latin("Hey, Amélie!"), "hey amelie");
        assert_eq!(latin("Пятница"), "pyatnitsa");
    }

    #[test]
    fn names_that_cannot_work_are_refused() {
        assert!(check(vec![one("a", "Ян")]).unwrap_err().contains("Ян"));
        assert!(check(vec![one("a", "Джарвис"), one("b", "джарвис")]).is_err());
        assert!(check(vec![one("a", "Джарвис"), one("a", "Пятница")]).is_err());
        assert!(check(vec![one("a b", "Джарвис")]).is_err());
        let ok = check(vec![one("a", " Джарвис "), one("b", "Пятница")]).unwrap();
        assert_eq!(ok.get("a").unwrap().name, "Джарвис");
    }

    #[test]
    fn a_spelling_is_sent_once() {
        let mut a = one("a", "Jarvis");
        a.heard = vec!["джарвис".into(), "джарвес".into()];
        let c = AssistantsConfig {
            listen: true,
            list: vec![a],
        };
        assert_eq!(
            c.names(true),
            serde_json::json!([{"id": "a", "spellings": ["джарвис", "джарвес"]}])
        );
        assert_eq!(
            c.names(false),
            serde_json::json!([{"id": "a", "spellings": ["jarvis", "jarves"]}])
        );
    }
}
