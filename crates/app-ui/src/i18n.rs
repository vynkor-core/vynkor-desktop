//! the window's language. Texts are English in the code; other languages come from
//! `translations/<lang>/LC_MESSAGES/app-ui.po`, which Slint bundles for `@tr(...)` and
//! `build.rs` turns into a table for the texts made in Rust (`tr`, `trf`, `trn`).
//!
//! The choice is a one-word file next to `theme.json`: `system`, `en` or `ru`.
//! `system` follows `LC_ALL`, `LC_MESSAGES` or `LANG`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

include!(concat!(env!("OUT_DIR"), "/catalog.rs"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Ru,
}

#[cfg(not(test))]
static CURRENT: AtomicU8 = AtomicU8::new(0);

// tests run in parallel threads: each sees its own language, English unless it sets one
#[cfg(test)]
thread_local! {
    static CURRENT: AtomicU8 = const { AtomicU8::new(0) };
}

fn load() -> u8 {
    #[cfg(not(test))]
    return CURRENT.load(Ordering::Relaxed);
    #[cfg(test)]
    return CURRENT.with(|c| c.load(Ordering::Relaxed));
}

pub fn current() -> Lang {
    match load() {
        1 => Lang::Ru,
        _ => Lang::En,
    }
}

/// switches the Rust texts; `apply` also switches the Slint ones
pub fn set(lang: Lang) {
    let v = if lang == Lang::Ru { 1 } else { 0 };
    #[cfg(not(test))]
    CURRENT.store(v, Ordering::Relaxed);
    #[cfg(test)]
    CURRENT.with(|c| c.store(v, Ordering::Relaxed));
}

/// `set` plus the bundled Slint translation; call after the window exists
pub fn apply(lang: Lang) {
    set(lang);
    blocks::lang::set(match lang {
        Lang::En => blocks::lang::Lang::En,
        Lang::Ru => blocks::lang::Lang::Ru,
    });
    let code = match lang {
        Lang::En => "",
        Lang::Ru => "ru",
    };
    if let Err(e) = slint::select_bundled_translation(code) {
        tracing::warn!("language {code}: {e:?}");
    }
}

/// `system|en|ru`; anything else reads as `system`
pub fn normalize(pref: &str) -> &'static str {
    match pref.trim() {
        "en" => "en",
        "ru" => "ru",
        _ => "system",
    }
}

/// like `ru_RU.UTF-8`, or empty
pub fn system_locale(env: impl Fn(&str) -> Option<String>) -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| env(k))
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

/// the language a saved choice means, given the locale variables
pub fn resolve(pref: &str, env: impl Fn(&str) -> Option<String>) -> Lang {
    match normalize(pref) {
        "en" => Lang::En,
        "ru" => Lang::Ru,
        _ => {
            if system_locale(env).starts_with("ru") {
                Lang::Ru
            } else {
                Lang::En
            }
        }
    }
}

pub fn pref_path() -> PathBuf {
    theme::config_theme_path().with_file_name("language")
}

pub fn read_pref(path: &Path) -> String {
    normalize(&std::fs::read_to_string(path).unwrap_or_default()).to_string()
}

pub fn write_pref(path: &Path, pref: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{}\n", normalize(pref)))
}

fn lookup(msgid: &str) -> Option<&'static str> {
    match current() {
        Lang::En => None,
        Lang::Ru => RU
            .binary_search_by(|(k, _)| (*k).cmp(msgid))
            .ok()
            .map(|i| RU[i].1)
            .filter(|s| !s.is_empty()),
    }
}

/// the text in the current language (the English text when there is no translation)
pub fn tr(msgid: &str) -> String {
    lookup(msgid).unwrap_or(msgid).to_string()
}

/// `tr`, then each `{}` takes the next argument
pub fn trf(msgid: &str, args: &[&dyn std::fmt::Display]) -> String {
    let t = lookup(msgid).unwrap_or(msgid);
    let mut out = String::with_capacity(t.len() + 16);
    let mut rest = t;
    let mut args = args.iter();
    while let Some(i) = rest.find("{}") {
        out.push_str(&rest[..i]);
        match args.next() {
            Some(a) => out.push_str(&a.to_string()),
            None => out.push_str("{}"),
        }
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// a count: `one` and `many` are the English forms with `{n}`; Russian has three forms
pub fn trn(one: &str, many: &str, n: u64) -> String {
    let forms: Option<&[&str]> = match current() {
        Lang::En => None,
        Lang::Ru => RU_PLURAL
            .binary_search_by(|(k, _)| (*k).cmp(one))
            .ok()
            .map(|i| RU_PLURAL[i].1),
    };
    let t = match forms {
        Some(f) if f.len() == 3 => {
            let (m10, m100) = (n % 10, n % 100);
            if m10 == 1 && m100 != 11 {
                f[0]
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                f[1]
            } else {
                f[2]
            }
        }
        _ if n == 1 => one,
        _ => many,
    };
    t.replace("{n}", &n.to_string())
}

/// «2 min ago» for the look history
pub fn ago(secs: u64) -> String {
    match secs {
        0..=59 => tr("just now"),
        60..=3599 => trf("{} min ago", &[&(secs / 60)]),
        3600..=86_399 => trf("{} h ago", &[&(secs / 3600)]),
        _ => trf("{} d ago", &[&(secs / 86_400)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_texts_forms_and_fallback() {
        set(Lang::Ru);
        assert_eq!(tr("Chats"), "Чаты");
        assert_eq!(tr("no such text"), "no such text");
        assert_eq!(trf("Step {} of {}", &[&2, &5]), "Шаг 2 из 5");
        assert_eq!(
            trn("{n} entry unreadable", "{n} entries unreadable", 1),
            "1 запись не читается"
        );
        assert_eq!(
            trn("{n} entry unreadable", "{n} entries unreadable", 3),
            "3 записи не читаются"
        );
        assert_eq!(
            trn("{n} entry unreadable", "{n} entries unreadable", 11),
            "11 записей не читаются"
        );
        set(Lang::En);
        assert_eq!(tr("Chats"), "Chats");
        assert_eq!(
            trn("{n} entry unreadable", "{n} entries unreadable", 2),
            "2 entries unreadable"
        );
    }

    #[test]
    fn the_choice_and_the_locale() {
        let env = |v: &'static str| move |k: &str| (k == "LANG").then(|| v.to_string());
        assert_eq!(resolve("system", env("ru_RU.UTF-8")), Lang::Ru);
        assert_eq!(resolve("system", env("en_US.UTF-8")), Lang::En);
        assert_eq!(resolve("ru", env("en_US.UTF-8")), Lang::Ru);
        assert_eq!(resolve("en", env("ru_RU.UTF-8")), Lang::En);
        assert_eq!(resolve("klingon", env("ru_RU.UTF-8")), Lang::Ru);
        assert_eq!(normalize(" ru\n"), "ru");
    }

    #[test]
    fn the_catalog_is_sorted_and_whole() {
        assert!(RU.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(RU.iter().all(|(_, v)| !v.is_empty()), "an empty msgstr");
        // every `{}` of the English text is kept
        for (k, v) in RU {
            assert_eq!(k.matches("{}").count(), v.matches("{}").count(), "{k}");
        }
    }

    /// the string literal at the start of `s` (after its opening quote), unescaped
    fn literal(s: &str) -> String {
        let mut out = String::new();
        let mut esc = false;
        for c in s.chars() {
            match (esc, c) {
                (true, c) => {
                    out.push(c);
                    esc = false;
                }
                (false, '\\') => esc = true,
                (false, '"') => break,
                (false, c) => out.push(c),
            }
        }
        out
    }

    /// every text marked for translation, in Slint and in Rust, has a Russian one
    #[test]
    fn every_marked_text_is_translated() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut missing = Vec::new();
        let has =
            |k: &str| RU.iter().any(|(m, _)| *m == k) || RU_PLURAL.iter().any(|(m, _)| *m == k);
        let mut scan = |text: &str, marks: &[&str]| {
            for mark in marks {
                for (i, _) in text.match_indices(mark) {
                    let k = literal(&text[i + mark.len()..]);
                    if !has(&k) {
                        missing.push(k);
                    }
                }
            }
        };
        for e in std::fs::read_dir(dir.join("ui")).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "slint") {
                scan(&std::fs::read_to_string(e.path()).unwrap(), &["@tr(\""]);
            }
        }
        for e in std::fs::read_dir(dir.join("src")).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap();
            let code = text.split("mod tests {").next().unwrap();
            scan(code, &[" tr(\"", "(tr(\"", "::tr(\"", "trf(\"", "trn(\""]);
        }
        assert!(
            missing.is_empty(),
            "not in the Russian catalog: {missing:#?}"
        );
    }

    #[test]
    fn pref_file_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("vynkor").join("language");
        assert_eq!(read_pref(&p), "system");
        write_pref(&p, "ru").unwrap();
        assert_eq!(read_pref(&p), "ru");
    }
}
