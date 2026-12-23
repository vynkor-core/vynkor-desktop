//! `vynkor-desktop look set|preset|show|reset`: manage `look.json` (the edits live in
//! the theme crate, shared with the Settings screen).

pub use theme::look_change::ago;
pub use theme::look_edit::{preset, reset, set, show, KEYS};

/// `look history`: one line per change, newest first
pub fn history_text(files: &theme::look_change::Files) -> String {
    let h = theme::look_change::history(files);
    if h.is_empty() {
        return "no look changes by the assistant\n".into();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    h.iter()
        .rev()
        .map(|e| format!("{}  {}\n", ago(now.saturating_sub(e.at)), e.summary))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_text_newest_first() {
        let d = tempfile::tempdir().unwrap();
        let f =
            theme::look_change::Files::new(d.path().join("look.json"), d.path().join("theme.json"));
        assert!(history_text(&f).contains("no look changes"));
        let set = |v: &str| theme::look_change::Change {
            set: vec![("nav".into(), v.into())],
            ..Default::default()
        };
        theme::look_change::apply(&f, &set("rail"), "assistant", "Rail").unwrap();
        theme::look_change::apply(&f, &set("dock"), "assistant", "Dock").unwrap();
        let t = history_text(&f);
        assert!(t.find("Dock").unwrap() < t.find("Rail").unwrap(), "{t}");
    }
}
