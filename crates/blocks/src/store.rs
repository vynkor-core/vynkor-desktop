//! blocks on disk: `<blocks>/<id>/block.slint` and `block.json`, every change
//! recorded in the look history so it can be undone

use theme::look_change::{apply_block, Entry, Files, BLOCK_SLINT, BLOCK_SPEC};
use theme::{Card, Look, LookState};

use crate::check::{compile, guard};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::spec::{parse_spec, valid_id, valid_image_file, BlockSpec, MAX_BLOCKS};

/// the largest picture a block may carry
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// a picture handed to `put_with`: a file to copy in, or its bytes
#[derive(Debug, Clone)]
pub enum ImageData {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

/// file name in block.json → the picture
pub type Uploads = BTreeMap<String, ImageData>;

/// where block pictures live: one shared store, files named by content, so
/// the look history can bring back an older picture without keeping a copy
pub fn images_dir(files: &Files) -> PathBuf {
    files.blocks.join(".images")
}

/// the stored picture a block.json names
pub fn image_path(files: &Files, stored: &str) -> PathBuf {
    images_dir(files).join(stored)
}

fn kind_matches(ext: &str, data: &[u8]) -> bool {
    match ext {
        "png" => data.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => data.starts_with(&[0xFF, 0xD8, 0xFF]),
        "svg" => {
            let head = String::from_utf8_lossy(&data[..data.len().min(2048)]).to_lowercase();
            head.contains("<svg")
        }
        _ => false,
    }
}

/// check one upload and put it in the store; gives the stored name
fn store_image(files: &Files, name: &str, data: &ImageData) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
    let bytes = match data {
        ImageData::Bytes(b) => b.clone(),
        ImageData::Path(p) => {
            let len = std::fs::metadata(p)
                .map_err(|e| format!("picture {}: {e}", p.display()))?
                .len();
            if len as usize > MAX_IMAGE_BYTES {
                return Err(format!(
                    "picture {name}: larger than {} MB",
                    MAX_IMAGE_BYTES >> 20
                ));
            }
            std::fs::read(p).map_err(|e| format!("picture {}: {e}", p.display()))?
        }
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "picture {name}: larger than {} MB",
            MAX_IMAGE_BYTES >> 20
        ));
    }
    if !kind_matches(ext, &bytes) {
        return Err(format!("picture {name}: the data is not a {ext} picture"));
    }
    let hash = Sha256::digest(&bytes);
    let hex: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let ext = if ext == "jpeg" { "jpg" } else { ext };
    let stored = format!("{hex}.{ext}");
    let path = image_path(files, &stored);
    if !path.exists() {
        std::fs::create_dir_all(images_dir(files)).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes)
            .and_then(|_| std::fs::rename(&tmp, &path))
            .map_err(|e| format!("picture {name}: {e}"))?;
    }
    Ok(stored)
}

/// put the uploads in the store and point block.json's images at them;
/// every image must then name a stored picture
fn resolve_images(files: &Files, spec_json: &str, uploads: &Uploads) -> Result<String, String> {
    let mut v: serde_json::Value =
        serde_json::from_str(spec_json).map_err(|e| format!("block.json: {e}"))?;
    let Some(images) = v.get_mut("images").and_then(|i| i.as_object_mut()) else {
        if let Some(n) = uploads.keys().next() {
            return Err(format!(
                "files has {n:?}, but block.json has no images naming it"
            ));
        }
        return Ok(spec_json.to_string());
    };
    let named: BTreeSet<&str> = images.values().filter_map(|f| f.as_str()).collect();
    if let Some(n) = uploads.keys().find(|k| !named.contains(k.as_str())) {
        return Err(format!(
            "files has {n:?}, but no image in block.json names it"
        ));
    }
    let mut changed = false;
    for (name, file) in images.iter_mut() {
        let Some(f) = file.as_str().map(str::to_string) else {
            continue; // parse_spec gives the error
        };
        if let Some(data) = uploads.get(&f) {
            if !valid_image_file(&f) {
                continue;
            }
            *file = store_image(files, &f, data)?.into();
            changed = true;
        } else if !valid_image_file(&f) || !image_path(files, &f).is_file() {
            return Err(format!(
                "image {name:?}: no picture {f:?}; pass it in files ({{\"{f}\": {{\"path\": \"/abs/path\"}}}} or {{\"base64\": ...}})"
            ));
        }
    }
    if !changed {
        return Ok(spec_json.to_string());
    }
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}

/// delete stored pictures no block and no history entry names
pub fn sweep_images(files: &Files) {
    let Ok(rd) = std::fs::read_dir(images_dir(files)) else {
        return;
    };
    let mut keep = BTreeSet::new();
    let mut note = |spec: &str| {
        if let Ok(s) = parse_spec(spec) {
            keep.extend(s.images.into_values());
        }
    };
    for id in ids(files) {
        if let Ok(t) = std::fs::read_to_string(files.blocks.join(&id).join(BLOCK_SPEC)) {
            note(&t);
        }
    }
    for e in theme::look_change::history(files) {
        if let Some(t) = e.block.and_then(|b| b.spec) {
            note(&t);
        }
    }
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !keep.contains(&name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[derive(Debug, Clone)]
pub struct Block {
    pub id: String,
    pub spec: BlockSpec,
    pub slint: String,
}

fn load(files: &Files, id: &str) -> Result<Block, String> {
    let dir = files.blocks.join(id);
    let read =
        |name: &str| std::fs::read_to_string(dir.join(name)).map_err(|e| format!("{name}: {e}"));
    let slint = read(BLOCK_SLINT)?;
    let spec = parse_spec(&read(BLOCK_SPEC)?)?;
    guard(&slint)?;
    Ok(Block {
        id: id.to_string(),
        spec,
        slint,
    })
}

fn ids(files: &Files) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(&files.blocks) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|id| valid_id(id))
        .collect();
    ids.sort();
    ids
}

/// every block on disk, by id; a block that breaks the rules is `Err((id, why))`.
/// Only the rules are checked here, the UI compiles.
pub fn list(files: &Files) -> Vec<Result<Block, (String, String)>> {
    ids(files)
        .into_iter()
        .map(|id| load(files, &id).map_err(|why| (id, why)))
        .collect()
}

/// one block, as `list` reads it
pub fn get(files: &Files, id: &str) -> Result<Block, String> {
    if !valid_id(id) || !files.blocks.join(id).is_dir() {
        return Err(format!("no block {id:?}"));
    }
    load(files, id)
}

fn current_cards(files: &Files) -> Vec<Card> {
    let file = match theme::read_look(&files.look) {
        LookState::Valid(f) => Some(f),
        _ => None,
    };
    Look::resolve(file.as_ref()).cards
}

fn write_cards(files: &Files, cards: &[Card]) -> anyhow::Result<()> {
    let spelled: Vec<_> = cards.iter().map(|c| c.as_str()).collect();
    theme::look_edit::set(&files.look, "home.cards", &spelled.join(","))
}

/// check, compile, record and write a block; the card `block:<id>` goes to
/// `position` in «Today» (0 when absent) unless it is already there
pub fn put(
    files: &Files,
    id: &str,
    slint: &str,
    spec_json: &str,
    position: Option<usize>,
    by: &str,
    summary: &str,
) -> Result<Entry, String> {
    put_with(
        files,
        id,
        slint,
        spec_json,
        &Uploads::new(),
        position,
        by,
        summary,
    )
}

/// [`put`] with pictures: `uploads` maps the file names block.json's images
/// use to the pictures; they go to the store and block.json names them there
#[allow(clippy::too_many_arguments)]
pub fn put_with(
    files: &Files,
    id: &str,
    slint: &str,
    spec_json: &str,
    uploads: &Uploads,
    position: Option<usize>,
    by: &str,
    summary: &str,
) -> Result<Entry, String> {
    if !valid_id(id) {
        return Err(format!(
            "block id {id:?}: lowercase letters, digits and dashes, up to 32"
        ));
    }
    parse_spec(spec_json)?;
    let resolved = resolve_images(files, spec_json, uploads)?;
    let spec_json = resolved.as_str();
    let spec = parse_spec(spec_json)?;
    compile(slint, &spec)?;
    let existing = ids(files);
    if !existing.iter().any(|i| i == id) && existing.len() >= MAX_BLOCKS {
        return Err(format!(
            "there are already {MAX_BLOCKS} blocks; remove one or change an existing one"
        ));
    }
    let dir = files.blocks.join(id);
    apply_block(files, id, by, summary, || {
        std::fs::create_dir_all(&dir)?;
        theme::look_edit::write_atomic(&dir.join(BLOCK_SLINT), slint)?;
        theme::look_edit::write_atomic(&dir.join(BLOCK_SPEC), spec_json)?;
        let mut cards = current_cards(files);
        let card = Card::Block(id.to_string());
        if !cards.contains(&card) {
            let at = position.unwrap_or(0).min(cards.len());
            cards.insert(at, card);
            write_cards(files, &cards)?;
        }
        Ok(())
    })
    .map_err(|e| format!("{e:#}"))
    .inspect(|_| sweep_images(files))
}

/// take a block off home and off the disk
pub fn remove(files: &Files, id: &str, by: &str, summary: &str) -> Result<Entry, String> {
    if !valid_id(id) || !files.blocks.join(id).is_dir() {
        return Err(format!("no block {id:?}"));
    }
    let dir = files.blocks.join(id);
    apply_block(files, id, by, summary, || {
        std::fs::remove_dir_all(&dir)?;
        let card = Card::Block(id.to_string());
        let mut cards = current_cards(files);
        if cards.contains(&card) {
            cards.retain(|c| *c != card);
            write_cards(files, &cards)?;
        }
        Ok(())
    })
    .map_err(|e| format!("{e:#}"))
    .inspect(|_| sweep_images(files))
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme::look_change::{history, undo_last, Files};

    const SPEC: &str = r#"{"title":"Clock"}"#;
    const CODE: &str = r#"import { Big } from "vynkor";
export component Block inherits Rectangle {
    in property <string> now-time;
    Big { text: now-time; }
}"#;

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("vynkor");
        let f = Files::new(base.join("look.json"), base.join("theme.json"));
        (d, f)
    }

    fn cards(f: &Files) -> Vec<String> {
        let state = theme::read_look(&f.look);
        let file = match state {
            theme::LookState::Valid(l) => Some(l),
            _ => None,
        };
        theme::Look::resolve(file.as_ref())
            .cards
            .iter()
            .map(|c| c.as_str().into_owned())
            .collect()
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000IHDRrest-of-a-tiny-picture";
    const PIC_SPEC: &str = r#"{"title":"Photo","images":{"photo":"cat.png"}}"#;
    const PIC_CODE: &str = r#"import { Picture } from "vynkor";
export component Block inherits Rectangle {
    in property <image> photo;
    Picture { source: photo; }
}"#;

    fn uploads(name: &str, data: &[u8]) -> Uploads {
        [(name.to_string(), ImageData::Bytes(data.to_vec()))]
            .into_iter()
            .collect()
    }

    #[test]
    fn pictures_go_to_the_store_by_content() {
        let (_d, f) = tmp();
        put_with(
            &f,
            "p",
            PIC_CODE,
            PIC_SPEC,
            &uploads("cat.png", PNG),
            None,
            "assistant",
            "Photo",
        )
        .unwrap();
        let b = get(&f, "p").unwrap();
        let stored = b.spec.images["photo"].clone();
        assert_ne!(stored, "cat.png");
        assert!(stored.ends_with(".png") && stored.len() == 20, "{stored}");
        assert_eq!(std::fs::read(image_path(&f, &stored)).unwrap(), PNG);
        // the same spec again, now naming the stored file, needs no upload
        let spec = format!(r#"{{"title":"Photo","images":{{"photo":"{stored}"}}}}"#);
        put(&f, "p", PIC_CODE, &spec, None, "assistant", "Again").unwrap();
        // a picture from a path is copied in
        let src = f.blocks.parent().unwrap().join("dog.png");
        std::fs::write(&src, PNG).unwrap();
        let up: Uploads = [("cat.png".to_string(), ImageData::Path(src))]
            .into_iter()
            .collect();
        put_with(&f, "q", PIC_CODE, PIC_SPEC, &up, None, "assistant", "Copy").unwrap();
        assert_eq!(get(&f, "q").unwrap().spec.images["photo"], stored);
    }

    #[test]
    fn pictures_must_be_given_and_real() {
        let (_d, f) = tmp();
        let e = put(&f, "p", PIC_CODE, PIC_SPEC, None, "assistant", "x").unwrap_err();
        assert!(e.contains("cat.png") && e.contains("files"), "{e}");
        let e = put_with(
            &f,
            "p",
            PIC_CODE,
            PIC_SPEC,
            &uploads("cat.png", b"GIF89a..."),
            None,
            "assistant",
            "x",
        )
        .unwrap_err();
        assert!(e.contains("not a png"), "{e}");
        let big = [PNG, &vec![0u8; MAX_IMAGE_BYTES]].concat();
        let e = put_with(
            &f,
            "p",
            PIC_CODE,
            PIC_SPEC,
            &uploads("cat.png", &big),
            None,
            "assistant",
            "x",
        )
        .unwrap_err();
        assert!(e.contains("MB"), "{e}");
        let e = put_with(
            &f,
            "p",
            PIC_CODE,
            PIC_SPEC,
            &uploads("dog.png", PNG),
            None,
            "assistant",
            "x",
        )
        .unwrap_err();
        assert!(e.contains("dog.png"), "{e}");
        assert!(!f.blocks.join("p").exists());
    }

    #[test]
    fn unused_pictures_are_swept_but_history_keeps_its_own() {
        let (_d, f) = tmp();
        put_with(
            &f,
            "p",
            PIC_CODE,
            PIC_SPEC,
            &uploads("cat.png", PNG),
            None,
            "assistant",
            "Photo",
        )
        .unwrap();
        let first = get(&f, "p").unwrap().spec.images["photo"].clone();
        let other = [PNG, b"-2"].concat();
        put_with(
            &f,
            "p",
            PIC_CODE,
            PIC_SPEC,
            &uploads("cat.png", &other),
            None,
            "assistant",
            "New",
        )
        .unwrap();
        // the old picture is still named by the history entry, so undo works
        assert!(image_path(&f, &first).exists());
        theme::look_change::undo_last(&f).unwrap();
        assert_eq!(get(&f, "p").unwrap().spec.images["photo"], first);
        // a stray file nobody names goes on the next change
        let stray = image_path(&f, "0123456789abcdef.png");
        std::fs::write(&stray, PNG).unwrap();
        remove(&f, "p", "you", "Removed").unwrap();
        assert!(!stray.exists());
        assert!(image_path(&f, &first).exists(), "history still names it");
    }

    #[test]
    fn put_writes_files_and_card() {
        let (_d, f) = tmp();
        let e = put(&f, "w", CODE, SPEC, None, "assistant", "Added a clock").unwrap();
        assert_eq!(e.summary, "Added a clock");
        assert_eq!(
            std::fs::read_to_string(f.blocks.join("w/block.slint")).unwrap(),
            CODE
        );
        assert_eq!(cards(&f)[0], "block:w");
        assert_eq!(cards(&f).len(), 5, "defaults kept after the block");
        put(&f, "v", CODE, SPEC, Some(2), "assistant", "Another").unwrap();
        assert_eq!(cards(&f)[2], "block:v");
        // replacing keeps the place
        put(&f, "w", CODE, SPEC, None, "assistant", "Changed").unwrap();
        assert_eq!(cards(&f)[0], "block:w");
        assert_eq!(cards(&f).iter().filter(|c| *c == "block:w").count(), 1);
    }

    #[test]
    fn put_bad_code_changes_nothing() {
        let (_d, f) = tmp();
        let e = put(
            &f,
            "w",
            "export component Block {",
            SPEC,
            None,
            "assistant",
            "x",
        )
        .unwrap_err();
        assert!(e.contains(':'), "{e}");
        let e = put(
            &f,
            "w",
            CODE,
            r#"{"title":"x","sources":{"m":{"action":"email_list","every":"5m"}}}"#,
            None,
            "assistant",
            "x",
        )
        .unwrap_err();
        assert!(e.contains("email_list"), "{e}");
        assert!(!f.blocks.exists());
        assert!(!f.look.exists());
        assert!(history(&f).is_empty());
        assert!(put(&f, "Bad", CODE, SPEC, None, "assistant", "x").is_err());
    }

    #[test]
    fn undo_put_of_new_block_removes_it() {
        let (_d, f) = tmp();
        put(&f, "w", CODE, SPEC, None, "assistant", "Added").unwrap();
        undo_last(&f).unwrap().unwrap();
        assert!(!f.blocks.join("w").exists());
        assert!(!cards(&f).contains(&"block:w".to_string()));
    }

    #[test]
    fn undo_replace_restores_old_code() {
        let (_d, f) = tmp();
        put(&f, "w", CODE, SPEC, None, "assistant", "v1").unwrap();
        let v2 = CODE.replace("Big {", "Big { color: red;");
        put(&f, "w", &v2, SPEC, None, "assistant", "v2").unwrap();
        undo_last(&f).unwrap();
        assert_eq!(
            std::fs::read_to_string(f.blocks.join("w/block.slint")).unwrap(),
            CODE
        );
    }

    #[test]
    fn remove_then_undo_brings_it_back() {
        let (_d, f) = tmp();
        put(&f, "w", CODE, SPEC, None, "assistant", "Added").unwrap();
        remove(&f, "w", "assistant", "Removed").unwrap();
        assert!(!f.blocks.join("w").exists());
        assert!(!cards(&f).contains(&"block:w".to_string()));
        assert!(remove(&f, "w", "assistant", "again").is_err());
        undo_last(&f).unwrap();
        assert!(f.blocks.join("w/block.json").exists());
        assert_eq!(cards(&f)[0], "block:w");
    }

    #[test]
    fn ninth_block_refused() {
        let (_d, f) = tmp();
        for i in 0..crate::MAX_BLOCKS {
            put(&f, &format!("b{i}"), CODE, SPEC, None, "assistant", "x").unwrap();
        }
        let e = put(&f, "b9", CODE, SPEC, None, "assistant", "x").unwrap_err();
        assert!(e.contains('8'), "{e}");
        // replacing an existing one is fine
        put(&f, "b0", CODE, SPEC, None, "assistant", "x").unwrap();
    }

    #[test]
    fn hand_edited_bad_import_is_listed_broken() {
        let (_d, f) = tmp();
        put(&f, "ok", CODE, SPEC, None, "assistant", "x").unwrap();
        let dir = f.blocks.join("w");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("block.slint"), "import { X } from \"x\";").unwrap();
        std::fs::write(dir.join("block.json"), SPEC).unwrap();
        std::fs::create_dir_all(f.blocks.join("Not-An-Id")).unwrap();
        let all = list(&f);
        assert_eq!(all.len(), 2, "folders with bad names are skipped");
        assert!(matches!(&all[0], Ok(b) if b.id == "ok" && b.spec.title == "Clock"));
        assert!(matches!(&all[1], Err((id, why)) if id == "w" && why.contains("vynkor")));
    }

    #[test]
    fn list_missing_dir_is_empty() {
        let (_d, f) = tmp();
        assert!(list(&f).is_empty());
    }
}
