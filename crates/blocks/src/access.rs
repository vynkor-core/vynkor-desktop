//! Which widgets may ask for what needs a permission. The kernel checks the whole window,
//! not one widget, so the app checks each widget itself before it asks a plugin: a
//! ready-made one may make the requests of its original, any other waits for the person.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use theme::look_change::Files;

use crate::presets::Catalog;
use crate::spec::BlockSpec;
use crate::store::{self, Block};

/// the permission a source action needs, as its plugin's manifest says
pub fn source_permission(action: &str) -> Option<&'static str> {
    action
        .starts_with("weather_")
        .then_some("PERMISSION_NETWORK")
}

/// widget id → the requests the person allowed it. Only those: a widget that is changed to
/// ask for something else waits again
type Allowed = BTreeMap<String, BTreeSet<String>>;

fn allowed_path(files: &Files) -> PathBuf {
    files.blocks.join(".allowed.json")
}

fn allowed(files: &Files) -> Allowed {
    std::fs::read(allowed_path(files))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

/// what `spec` asks for that needs a permission
fn requests(spec: &BlockSpec) -> BTreeSet<String> {
    spec.sources
        .values()
        .filter(|s| source_permission(&s.action).is_some())
        .map(|s| format!("{} {}", s.action, s.params))
        .collect()
}

/// `block` may not ask its plugins before the person allows it
pub fn waits(files: &Files, catalog: &Catalog, block: &Block) -> bool {
    let wants = requests(&block.spec);
    if wants.is_empty() {
        return false;
    }
    if let Some(s) = crate::origin::status(files, catalog, &block.id) {
        let same = || {
            let original = catalog.get(&s.origin.name)?.parsed().ok()?;
            Some(wants.is_subset(&requests(&original)))
        };
        if !s.changed || same() == Some(true) {
            return false;
        }
    }
    !allowed(files)
        .get(&block.id)
        .is_some_and(|ok| wants.is_subset(ok))
}

/// the person lets widget `id` ask for what it asks for now
pub fn allow(files: &Files, id: &str) -> Result<(), String> {
    let wants = requests(&store::get(files, id)?.spec);
    let mut all = allowed(files);
    // a removed widget takes its permission with it
    all.retain(|id, _| files.blocks.join(id).is_dir());
    all.insert(id.to_string(), wants);
    let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    theme::look_edit::write_atomic(&allowed_path(files), &format!("{text}\n"))
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "export component Block inherits Rectangle { }";

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("vynkor");
        let f = Files::new(base.join("look.json"), base.join("theme.json"));
        (d, f)
    }

    fn put(f: &Files, id: &str, sources: &str) {
        let spec = format!(r#"{{"title":"W","sources":{sources}}}"#);
        store::put(f, id, CODE, &spec, None, "assistant", "x").unwrap();
    }

    fn waiting(f: &Files, id: &str) -> bool {
        waits(f, &Catalog::builtin(), &store::get(f, id).unwrap())
    }

    const HERE: &str = r#"{"w":{"action":"weather_now","every":"15m"}}"#;
    const ELSEWHERE: &str =
        r#"{"w":{"action":"weather_now","params":{"lat":1,"lon":2},"every":"15m"}}"#;

    #[test]
    fn every_ready_made_widget_may_ask_at_once() {
        let c = Catalog::builtin();
        for p in c.0.iter().filter(|p| !p.needs_image) {
            let (_d, f) = tmp();
            crate::origin::install(&f, p, &p.name, None, None, "you", "Added").unwrap();
            assert!(!waiting(&f, &p.name), "{}", p.name);
        }
    }

    #[test]
    fn a_made_widget_waits_for_the_person() {
        let (_d, f) = tmp();
        put(&f, "mine", HERE);
        assert!(waiting(&f, "mine"));
        allow(&f, "mine").unwrap();
        assert!(!waiting(&f, "mine"));
        // the permission is for that widget and that request
        put(&f, "other", HERE);
        assert!(waiting(&f, "other"));
        put(&f, "mine", ELSEWHERE);
        assert!(waiting(&f, "mine"));
    }

    #[test]
    fn what_needs_no_permission_never_waits() {
        let (_d, f) = tmp();
        put(&f, "mine", r#"{"b":{"action":"sys_battery","every":"1m"}}"#);
        assert!(!waiting(&f, "mine"));
    }

    #[test]
    fn a_changed_copy_keeps_only_the_requests_of_its_original() {
        let (_d, f) = tmp();
        let c = Catalog::builtin();
        let p = c.get("weather").unwrap();
        crate::origin::install(&f, p, "weather", None, None, "you", "Added").unwrap();
        // another look, the same request
        put(&f, "weather", HERE);
        assert!(!waiting(&f, "weather"));
        put(&f, "weather", ELSEWHERE);
        assert!(waiting(&f, "weather"));
    }

    #[test]
    fn a_removed_widget_loses_its_permission_with_the_next_one_given() {
        let (_d, f) = tmp();
        put(&f, "one", HERE);
        allow(&f, "one").unwrap();
        store::remove(&f, "one", "you", "Removed").unwrap();
        put(&f, "two", HERE);
        allow(&f, "two").unwrap();
        put(&f, "one", HERE);
        assert!(waiting(&f, "one"));
    }

    #[test]
    fn a_broken_list_allows_nothing() {
        let (_d, f) = tmp();
        put(&f, "mine", HERE);
        allow(&f, "mine").unwrap();
        std::fs::write(allowed_path(&f), "{").unwrap();
        assert!(waiting(&f, "mine"));
    }
}
