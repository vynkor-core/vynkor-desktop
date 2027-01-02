//! The assistant's look changes in the window: the snackbar «Look changed: … — Undo» and
//! the history rows in Settings. No Slint here; `main.rs` copies the result into the window.

use std::time::{Duration, Instant};

use ipc_local::Event;
use theme::look_change::{self, Files};

use crate::i18n::trf;

/// how long the snackbar stays
pub const SHOW_FOR: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq)]
pub struct Snack {
    /// the history entry «Undo» restores; `None`: no action
    pub undo: Option<u64>,
    /// it is about a new memory: the action opens that page
    pub memory: bool,
    /// `undo` is a change of a plugin's settings, which the app takes back
    pub settings: bool,
    pub text: String,
    until: Instant,
}

/// the snackbar: at most one, the newest wins
#[derive(Debug, Default)]
pub struct Snackbar {
    cur: Option<Snack>,
}

impl Snackbar {
    pub fn current(&self) -> Option<&Snack> {
        self.cur.as_ref()
    }

    fn show(&mut self, text: String, undo: Option<u64>, now: Instant) {
        self.cur = Some(Snack {
            undo,
            memory: false,
            settings: false,
            text,
            until: now + SHOW_FOR,
        });
    }

    /// true when the event was a look change (the history rows are stale then)
    pub fn on_event(&mut self, ev: &Event, now: Instant) -> bool {
        let Event::Look {
            id,
            summary,
            undone,
        } = ev
        else {
            return false;
        };
        if *undone {
            self.show(trf("Look change undone: {}", &[summary]), None, now);
        } else {
            self.show(trf("Look changed: {}", &[summary]), Some(*id), now);
        }
        true
    }

    /// the assistant changed the settings of a plugin, or that was taken back
    pub fn settings(&mut self, ev: &Event, now: Instant) {
        let Event::Settings {
            id,
            plugin,
            changes,
            undone,
        } = ev
        else {
            return;
        };
        let params = serde_json::json!({"plugin": plugin, "changes": changes});
        let text = crate::plugin_form::changes_text(&params, ", ").unwrap_or_default();
        // «Weather, Cache secs: 30 → 120» reads better as «Weather: …»
        let text = text.replacen(", ", ". ", 1);
        if *undone {
            self.show(trf("Setting put back: {}", &[&text]), None, now);
        } else {
            self.show(trf("Setting changed: {}", &[&text]), Some(*id), now);
        }
        if let Some(c) = &mut self.cur {
            c.settings = true;
        }
    }

    /// the change could not be taken back
    pub fn failed(&mut self, why: &str, now: Instant) {
        self.show(trf("Could not undo: {}", &[&why]), None, now);
    }

    /// the assistant picked something up: say what, so that nothing is kept in secret
    pub fn remembered(&mut self, facts: &[String], now: Instant) {
        if facts.is_empty() {
            return;
        }
        self.show(trf("Remembered: {}", &[&facts.join("; ")]), None, now);
        if let Some(c) = &mut self.cur {
            c.memory = true;
        }
    }

    /// hide once its time is up; true when it just went
    pub fn tick(&mut self, now: Instant) -> bool {
        match &self.cur {
            Some(s) if now >= s.until => {
                self.cur = None;
                true
            }
            _ => false,
        }
    }

    pub fn dismiss(&mut self) {
        self.cur = None;
    }

    /// «Undo»: put the look back as it was before the change
    pub fn undo(&mut self, files: &Files, now: Instant) -> Result<(), String> {
        let Some(id) = self.cur.as_ref().and_then(|s| s.undo) else {
            return Ok(());
        };
        match look_change::restore(files, id) {
            Ok(e) => {
                self.show(trf("Undone: {}", &[&e.summary]), None, now);
                Ok(())
            }
            Err(e) => {
                let why = format!("{e:#}");
                self.show(trf("Could not undo: {}", &[&why]), None, now);
                Err(why)
            }
        }
    }
}

/// one row of «Assistant changes»: entry id (as text, Slint has no u64), summary, when
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub summary: String,
    pub when: String,
}

/// newest first, at most `max`
pub fn rows(files: &Files, now_unix: u64, max: usize) -> Vec<Row> {
    look_change::history(files)
        .into_iter()
        .rev()
        .take(max)
        .map(|e| Row {
            id: e.id.to_string(),
            summary: e.summary,
            when: crate::i18n::ago(now_unix.saturating_sub(e.at)),
        })
        .collect()
}

/// «Undo» on a history row: that change and every later one
pub fn undo_row(files: &Files, id: &str) -> Result<(), String> {
    let id: u64 = id.parse().map_err(|_| format!("bad change id {id}"))?;
    look_change::restore(files, id)
        .map(|_| ())
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme::look_change::Change;

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let f = Files::new(d.path().join("look.json"), d.path().join("theme.json"));
        (d, f)
    }

    fn nav(f: &Files, v: &str, summary: &str) -> u64 {
        let c = Change {
            set: vec![("nav".into(), v.into())],
            ..Change::default()
        };
        look_change::apply(f, &c, "assistant", summary).unwrap().id
    }

    fn look_ev(id: u64, summary: &str, undone: bool) -> Event {
        Event::Look {
            id,
            summary: summary.into(),
            undone,
        }
    }

    #[test]
    fn change_shows_undo_and_expires() {
        let mut s = Snackbar::default();
        let t0 = Instant::now();
        assert!(!s.on_event(&Event::Show, t0));
        assert!(s.current().is_none());
        assert!(s.on_event(&look_ev(7, "Bigger text", false), t0));
        let c = s.current().unwrap();
        assert_eq!(
            (c.text.as_str(), c.undo),
            ("Look changed: Bigger text", Some(7))
        );
        assert!(!s.tick(t0 + SHOW_FOR - Duration::from_millis(1)));
        assert!(s.tick(t0 + SHOW_FOR));
        assert!(s.current().is_none());
    }

    #[test]
    fn a_changed_setting_is_told_and_undone_by_the_app() {
        let mut s = Snackbar::default();
        let t0 = Instant::now();
        let ev = |undone| Event::Settings {
            id: 9,
            plugin: "weather".into(),
            changes: serde_json::json!([
                {"key": "WEATHER_PLUGIN_CACHE_SECS", "from": "", "to": "120"}]),
            undone,
        };
        s.settings(&ev(false), t0);
        let c = s.current().unwrap();
        assert_eq!(
            c.text,
            "Setting changed: Weather. Cache secs: not set → 120"
        );
        assert!(c.settings && c.undo == Some(9));
        s.settings(&ev(true), t0);
        let c = s.current().unwrap();
        assert!(c.text.starts_with("Setting put back: Weather") && c.undo.is_none());
    }

    #[test]
    fn a_new_memory_is_told() {
        let mut s = Snackbar::default();
        let t0 = Instant::now();
        s.remembered(&[], t0);
        assert!(s.current().is_none());
        s.remembered(&["Has a cat".into(), "Likes jazz".into()], t0);
        let c = s.current().unwrap();
        assert_eq!(c.text, "Remembered: Has a cat; Likes jazz");
        assert!(c.memory && c.undo.is_none());
        s.on_event(&look_ev(1, "Rail", false), t0);
        assert!(!s.current().unwrap().memory);
    }

    #[test]
    fn undone_event_has_no_action_and_newest_wins() {
        let mut s = Snackbar::default();
        let t0 = Instant::now();
        s.on_event(&look_ev(1, "Rail", false), t0);
        s.on_event(&look_ev(1, "Rail", true), t0);
        let c = s.current().unwrap();
        assert_eq!(c.undo, None);
        assert!(c.text.contains("undone"), "{}", c.text);
    }

    #[test]
    fn undo_restores_the_files() {
        let (_d, f) = tmp();
        let id = nav(&f, "rail", "Rail");
        let mut s = Snackbar::default();
        let t0 = Instant::now();
        s.on_event(&look_ev(id, "Rail", false), t0);
        s.undo(&f, t0).unwrap();
        assert!(!f.look.exists());
        assert_eq!(s.current().unwrap().text, "Undone: Rail");
        assert_eq!(s.current().unwrap().undo, None);
        // the entry is gone: a second undo says so
        s.on_event(&look_ev(id, "Rail", false), t0);
        assert!(s.undo(&f, t0).is_err());
        assert!(s.current().unwrap().text.starts_with("Could not undo"));
    }

    #[test]
    fn rows_newest_first_and_undo_row() {
        let (_d, f) = tmp();
        let a = nav(&f, "rail", "Rail");
        nav(&f, "dock", "Dock");
        let at = look_change::history(&f)[0].at;
        let r = rows(&f, at + 120, 5);
        assert_eq!(
            r.iter().map(|r| r.summary.as_str()).collect::<Vec<_>>(),
            ["Dock", "Rail"]
        );
        assert_eq!(r[1].when, "2 min ago");
        assert_eq!(rows(&f, at, 1).len(), 1);
        undo_row(&f, &a.to_string()).unwrap();
        assert!(rows(&f, at, 5).is_empty());
        assert!(undo_row(&f, "x").is_err());
    }
}
