//! `vynkor-desktop theme set|show`: manage `theme.json`.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use theme::{Origin, Rgb, SystemAppearance};

use theme::look_edit::write_atomic;

/// `theme set --seed`: validated before anything is written
pub fn set_seed(path: &Path, seed: &str) -> Result<()> {
    let seed: Rgb = seed.parse().map_err(|e: String| anyhow!(e))?;
    // keep mode, tokens and anything else already in the file; only the seed changes
    let mut doc = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    doc["seed"] = serde_json::Value::String(seed.to_string());
    write_atomic(path, &format!("{}\n", serde_json::to_string_pretty(&doc)?))
}

/// `theme set --file`: the palette file is validated, then stored as is
pub fn set_file(path: &Path, palette: &Path) -> Result<()> {
    let text =
        std::fs::read_to_string(palette).with_context(|| format!("read {}", palette.display()))?;
    theme::parse_theme(&text).map_err(|e| anyhow!("{}: {e}", palette.display()))?;
    write_atomic(path, &text)
}

/// `theme set --reset`: no file means the system accent or the built-in seed
pub fn reset(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("remove {}", path.display())),
    }
}

/// `theme show`: where the colors come from and the main tokens
pub fn show(path: &Path, sys: &dyn SystemAppearance) -> String {
    let pal = theme::resolve(path, sys);
    let origin = match pal.origin {
        Origin::File => "file",
        Origin::Portal => "portal",
        Origin::Builtin => "builtin",
    };
    let tok = |s: &theme::Scheme, t: &str| s.get(t).map_or_else(|| "-".into(), |c| c.to_string());
    format!(
        "origin: {origin}\nfile: {}\nmode: {}\nlight: primary {} surface {}\ndark: primary {} surface {}",
        path.display(),
        if pal.dark_active { "dark" } else { "light" },
        tok(&pal.light, "primary"),
        tok(&pal.light, "surface"),
        tok(&pal.dark, "primary"),
        tok(&pal.dark, "surface"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme::NoSystem;

    #[test]
    fn set_seed_writes_atomically() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        std::fs::write(&p, "old").unwrap();
        set_seed(&p, "#ff0000").unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["seed"], "#FF0000");
        // no temp file is left behind
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("theme.json")]);
    }

    #[test]
    fn set_seed_keeps_mode_and_tokens() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        std::fs::write(
            &p,
            r##"{"mode":"dark","seed":"#112233","dark":{"primary":"#AABBCC"}}"##,
        )
        .unwrap();
        set_seed(&p, "#00897B").unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["seed"], "#00897B");
        assert_eq!(v["mode"], "dark");
        assert_eq!(v["dark"]["primary"], "#AABBCC");
    }

    #[test]
    fn bad_seed_fails_before_write() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        std::fs::write(&p, "keep").unwrap();
        for bad in ["red", "#12345", "#GGGGGG"] {
            assert!(set_seed(&p, bad).is_err(), "{bad}");
        }
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "keep");
        let fresh = d.path().join("sub/theme.json");
        assert!(set_seed(&fresh, "red").is_err());
        assert!(
            !d.path().join("sub").exists(),
            "no directory for a failed set"
        );
    }

    #[test]
    fn set_file_validates_before_write() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        let good = d.path().join("good.json");
        std::fs::write(&good, r##"{"mode":"dark","dark":{"primary":"#112233"}}"##).unwrap();
        set_file(&p, &good).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("112233"));
        let bad = d.path().join("bad.json");
        std::fs::write(&bad, r#"{"seed":"red"}"#).unwrap();
        assert!(set_file(&p, &bad).is_err());
        assert!(
            std::fs::read_to_string(&p).unwrap().contains("112233"),
            "kept"
        );
        assert!(set_file(&p, &d.path().join("missing.json")).is_err());
    }

    #[test]
    fn reset_removes_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        set_seed(&p, "#FF0000").unwrap();
        assert!(reset(&p).unwrap());
        assert!(!p.exists());
        assert!(!reset(&p).unwrap(), "nothing to remove is fine");
    }

    #[test]
    fn set_creates_config_dir() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/vynkor/theme.json");
        set_seed(&p, "#00FF00").unwrap();
        assert!(p.is_file());
    }

    #[test]
    fn show_names_origin() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        assert!(show(&p, &NoSystem).starts_with("origin: builtin"));
        set_seed(&p, "#FF0000").unwrap();
        let out = show(&p, &NoSystem);
        assert!(out.starts_with("origin: file"), "{out}");
        assert!(out.contains("light: primary #"), "{out}");
    }
}
