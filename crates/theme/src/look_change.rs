//! Changes to the look made in one go (by the assistant), each kept with the files as they
//! were before it, so it can be undone. The history is `look-history.json` beside
//! `look.json`, newest last, at most [`HISTORY_MAX`] entries.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::look::Preset;
use crate::look_edit::{read_object, set_in, write, write_atomic};
use crate::Rgb;

pub const HISTORY_MAX: usize = 20;
/// longer summaries are cut: the notice and the history row show one line
pub const SUMMARY_MAX: usize = 80;

/// `look.json`, `theme.json` and the history beside them
#[derive(Debug, Clone, PartialEq)]
pub struct Files {
    pub look: PathBuf,
    pub theme: PathBuf,
    pub history: PathBuf,
    /// free blocks, one folder each: `<id>/block.slint` and `<id>/block.json`
    pub blocks: PathBuf,
}

impl Files {
    /// the files the app reads (`$VYNKOR_LOOK_FILE` / `$VYNKOR_THEME_FILE` apply)
    pub fn config() -> Files {
        Files::new(crate::config_look_path(), crate::config_theme_path())
    }

    /// the history goes beside `look`
    pub fn new(look: PathBuf, theme: PathBuf) -> Files {
        let history = look.with_file_name("look-history.json");
        let blocks = look.with_file_name("blocks");
        Files {
            look,
            theme,
            history,
            blocks,
        }
    }
}

/// one file as it was before a change; `text: None` means there was no file
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Before {
    pub text: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Entry {
    /// unix milliseconds, unique within the history
    pub id: u64,
    /// unix seconds
    pub at: u64,
    /// who made it: `assistant`
    pub by: String,
    pub summary: String,
    /// `look.json` before the change; absent when the change did not touch it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Before>,
    /// `theme.json` before the change; absent when the change did not touch it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<Before>,
    /// a free block's files before the change; absent when no block changed
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<BlockBefore>,
}

/// a free block's two files before a change; both `None`: the block did not exist
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct BlockBefore {
    pub id: String,
    pub slint: Option<String>,
    pub spec: Option<String>,
    /// which ready-made one it is a copy of (`origin.json`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

pub const BLOCK_SLINT: &str = "block.slint";
pub const BLOCK_SPEC: &str = "block.json";
pub const BLOCK_ORIGIN: &str = "origin.json";

/// what to change; everything is checked before any file is written
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Change {
    /// start from this ready-made look (the file's other keys are dropped), then `set`
    pub preset: Option<String>,
    /// `look set` keys and values, applied in order
    pub set: Vec<(String, String)>,
    /// `light`, `dark` or `system`
    pub mode: Option<String>,
    /// `#RRGGBB`: the palette is derived from it
    pub accent: Option<String>,
}

impl Change {
    fn touches_look(&self) -> bool {
        self.preset.is_some() || !self.set.is_empty()
    }

    fn touches_theme(&self) -> bool {
        self.mode.is_some() || self.accent.is_some()
    }
}

fn read_text(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

fn put_back(path: &Path, before: &Before) -> Result<()> {
    match &before.text {
        Some(t) => write_atomic(path, t),
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("remove {}", path.display())),
        },
    }
}

/// the history, oldest first; a missing or unreadable file is an empty history
pub fn history(files: &Files) -> Vec<Entry> {
    std::fs::read_to_string(&files.history)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_history(files: &Files, entries: &[Entry]) -> Result<()> {
    write_atomic(
        &files.history,
        &format!("{}\n", serde_json::to_string_pretty(entries)?),
    )
}

fn summary_line(summary: &str) -> Result<String> {
    let one: String = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.is_empty() {
        bail!("summary: say in a few words what changes, e.g. \"Bigger text\"");
    }
    Ok(match one.char_indices().nth(SUMMARY_MAX) {
        Some((cut, _)) => format!("{}…", one[..cut].trim_end()),
        None => one,
    })
}

fn new_look(files: &Files, change: &Change) -> Result<Map<String, Value>> {
    let mut doc = match &change.preset {
        Some(name) => {
            name.parse::<Preset>().map_err(|e| anyhow!("preset: {e}"))?;
            let mut m = Map::new();
            m.insert("preset".into(), Value::String(name.clone()));
            m
        }
        None => read_object(&files.look),
    };
    for (k, v) in &change.set {
        set_in(&mut doc, k, v)?;
    }
    Ok(doc)
}

fn new_theme(files: &Files, change: &Change) -> Result<Map<String, Value>> {
    let mut doc = read_object(&files.theme);
    if let Some(m) = &change.mode {
        match m.as_str() {
            "light" | "dark" | "system" => {
                doc.insert("mode".into(), json!(m));
            }
            _ => bail!("mode: expected light, dark or system"),
        }
    }
    if let Some(a) = &change.accent {
        let rgb: Rgb = a
            .trim()
            .parse()
            .map_err(|e: String| anyhow!("accent: {e}"))?;
        doc.insert("seed".into(), json!(rgb.to_string()));
    }
    Ok(doc)
}

/// check `change`, record the files as they are, then write the new ones
pub fn apply(files: &Files, change: &Change, by: &str, summary: &str) -> Result<Entry> {
    if !change.touches_look() && !change.touches_theme() {
        bail!("nothing to change: give preset, set, mode or accent");
    }
    let summary = summary_line(summary)?;
    let look = change
        .touches_look()
        .then(|| new_look(files, change))
        .transpose()?;
    let theme = change
        .touches_theme()
        .then(|| new_theme(files, change))
        .transpose()?;

    let mut entries = history(files);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let last = entries.last().map_or(0, |e| e.id);
    let entry = Entry {
        id: (now.as_millis() as u64).max(last + 1),
        at: now.as_secs(),
        by: by.to_string(),
        summary,
        look: match look {
            Some(_) => Some(Before {
                text: read_text(&files.look)?,
            }),
            None => None,
        },
        theme: match theme {
            Some(_) => Some(Before {
                text: read_text(&files.theme)?,
            }),
            None => None,
        },
        block: None,
    };
    entries.push(entry.clone());
    let drop = entries.len().saturating_sub(HISTORY_MAX);
    entries.drain(..drop);
    save_history(files, &entries)?;

    let written = look
        .map(|doc| write(&files.look, &doc))
        .transpose()
        .and_then(|_| theme.map(|doc| write(&files.theme, &doc)).transpose());
    if let Err(e) = written {
        // put back whatever was written and forget the entry
        if let Some(b) = &entry.look {
            let _ = put_back(&files.look, b);
        }
        if let Some(b) = &entry.theme {
            let _ = put_back(&files.theme, b);
        }
        entries.pop();
        let _ = save_history(files, &entries);
        return Err(e);
    }
    Ok(entry)
}

fn put_back_block(files: &Files, b: &BlockBefore) -> Result<()> {
    if !crate::valid_block_id(&b.id) {
        bail!("bad block id in the history: {:?}", b.id);
    }
    let dir = files.blocks.join(&b.id);
    if b.slint.is_none() && b.spec.is_none() {
        return match std::fs::remove_dir_all(&dir) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("remove {}", dir.display())),
        };
    }
    put_back(
        &dir.join(BLOCK_SLINT),
        &Before {
            text: b.slint.clone(),
        },
    )?;
    put_back(
        &dir.join(BLOCK_SPEC),
        &Before {
            text: b.spec.clone(),
        },
    )?;
    // only for a widget that was removed: an update that is undone keeps the new
    // origin, so the old version counts as the user's and stays
    let origin = dir.join(BLOCK_ORIGIN);
    match &b.origin {
        Some(t) if !origin.exists() => write_atomic(&origin, t),
        _ => Ok(()),
    }
}

/// record `look.json` and block `id` as they are, run `write` (which changes
/// them), and keep the entry; if `write` fails, put everything back
pub fn apply_block(
    files: &Files,
    id: &str,
    by: &str,
    summary: &str,
    write: impl FnOnce() -> Result<()>,
) -> Result<Entry> {
    if !crate::valid_block_id(id) {
        bail!("block id {id:?}: lowercase letters, digits and dashes, up to 32");
    }
    let summary = summary_line(summary)?;
    let dir = files.blocks.join(id);
    let block = BlockBefore {
        id: id.to_string(),
        slint: read_text(&dir.join(BLOCK_SLINT))?,
        spec: read_text(&dir.join(BLOCK_SPEC))?,
        origin: read_text(&dir.join(BLOCK_ORIGIN))?,
    };
    let mut entries = history(files);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let last = entries.last().map_or(0, |e| e.id);
    let entry = Entry {
        id: (now.as_millis() as u64).max(last + 1),
        at: now.as_secs(),
        by: by.to_string(),
        summary,
        look: Some(Before {
            text: read_text(&files.look)?,
        }),
        theme: None,
        block: Some(block),
    };
    entries.push(entry.clone());
    let drop = entries.len().saturating_sub(HISTORY_MAX);
    entries.drain(..drop);
    save_history(files, &entries)?;
    if let Err(e) = write() {
        if let Some(b) = &entry.look {
            let _ = put_back(&files.look, b);
        }
        if let Some(b) = &entry.block {
            let _ = put_back_block(files, b);
        }
        entries.pop();
        let _ = save_history(files, &entries);
        return Err(e);
    }
    Ok(entry)
}

/// put the files back as they were before entry `id`; it and every later entry are dropped
pub fn restore(files: &Files, id: u64) -> Result<Entry> {
    let mut entries = history(files);
    let at = entries
        .iter()
        .position(|e| e.id == id)
        .ok_or_else(|| anyhow!("that change is no longer in the history"))?;
    // newest first, so each file ends up as it was before the oldest dropped change
    for e in entries[at..].iter().rev() {
        if let Some(b) = &e.look {
            put_back(&files.look, b)?;
        }
        if let Some(b) = &e.theme {
            put_back(&files.theme, b)?;
        }
        if let Some(b) = &e.block {
            put_back_block(files, b)?;
        }
    }
    let entry = entries[at].clone();
    entries.truncate(at);
    save_history(files, &entries)?;
    Ok(entry)
}

/// undo the newest change; `None` when there is nothing to undo
pub fn undo_last(files: &Files) -> Result<Option<Entry>> {
    match history(files).last() {
        Some(e) => restore(files, e.id).map(Some),
        None => Ok(None),
    }
}

/// how long ago, for a history row: `just now`, `5 min ago`, `3 h ago`, `2 d ago`
pub fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("vynkor");
        let f = Files::new(base.join("look.json"), base.join("theme.json"));
        (d, f)
    }

    fn json(p: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    fn set(pairs: &[(&str, &str)]) -> Change {
        Change {
            set: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Change::default()
        }
    }

    #[test]
    fn block_change_records_and_undo_removes_new_block() {
        let (_d, f) = tmp();
        assert_eq!(f.blocks, f.look.with_file_name("blocks"));
        let dir = f.blocks.join("w");
        let e = apply_block(&f, "w", "assistant", "Added block W", || {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("block.slint"), "v1")?;
            std::fs::write(dir.join("block.json"), "{}")?;
            crate::look_edit::set(&f.look, "home.cards", "block:w,reply")?;
            Ok(())
        })
        .unwrap();
        let b = e.block.clone().unwrap();
        assert_eq!(
            (b.id.as_str(), b.slint.as_deref(), b.spec.as_deref()),
            ("w", None, None)
        );
        assert!(e.look.is_some());
        undo_last(&f).unwrap().unwrap();
        assert!(!dir.exists(), "new block gone after undo");
        assert!(!f.look.exists(), "look.json back to missing");
    }

    #[test]
    fn block_replace_undo_restores_old_files() {
        let (_d, f) = tmp();
        let dir = f.blocks.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("block.slint"), "v1").unwrap();
        std::fs::write(dir.join("block.json"), "{\"v\":1}").unwrap();
        apply_block(&f, "w", "assistant", "Changed W", || {
            std::fs::write(dir.join("block.slint"), "v2")?;
            Ok(())
        })
        .unwrap();
        undo_last(&f).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("block.slint")).unwrap(),
            "v1"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("block.json")).unwrap(),
            "{\"v\":1}"
        );
    }

    #[test]
    fn block_change_that_fails_puts_back_and_forgets() {
        let (_d, f) = tmp();
        let dir = f.blocks.join("w");
        let r = apply_block(&f, "w", "assistant", "Broken", || {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("block.slint"), "half")?;
            anyhow::bail!("disk full")
        });
        assert!(r.is_err());
        assert!(!dir.exists());
        assert!(history(&f).is_empty());
    }

    #[test]
    fn block_change_rejects_bad_id() {
        let (_d, f) = tmp();
        assert!(apply_block(&f, "../x", "assistant", "x", || Ok(())).is_err());
    }

    #[test]
    fn old_history_without_block_still_loads() {
        let (_d, f) = tmp();
        std::fs::create_dir_all(f.history.parent().unwrap()).unwrap();
        std::fs::write(
            &f.history,
            r#"[{"id":1,"at":1,"by":"assistant","summary":"x","look":{"text":null}}]"#,
        )
        .unwrap();
        let h = history(&f);
        assert_eq!(h.len(), 1);
        assert!(h[0].block.is_none());
    }

    #[test]
    fn apply_writes_and_records_then_undo_puts_back() {
        let (_d, f) = tmp();
        crate::look_edit::set(&f.look, "orb", "sphere").unwrap();
        let before = std::fs::read_to_string(&f.look).unwrap();
        let e = apply(
            &f,
            &set(&[("text_scale", "1.2"), ("nav", "dock")]),
            "assistant",
            "Bigger text",
        )
        .unwrap();
        assert_eq!(e.summary, "Bigger text");
        assert!(e.theme.is_none(), "theme untouched");
        let v = json(&f.look);
        assert_eq!(
            (v["text_scale"].clone(), v["nav"].clone(), v["orb"].clone()),
            (json!(1.2), json!("dock"), json!("sphere"))
        );
        assert_eq!(history(&f).len(), 1);
        let undone = undo_last(&f).unwrap().unwrap();
        assert_eq!(undone.id, e.id);
        assert_eq!(std::fs::read_to_string(&f.look).unwrap(), before);
        assert!(history(&f).is_empty());
        assert!(undo_last(&f).unwrap().is_none());
    }

    #[test]
    fn undo_removes_a_file_that_was_not_there() {
        let (_d, f) = tmp();
        let c = Change {
            mode: Some("dark".into()),
            accent: Some("#3366cc".into()),
            ..set(&[("density", "comfy")])
        };
        apply(&f, &c, "assistant", "Dark and blue").unwrap();
        assert_eq!(json(&f.theme), json!({"mode": "dark", "seed": "#3366CC"}));
        assert_eq!(json(&f.look)["density"], "comfy");
        undo_last(&f).unwrap();
        assert!(!f.look.exists() && !f.theme.exists());
    }

    #[test]
    fn a_bad_value_writes_nothing() {
        let (_d, f) = tmp();
        let bad = [
            set(&[("text_scale", "1.1"), ("nav", "sideways")]),
            Change {
                mode: Some("dim".into()),
                ..set(&[("orb", "sphere")])
            },
            Change {
                accent: Some("blue".into()),
                ..Change::default()
            },
            Change {
                preset: Some("day".into()),
                ..Change::default()
            },
            Change::default(),
        ];
        for c in &bad {
            assert!(apply(&f, c, "assistant", "x").is_err(), "{c:?}");
        }
        assert!(apply(&f, &set(&[("orb", "sphere")]), "assistant", "  \n ").is_err());
        assert!(!f.look.exists() && !f.theme.exists() && !f.history.exists());
    }

    #[test]
    fn preset_then_keys() {
        let (_d, f) = tmp();
        crate::look_edit::set(&f.look, "radius", "1.5").unwrap();
        let c = Change {
            preset: Some("night".into()),
            ..set(&[("orb", "cookie")])
        };
        apply(&f, &c, "assistant", "Night look").unwrap();
        assert_eq!(json(&f.look), json!({"preset": "night", "orb": "cookie"}));
    }

    #[test]
    fn restore_an_older_change_drops_it_and_later_ones() {
        let (_d, f) = tmp();
        let a = apply(&f, &set(&[("nav", "rail")]), "assistant", "Rail").unwrap();
        apply(
            &f,
            &Change {
                mode: Some("light".into()),
                ..Change::default()
            },
            "assistant",
            "Light",
        )
        .unwrap();
        apply(&f, &set(&[("nav", "dock")]), "assistant", "Dock").unwrap();
        restore(&f, a.id).unwrap();
        assert!(!f.look.exists() && !f.theme.exists());
        assert!(history(&f).is_empty());
        assert!(restore(&f, a.id).is_err());
    }

    #[test]
    fn history_is_capped_and_ids_increase() {
        let (_d, f) = tmp();
        for i in 0..HISTORY_MAX + 3 {
            let nav = ["rail", "dock"][i % 2];
            apply(&f, &set(&[("nav", nav)]), "assistant", &format!("n{i}")).unwrap();
        }
        let h = history(&f);
        assert_eq!(h.len(), HISTORY_MAX);
        assert_eq!(h[0].summary, "n3");
        assert!(h.windows(2).all(|w| w[0].id < w[1].id));
    }

    #[test]
    fn ago_steps() {
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(125), "2 min ago");
        assert_eq!(ago(7200), "2 h ago");
        assert_eq!(ago(200_000), "2 d ago");
    }

    #[test]
    fn summary_is_one_line_and_cut() {
        assert_eq!(summary_line(" Bigger\n text ").unwrap(), "Bigger text");
        let long = "a".repeat(SUMMARY_MAX + 10);
        let s = summary_line(&long).unwrap();
        assert_eq!(s.chars().count(), SUMMARY_MAX + 1);
        assert!(s.ends_with('…'));
        assert!(summary_line("я".repeat(100).as_str()).is_ok());
    }
}
