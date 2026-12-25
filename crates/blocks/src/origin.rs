//! Which ready-made widget a widget on home was copied from. The copy belongs to the user:
//! as long as nobody changed it, it follows the new versions of its original; a changed
//! one is left alone and only offered the new version.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use theme::look_change::{Entry, Files, BLOCK_ORIGIN, BLOCK_SLINT, BLOCK_SPEC};

use crate::lang;
use crate::presets::{Catalog, Preset};
use crate::spec::{parse_spec, valid_id};
use crate::store::{self, Uploads};

/// `origin.json` in the widget's folder
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub name: String,
    pub version: u32,
    /// of the two files as they were copied
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub origin: Origin,
    /// the user or the assistant changed the copy
    pub changed: bool,
    /// the version it could be replaced with
    pub newer: Option<u32>,
}

/// every published version of the built-in widgets, name → version → fingerprint: a copy
/// from before `origin.json` is recognized by it
const HISTORY: &str = include_str!("../presets/history.json");

pub fn fingerprint(slint: &str, spec: &str) -> String {
    let mut h = Sha256::new();
    h.update(slint.as_bytes());
    h.update([0]);
    h.update(spec.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn on_disk(files: &Files, id: &str) -> Option<String> {
    let dir = files.blocks.join(id);
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).ok();
    Some(fingerprint(&read(BLOCK_SLINT)?, &read(BLOCK_SPEC)?))
}

fn old_copy(sha256: &str) -> Option<Origin> {
    type History = std::collections::BTreeMap<String, std::collections::BTreeMap<u32, String>>;
    let all: History = serde_json::from_str(HISTORY).ok()?;
    all.into_iter().find_map(|(name, versions)| {
        let (version, _) = versions.into_iter().find(|(_, h)| h == sha256)?;
        Some(Origin {
            name,
            version,
            sha256: sha256.to_string(),
        })
    })
}

/// None: the widget was made here, not copied
pub fn status(files: &Files, catalog: &Catalog, id: &str) -> Option<Status> {
    if !valid_id(id) {
        return None;
    }
    let now = on_disk(files, id)?;
    let origin = std::fs::read(files.blocks.join(id).join(BLOCK_ORIGIN))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .or_else(|| old_copy(&now))?;
    let latest = catalog.get(&origin.name).map(|p| p.version);
    Some(Status {
        changed: origin.sha256 != now,
        newer: latest.filter(|v| *v > origin.version),
        origin,
    })
}

fn write(files: &Files, id: &str, o: &Origin) -> Result<(), String> {
    let text = serde_json::to_string_pretty(o).map_err(|e| e.to_string())?;
    let path = files.blocks.join(id).join(BLOCK_ORIGIN);
    theme::look_edit::write_atomic(&path, &format!("{text}\n")).map_err(|e| format!("{e:#}"))
}

/// what is on disk now is an unchanged copy of `p`
fn stamp(files: &Files, id: &str, p: &Preset) -> Result<(), String> {
    let origin = Origin {
        name: p.name.clone(),
        version: p.version,
        sha256: on_disk(files, id).ok_or_else(|| format!("no block {id:?}"))?,
    };
    write(files, id, &origin)
}

/// put a copy of `p` on home as `id`; `image` is the user's picture for one that shows it
pub fn install(
    files: &Files,
    p: &Preset,
    id: &str,
    position: Option<usize>,
    image: Option<&std::path::Path>,
    by: &str,
    summary: &str,
) -> Result<Entry, String> {
    let name = &p.name;
    let (spec, uploads) = match (p.needs_image, image) {
        (true, None) => {
            return Err(format!(
                "preset {name:?} shows a picture: give \"image\", an absolute path"
            ))
        }
        (true, Some(path)) => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .filter(|e| crate::IMAGE_TYPES.contains(&e.as_str()))
                .ok_or_else(|| {
                    format!("image {}: use a png, jpg or svg picture", path.display())
                })?;
            if !path.is_absolute() {
                return Err(format!("image {}: give an absolute path", path.display()));
            }
            let file = format!("{name}.{ext}");
            let data = store::ImageData::Path(path.to_path_buf());
            (p.spec_with_image(&file), Uploads::from([(file, data)]))
        }
        (false, _) => (p.spec.clone(), Uploads::new()),
    };
    let e = store::put_with(files, id, &p.slint, &spec, &uploads, position, by, summary)?;
    stamp(files, id, p)?;
    Ok(e)
}

/// replace the copy `id` with its original in the newest version; also the way back
/// from the user's changes
pub fn update(files: &Files, catalog: &Catalog, id: &str, by: &str) -> Result<Entry, String> {
    let s = status(files, catalog, id)
        .ok_or_else(|| format!("widget {id:?} is not a copy of a ready-made one"))?;
    let p = catalog
        .get(&s.origin.name)
        .filter(|_| s.newer.is_some() || s.changed)
        .ok_or_else(|| format!("widget {id:?} is the original already"))?;
    let spec = if p.needs_image {
        // the picture is the user's
        let old = store::get(files, id)?.spec.images;
        let file = old.values().next().ok_or("the widget lost its picture")?;
        p.spec_with_image(file)
    } else {
        p.spec.clone()
    };
    let title = parse_spec(&spec)?.title;
    let done = match s.newer {
        Some(_) => lang::current().pick("Widget “{}” updated", "Виджет «{}» обновлён"),
        None => lang::current().pick(
            "Widget “{}” is the original again",
            "Виджет «{}» снова как в оригинале",
        ),
    };
    let summary = done.replace("{}", &title);
    let e = store::put(files, id, &p.slint, &spec, None, by, &summary)?;
    stamp(files, id, p)?;
    Ok(e)
}

/// the user's own version stays: the newest one is not offered any more
pub fn keep(files: &Files, catalog: &Catalog, id: &str) -> Result<(), String> {
    let s = status(files, catalog, id)
        .ok_or_else(|| format!("widget {id:?} is not a copy of a ready-made one"))?;
    let Some(version) = s.newer else {
        return Ok(());
    };
    // an unchanged copy that is to stay as it is counts as changed from now on
    let sha256 = if s.changed {
        s.origin.sha256
    } else {
        String::new()
    };
    let origin = Origin {
        version,
        sha256,
        ..s.origin
    };
    write(files, id, &origin)
}

/// every copy nobody changed goes to the newest version of its original
pub fn update_unchanged(files: &Files, catalog: &Catalog) -> Vec<Result<Entry, String>> {
    store::list(files)
        .into_iter()
        .map(|b| match b {
            Ok(b) => b.id,
            Err((id, _)) => id,
        })
        .filter(|id| status(files, catalog, id).is_some_and(|s| !s.changed && s.newer.is_some()))
        .map(|id| update(files, catalog, &id, "vynkor").map_err(|e| format!("{id}: {e}")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme::look_change::undo_last;

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("vynkor");
        let f = Files::new(base.join("look.json"), base.join("theme.json"));
        (d, f)
    }

    /// the catalog with `name` one version on, its code changed
    fn next(name: &str) -> Catalog {
        let mut c = Catalog::builtin();
        let p = c.0.iter_mut().find(|p| p.name == name).unwrap();
        p.version += 1;
        p.slint.push_str("\n// next\n");
        c
    }

    fn add(f: &Files, name: &str) {
        let c = Catalog::builtin();
        install(f, c.get(name).unwrap(), name, None, None, "you", "Added").unwrap();
    }

    fn slint(f: &Files, id: &str) -> String {
        std::fs::read_to_string(f.blocks.join(id).join(BLOCK_SLINT)).unwrap()
    }

    #[test]
    fn an_unchanged_copy_follows_its_original() {
        let (_d, f) = tmp();
        add(&f, "clock");
        let c = next("clock");
        assert!(update_unchanged(&f, &Catalog::builtin()).is_empty());
        assert_eq!(update_unchanged(&f, &c).len(), 1);
        assert!(slint(&f, "clock").ends_with("// next\n"));
        assert!(update_unchanged(&f, &c).is_empty());
        // undone: the old one is back and stays
        undo_last(&f).unwrap().unwrap();
        assert!(!slint(&f, "clock").ends_with("// next\n"));
        assert!(update_unchanged(&f, &c).is_empty());
        assert!(status(&f, &c, "clock").unwrap().changed);
    }

    #[test]
    fn a_changed_copy_goes_back_to_its_original() {
        let (_d, f) = tmp();
        add(&f, "clock");
        let c = Catalog::builtin();
        let own = slint(&f, "clock") + "\n// mine\n";
        let spec = std::fs::read_to_string(f.blocks.join("clock").join(BLOCK_SPEC)).unwrap();
        store::put(&f, "clock", &own, &spec, None, "you", "Mine").unwrap();
        assert!(status(&f, &c, "clock").unwrap().changed);
        update(&f, &c, "clock", "assistant").unwrap();
        assert!(!status(&f, &c, "clock").unwrap().changed);
        assert!(!slint(&f, "clock").contains("// mine"));
        assert!(update(&f, &c, "clock", "assistant").is_err());
        undo_last(&f).unwrap().unwrap();
        assert!(slint(&f, "clock").contains("// mine"));
    }

    #[test]
    fn a_changed_copy_is_only_offered_the_new_version() {
        let (_d, f) = tmp();
        add(&f, "clock");
        let mine = format!("{}\n// mine\n", slint(&f, "clock"));
        store::put(
            &f,
            "clock",
            &mine,
            "{\"title\":\"Mine\"}",
            None,
            "assistant",
            "x",
        )
        .unwrap();
        let c = next("clock");
        assert!(update_unchanged(&f, &c).is_empty());
        let s = status(&f, &c, "clock").unwrap();
        assert!(s.changed && s.newer.is_some());
        keep(&f, &c, "clock").unwrap();
        let s = status(&f, &c, "clock").unwrap();
        assert!(s.changed && s.newer.is_none());
        assert_eq!(slint(&f, "clock"), mine);
        // the original is still there for the asking
        update(&f, &c, "clock", "you").unwrap();
        assert!(!status(&f, &c, "clock").unwrap().changed);
    }

    #[test]
    fn a_new_version_keeps_the_users_picture() {
        let (d, f) = tmp();
        let pic = d.path().join("me.svg");
        std::fs::write(&pic, "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        let c = Catalog::builtin();
        let photo = c.get("photo").unwrap();
        install(&f, photo, "photo", None, Some(&pic), "you", "Added").unwrap();
        let before = store::get(&f, "photo").unwrap().spec.images;
        assert_eq!(update_unchanged(&f, &next("photo")).len(), 1);
        assert_eq!(store::get(&f, "photo").unwrap().spec.images, before);
    }

    #[test]
    fn an_own_widget_has_no_original() {
        let (_d, f) = tmp();
        let c = Catalog::builtin();
        let code = &c.get("clock").unwrap().slint;
        store::put(
            &f,
            "mine",
            &format!("{code}\n"),
            "{\"title\":\"Mine\"}",
            None,
            "x",
            "x",
        )
        .unwrap();
        assert_eq!(status(&f, &c, "mine"), None);
    }

    #[test]
    fn a_removed_copy_comes_back_with_its_origin() {
        let (_d, f) = tmp();
        add(&f, "clock");
        store::remove(&f, "clock", "you", "Removed").unwrap();
        undo_last(&f).unwrap().unwrap();
        let s = status(&f, &Catalog::builtin(), "clock").unwrap();
        assert!(!s.changed && s.newer.is_none());
    }

    /// a changed widget needs a new version, or the copies people have stay behind:
    /// raise `version` in widget.json and add the line this prints to history.json
    #[test]
    fn every_version_is_in_the_history() {
        let all: serde_json::Value = serde_json::from_str(HISTORY).unwrap();
        for p in crate::builtin() {
            let print = fingerprint(&p.slint, &p.spec);
            let versions = all[&p.name].as_object().unwrap();
            let last = versions.keys().filter_map(|k| k.parse::<u32>().ok()).max();
            assert_eq!(last, Some(p.version), "{}", p.name);
            assert_eq!(
                versions[&p.version.to_string()],
                print,
                "{} version {}",
                p.name,
                p.version
            );
        }
    }
}
