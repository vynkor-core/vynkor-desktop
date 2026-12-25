//! Edit `look.json`: strictly validated writes, shared by `vynkor-desktop look …` and the
//! Settings screen (the app's reader stays lenient).

use std::path::Path;

use crate::look::{Card, Density, HomeLayout, Look, Nav, Orb, Preset, TodaySide};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};

/// the keys `look set` takes
pub const KEYS: [&str; 11] = [
    "text_scale",
    "density",
    "radius",
    "nav",
    "home.layout",
    "home.today",
    "home.cards",
    "home.places",
    "orb",
    "animations",
    "sounds",
];

fn one_of<T: std::str::FromStr<Err = String>>(key: &str, v: &str) -> Result<Value> {
    v.parse::<T>().map_err(|e| anyhow!("{key}: {e}"))?;
    Ok(Value::String(v.to_string()))
}

fn ranged(key: &str, v: &str, (lo, hi): (f32, f32)) -> Result<Value> {
    let n: f64 = v
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite())
        .ok_or_else(|| anyhow!("{key}: '{v}' is not a number"))?;
    if n < f64::from(lo) || n > f64::from(hi) {
        bail!("{key}: {v} is out of range, expected {lo}–{hi}");
    }
    Ok(json!(n))
}

/// the JSON value for `key`, validated strictly (the app's reader is lenient)
fn value_for(key: &str, v: &str) -> Result<Value> {
    let v = v.trim();
    match key {
        "text_scale" => ranged(key, v, crate::look::TEXT_SCALE),
        "radius" => ranged(key, v, crate::look::RADIUS),
        "density" => one_of::<Density>(key, v),
        "nav" => one_of::<Nav>(key, v),
        "home.layout" => one_of::<HomeLayout>(key, v),
        "home.today" => one_of::<TodaySide>(key, v),
        "orb" => one_of::<Orb>(key, v),
        "animations" | "sounds" => match v {
            "true" | "on" => Ok(Value::Bool(true)),
            "false" | "off" => Ok(Value::Bool(false)),
            _ => bail!("{key}: expected true or false"),
        },
        "home.cards" => {
            let mut out = Vec::new();
            for c in v.split(',').map(str::trim).filter(|c| !c.is_empty()) {
                c.parse::<Card>().map_err(|e| anyhow!("home.cards: {e}"))?;
                if !out.contains(&c) {
                    out.push(c);
                }
            }
            Ok(json!(out))
        }
        "home.places" => {
            let v = serde_json::from_str(v).map_err(|e| anyhow!("home.places: {e}"))?;
            let places = crate::grid::parse(&v).map_err(|e| anyhow!("home.places: {e}"))?;
            Ok(crate::grid::to_json(&places))
        }
        _ => bail!("unknown key '{key}', expected one of {}", KEYS.join(", ")),
    }
}

/// write `contents` to `path` through a temp file in the same directory, then rename;
/// creates the directory when missing
pub fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, contents).with_context(|| format!("write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        anyhow!("replace {}: {e}", path.display())
    })
}

pub(crate) fn read_object(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

pub(crate) fn write(path: &Path, doc: &Map<String, Value>) -> Result<()> {
    write_atomic(path, &format!("{}\n", serde_json::to_string_pretty(doc)?))
}

/// `look set <key> <value>`: validated before anything is written; other keys are kept
pub fn set(path: &Path, key: &str, value: &str) -> Result<()> {
    let mut doc = read_object(path);
    set_in(&mut doc, key, value)?;
    write(path, &doc)
}

/// [`set`] on a document in memory: `doc` is untouched when the value is refused
pub(crate) fn set_in(doc: &mut Map<String, Value>, key: &str, value: &str) -> Result<()> {
    let v = value_for(key, value)?;
    match key.strip_prefix("home.") {
        Some(sub) => {
            let home = doc.entry("home").or_insert_with(|| json!({}));
            if !home.is_object() {
                *home = json!({});
            }
            home[sub] = v;
        }
        None => {
            doc.insert(key.to_string(), v);
        }
    }
    Ok(())
}

/// `look preset <name>`: the file becomes just that preset
pub fn preset(path: &Path, name: &str) -> Result<()> {
    name.parse::<Preset>().map_err(|e| anyhow!("preset: {e}"))?;
    let mut doc = Map::new();
    doc.insert("preset".into(), Value::String(name.into()));
    write(path, &doc)
}

/// `look reset`: no file means «Berry» with default sizes
pub fn reset(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("remove {}", path.display())),
    }
}

/// `look show`: the file and every resolved key
pub fn show(path: &Path) -> String {
    let (source, look) = match crate::look::read_look(path) {
        crate::look::LookState::Missing => ("no file, defaults".to_string(), Look::default()),
        crate::look::LookState::Invalid(why) => {
            (format!("unusable ({why}), defaults"), Look::default())
        }
        crate::look::LookState::Valid(f) => ("file".to_string(), Look::resolve(Some(&f))),
    };
    let cards: Vec<_> = look.cards.iter().map(|c| c.as_str()).collect();
    format!(
        "file: {} ({source})\npreset: {}\ntext_scale: {}\ndensity: {}\nradius: {}\nnav: {}\nhome.layout: {}\nhome.today: {}\nhome.cards: {}\nhome.places: {}\norb: {}\nanimations: {}\nsounds: {}\n",
        path.display(),
        look.preset.as_str(),
        look.text_scale,
        look.density.as_str(),
        look.radius,
        look.nav.as_str(),
        look.home_layout.as_str(),
        look.today.as_str(),
        cards.join(", "),
        crate::grid::to_json(&look.places),
        look.orb.as_str(),
        look.animations,
        look.sounds,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("vynkor/look.json");
        (d, p)
    }

    fn json(p: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn set_writes_nested_home_key() {
        let (_d, p) = tmp();
        set(&p, "text_scale", "1.2").unwrap();
        set(&p, "home.today", "left").unwrap();
        let v = json(&p);
        assert_eq!(v["home"]["today"], "left");
        assert_eq!(v["text_scale"], 1.2);
        set(&p, "home.cards", "reply, link").unwrap();
        let v = json(&p);
        assert_eq!(v["home"]["cards"], serde_json::json!(["reply", "link"]));
        assert_eq!(v["home"]["today"], "left");
    }

    #[test]
    fn set_typed_values() {
        let (_d, p) = tmp();
        set(&p, "animations", "false").unwrap();
        set(&p, "nav", "dock").unwrap();
        set(&p, "radius", "0.5").unwrap();
        set(&p, "sounds", "off").unwrap();
        let v = json(&p);
        assert_eq!(v["sounds"], false);
        assert_eq!(v["animations"], false);
        assert_eq!(v["nav"], "dock");
        assert_eq!(v["radius"], 0.5);
    }

    #[test]
    fn set_rejects_bad_value_without_writing() {
        let (_d, p) = tmp();
        set(&p, "orb", "sphere").unwrap();
        let before = std::fs::read(&p).unwrap();
        let e = set(&p, "text_scale", "3").unwrap_err().to_string();
        assert!(e.contains("0.85") && e.contains("1.3"), "{e}");
        let e = set(&p, "nav", "sideways").unwrap_err().to_string();
        assert!(e.contains("auto, drawer, rail, dock"), "{e}");
        let e = set(&p, "home.cards", "reply,weather")
            .unwrap_err()
            .to_string();
        assert!(e.contains("weather"), "{e}");
        let e = set(&p, "colour", "x").unwrap_err().to_string();
        assert!(e.contains("text_scale"), "{e}");
        assert!(set(&p, "animations", "maybe").is_err());
        assert!(set(&p, "sounds", "loud").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), before);
    }

    #[test]
    fn preset_replaces_file() {
        let (_d, p) = tmp();
        set(&p, "orb", "sphere").unwrap();
        preset(&p, "night").unwrap();
        assert_eq!(json(&p), serde_json::json!({"preset": "night"}));
        assert!(preset(&p, "day").is_err());
    }

    #[test]
    fn show_lists_every_key() {
        let (_d, p) = tmp();
        preset(&p, "night").unwrap();
        let s = show(&p);
        for k in [
            "preset: night",
            "text_scale: 1",
            "density: normal",
            "radius: 1",
            "nav: dock",
            "home.layout: center",
            "home.today: hidden",
            "home.cards: suggest, reply, last_chat, link",
            "home.places: {}",
            "orb: sphere",
            "animations: true",
            "sounds: true",
        ] {
            assert!(s.contains(k), "{k} in {s}");
        }
        assert!(s.contains(&p.display().to_string()));
    }

    #[test]
    fn reset_missing_is_ok() {
        let (_d, p) = tmp();
        assert!(!reset(&p).unwrap());
        preset(&p, "berry").unwrap();
        assert!(reset(&p).unwrap());
        assert!(!p.exists());
    }
}
