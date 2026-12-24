//! The ready-made widgets. Some come with the app, newer ones with the signed catalog the
//! app downloads (`catalog.json` beside the widgets); of two versions the higher wins.
//! Adding one makes a copy in the user's folder, see `origin.rs`.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use theme::look_change::Files;

use crate::lang::{self, Lang};
use crate::spec::{parse_spec, valid_id, BlockSpec, Words};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    /// goes up with every change of the code or the spec
    pub version: u32,
    /// the oldest app that can show it, `0.4.0`; empty: any
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub min_app: String,
    /// one line for a picker
    pub about: Words,
    /// it shows a picture of the user's, which must be given when adding
    #[serde(default)]
    pub needs_image: bool,
    /// made-up values of the fields for a preview, by language
    #[serde(default)]
    pub sample: Value,
    pub slint: String,
    pub spec: String,
}

impl Preset {
    pub fn parsed(&self) -> Result<BlockSpec, String> {
        parse_spec(&self.spec)
    }

    pub fn title(&self) -> String {
        self.parsed()
            .map_or_else(|_| self.name.clone(), |s| s.title)
    }

    pub fn about(&self) -> &str {
        self.about.pick(lang::current())
    }

    /// the plugins whose data it shows
    pub fn plugins(&self) -> Vec<&'static str> {
        self.parsed().map(|s| s.plugins()).unwrap_or_default()
    }

    pub fn sample(&self, lang: Lang) -> &Value {
        match self.sample.get(lang.code()) {
            Some(v) => v,
            None => &self.sample["en"],
        }
    }

    /// block.json with the picture renamed to `file` (keeps the ext)
    pub fn spec_with_image(&self, file: &str) -> String {
        let mut v: Value = serde_json::from_str(&self.spec).unwrap_or_default();
        if let Some(images) = v.get_mut("images").and_then(|i| i.as_object_mut()) {
            for f in images.values_mut() {
                *f = file.into();
            }
        }
        serde_json::to_string_pretty(&v).expect("JSON")
    }

    /// may this app show it
    fn fits(&self, app: &str) -> bool {
        let n = |v: &str| -> Vec<u32> { v.split('.').filter_map(|p| p.parse().ok()).collect() };
        self.min_app.is_empty() || n(&self.min_app) <= n(app)
    }

    /// everything about it that can be checked without showing it
    pub fn check(&self) -> Result<(), String> {
        if !valid_id(&self.name) || self.version == 0 {
            return Err(format!("bad name or version: {:?}", self.name));
        }
        let spec = self.parsed()?;
        if self.needs_image == spec.images.is_empty() {
            return Err("needs_image does not match its images".into());
        }
        crate::compile(&self.slint, &spec).map(|_| ())
    }
}

macro_rules! builtin {
    ($($name:literal),+ $(,)?) => {
        &[$((
            $name,
            include_str!(concat!("../presets/", $name, "/widget.json")),
            include_str!(concat!("../presets/", $name, "/block.slint")),
            include_str!(concat!("../presets/", $name, "/block.json")),
        )),+]
    };
}

/// name, widget.json, block.slint, block.json
const FILES: &[(&str, &str, &str, &str)] = builtin!(
    "clock",
    "weather",
    "forecast",
    "tasks",
    "plans",
    "next-event",
    "notes",
    "briefing",
    "now-playing",
    "news",
    "battery",
    "computer",
    "sites",
    "day",
    "shortcuts",
    "photo",
);

/// the widgets that come with the app
pub fn builtin() -> &'static [Preset] {
    static ALL: OnceLock<Vec<Preset>> = OnceLock::new();
    ALL.get_or_init(|| {
        FILES
            .iter()
            .map(|(name, meta, slint, spec)| {
                let mut v: Value = serde_json::from_str(meta).expect("widget.json is JSON");
                v["name"] = (*name).into();
                v["slint"] = (*slint).into();
                v["spec"] = (*spec).into();
                serde_json::from_value(v).expect("widget.json is checked by a test")
            })
            .collect()
    })
}

/// what a signed catalog holds
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Published {
    pub widgets: Vec<Preset>,
}

/// the ready-made widgets this app can put on home
#[derive(Debug, Clone, PartialEq)]
pub struct Catalog(pub Vec<Preset>);

/// where the app keeps the downloaded catalog; it is checked before it gets there
pub fn downloaded_path(files: &Files) -> PathBuf {
    files.blocks.join(".catalog.json")
}

impl Catalog {
    pub fn builtin() -> Catalog {
        Catalog(builtin().to_vec())
    }

    /// the built-in widgets, with what the downloaded catalog has newer or besides
    pub fn load(files: &Files) -> Catalog {
        type Seen = Option<(PathBuf, SystemTime, Catalog)>;
        static SEEN: Mutex<Seen> = Mutex::new(None);
        let path = downloaded_path(files);
        let Ok(at) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
            return Catalog::builtin();
        };
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((p, t, c)) = &*seen {
            if *p == path && *t == at {
                return c.clone();
            }
        }
        let published: Published = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        let c = Catalog::builtin().with(published.widgets, env!("CARGO_PKG_VERSION"));
        *seen = Some((path, at, c.clone()));
        c
    }

    pub fn with(mut self, more: Vec<Preset>, app: &str) -> Catalog {
        for p in more {
            if !p.fits(app) || !valid_id(&p.name) {
                continue;
            }
            match self.0.iter_mut().find(|x| x.name == p.name) {
                Some(have) if have.version < p.version => *have = p,
                Some(_) => {}
                None => self.0.push(p),
            }
        }
        self
    }

    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.0.iter().find(|p| p.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_works_in_every_language() {
        assert_eq!(builtin().len(), FILES.len());
        for p in builtin() {
            p.check().unwrap_or_else(|e| panic!("{}: {e}", p.name));
            for lang in [Lang::En, Lang::Ru] {
                let spec = crate::spec::parse_spec_in(&p.spec, lang).unwrap();
                let sample = p.sample(lang);
                for f in spec.fields.keys() {
                    assert!(!sample[f].is_null(), "{}: no sample of {f}", p.name);
                }
            }
            let Words::Many(about) = &p.about else {
                panic!("{}: about in one language", p.name)
            };
            assert!(about.contains_key("en") && about.contains_key("ru"));
        }
    }

    #[test]
    fn presets_dir_has_nothing_unlisted() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("presets");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let name = e.file_name().into_string().unwrap();
            if e.path().is_dir() {
                assert!(builtin().iter().any(|p| p.name == name), "{name}");
            }
        }
    }

    #[test]
    fn photo_takes_the_users_file_name() {
        let c = Catalog::builtin();
        let s = c.get("photo").unwrap().spec_with_image("me.jpg");
        assert_eq!(parse_spec(&s).unwrap().images["photo"], "me.jpg");
    }

    #[test]
    fn a_newer_version_wins_and_one_for_a_newer_app_waits() {
        let base = Catalog::builtin();
        let clock = base.get("clock").unwrap().clone();
        let make = |name: &str, version, min_app: &str| Preset {
            name: name.into(),
            version,
            min_app: min_app.into(),
            ..clock.clone()
        };
        let c = base.clone().with(
            vec![
                make("clock", clock.version + 1, "0.3.0"),
                make("day", 0, ""),
                make("moon", 1, ""),
                make("later", 1, "99.0.0"),
                make("../x", 1, ""),
            ],
            "0.10.0",
        );
        assert_eq!(c.get("clock").unwrap().version, clock.version + 1);
        assert_eq!(c.get("day"), base.get("day"));
        assert!(c.get("moon").is_some());
        assert!(c.get("later").is_none() && c.get("../x").is_none());
    }
}
