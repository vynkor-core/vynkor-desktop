//! ready-made blocks the user or the assistant adds with one call; once
//! added they are ordinary blocks and can be changed like any other

use crate::spec::{parse_spec, BlockSpec};

#[derive(Debug, Clone, Copy)]
pub struct Preset {
    pub name: &'static str,
    /// one line for a picker
    pub about: &'static str,
    /// the plugin whose data it shows, if any
    pub plugin: Option<&'static str>,
    /// it shows a picture of the user's, which must be given when adding
    pub needs_image: bool,
    pub slint: &'static str,
    pub spec: &'static str,
}

impl Preset {
    pub fn parsed_spec(&self) -> BlockSpec {
        parse_spec(self.spec).expect("presets are checked by a test")
    }
}

macro_rules! preset {
    ($name:literal, $about:literal, $plugin:expr, $image:literal) => {
        Preset {
            name: $name,
            about: $about,
            plugin: $plugin,
            needs_image: $image,
            slint: include_str!(concat!("../presets/", $name, "/block.slint")),
            spec: include_str!(concat!("../presets/", $name, "/block.json")),
        }
    };
}

pub const PRESETS: &[Preset] = &[
    preset!(
        "clock",
        "A large clock and the date, right on the background",
        None,
        false
    ),
    preset!("day", "How much of the day is gone, as a bar", None, false),
    preset!(
        "weather",
        "Temperature, feels like and wind now",
        Some("weather"),
        false
    ),
    preset!(
        "plans",
        "Today's next events with their times",
        Some("calendar"),
        false
    ),
    preset!(
        "now-playing",
        "The playing track with its cover and controls",
        Some("media"),
        false
    ),
    preset!(
        "tasks",
        "Open tasks and when they are due",
        Some("tasks"),
        false
    ),
    preset!(
        "battery",
        "Battery level and whether it is charging",
        Some("system"),
        false
    ),
    preset!(
        "news",
        "Unread headlines from your feeds",
        Some("rss"),
        false
    ),
    preset!(
        "shortcuts",
        "Questions to ask the assistant with one click",
        None,
        false
    ),
    preset!(
        "briefing",
        "A weather summary, the next calendar events and recent open tasks",
        None,
        false
    ),
    preset!("photo", "A picture of yours", None, true),
];

pub fn preset(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

/// block.json of `p` with its picture renamed to `file` (keeps the ext)
pub fn spec_with_image(p: &Preset, file: &str) -> String {
    let mut v: serde_json::Value = serde_json::from_str(p.spec).expect("preset spec is JSON");
    if let Some(images) = v.get_mut("images").and_then(|i| i.as_object_mut()) {
        for f in images.values_mut() {
            *f = file.into();
        }
    }
    serde_json::to_string_pretty(&v).expect("JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_compiles() {
        assert_eq!(PRESETS.len(), 11);
        for p in PRESETS {
            assert!(crate::valid_id(p.name), "{}", p.name);
            let spec = parse_spec(p.spec).unwrap_or_else(|e| panic!("{}: {e}", p.name));
            if let Err(e) = crate::compile(p.slint, &spec) {
                panic!("{}: {e}", p.name);
            }
            assert_eq!(p.needs_image, !spec.images.is_empty(), "{}", p.name);
        }
    }

    #[test]
    fn presets_dir_has_nothing_unlisted() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("presets");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let name = e.file_name().into_string().unwrap();
            assert!(preset(&name).is_some(), "{name} is not in PRESETS");
        }
    }

    #[test]
    fn photo_takes_the_users_file_name() {
        let s = spec_with_image(preset("photo").unwrap(), "me.jpg");
        assert_eq!(parse_spec(&s).unwrap().images["photo"], "me.jpg");
    }
}
