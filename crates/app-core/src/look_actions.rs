//! Actions the `desktop` plugin offers the assistant: read the look, change it, undo the
//! last change. Changes go through `theme::look_change`, so each one is in the history and
//! the window can offer «Undo».

use serde_json::{json, Value};
use theme::grid;
use theme::look_change::{self, Change, Entry, Files};
use theme::look_edit::KEYS;
use vynkor_sdk::proto::ActionSpec;

pub const LOOK_GET: &str = "look_get";
pub const LOOK_CHANGE: &str = "look_change";
pub const LOOK_UNDO: &str = "look_undo";
pub const HOME_GET: &str = "home_get";
pub const HOME_ARRANGE: &str = "home_arrange";
pub const ACTIONS: [&str; 5] = [LOOK_GET, LOOK_CHANGE, LOOK_UNDO, HOME_GET, HOME_ARRANGE];

/// `ActionRisk::ACTION_RISK_LOW`: every change can be undone from the window
const RISK_LOW: i32 = 1;

/// what the window shows after an action
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Changed(Entry),
    Undone(Entry),
}

pub fn specs() -> Vec<ActionSpec> {
    let change_schema = json!({
        "type": "object",
        "properties": {
            "summary": {
                "type": "string",
                "description": "What changes, in a few words in the user's language, shown with an Undo button, e.g. \"Bigger text\""
            },
            "preset": {
                "type": "string",
                "enum": ["berry", "night"],
                "description": "Start from a ready-made look: berry (pink, side panel) or night (indigo, dark, dock at the bottom). Drops the other look keys first"
            },
            "set": {
                "type": "object",
                "description": "Look keys to set: text_scale 0.85-1.3; density compact|normal|comfy; radius 0.5-1.5 (corner roundness); nav auto|drawer|rail|dock; home.layout split|center|free (free: everything stands where home_arrange or the user put it); home.today right|left|hidden; home.cards list of suggest, reply, last_chat, link, block:<id> (free blocks, see block_put); orb cookie|sphere; animations true|false; sounds true|false",
                "additionalProperties": { "type": ["string", "number", "boolean", "array"] }
            },
            "mode": {
                "type": "string",
                "enum": ["light", "dark", "system"],
                "description": "Light or dark colors, or follow the system"
            },
            "accent": {
                "type": "string",
                "description": "Main color as #RRGGBB; the whole palette is derived from it"
            }
        },
        "required": ["summary"]
    });
    let spec = |name: &str, description: &str, schema: Value| ActionSpec {
        name: name.into(),
        description: description.into(),
        params_schema: schema.to_string(),
        risk: RISK_LOW,
        requires_confirmation: false,
    };
    vec![
        spec(
            LOOK_GET,
            "Read the desktop app's current look: text size, density, corner radius, navigation, home layout, orb, animations, sounds, light/dark mode and accent color",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            LOOK_CHANGE,
            "Change how the desktop app looks: text size, spacing, roundness, navigation, home screen layout, orb, animations, sounds, light/dark mode, main color or a ready-made look. Applies at once; the user can undo it",
            change_schema,
        ),
        spec(
            LOOK_UNDO,
            "Undo the last change of the desktop app's look",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            HOME_GET,
            "See how the desktop app's home screen is laid out: a 12x12 grid of cells over the whole screen as a text map, each thing's place [x, y, w, h] and the biggest free places. hello is the greeting, orb the voice button, block:<id> a widget. Look here before home_arrange",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            HOME_ARRANGE,
            "Move and resize things on the desktop app's home screen: the voice button, the greeting, the widgets, anywhere on a 12x12 grid. x goes right and y down from the top left corner 0,0. Two things never stand on each other: such a change is refused. A card never gets cut: the rows and columns give way a little when it needs more room. Name only what changes, the rest stays. With preview true nothing changes and the reply shows the map as it would be. Applies at once; the user can undo it",
            json!({
                "type": "object",
                "properties": {
                    "summary": {
                        "type": "string",
                        "description": "What changes, in a few words in the user's language, shown with an Undo button. Not needed for a preview"
                    },
                    "places": {
                        "type": "object",
                        "description": "Name to [x, y, w, h] in cells, e.g. {\"orb\": [6, 2, 6, 10], \"block:clock\": [0, 2, 4, 2]}. x+w and y+h at most 12; at least 2x2, orb 3x4",
                        "additionalProperties": { "type": "array", "items": { "type": "integer" }, "minItems": 4, "maxItems": 4 }
                    },
                    "tidy": { "type": "boolean", "description": "After that everything grows into the free room around it, so no holes are left. Works without places too" },
                    "preview": { "type": "boolean", "description": "Only show the result" }
                }
            }),
        ),
    ]
}

/// a JSON value as `look set` spells it
fn spelled(key: &str, v: &Value) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Object(_) => Ok(v.to_string()),
        Value::Array(items) => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key}: expected a list of names"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(|l| l.join(",")),
        _ => Err(format!("{key}: unsupported value {v}")),
    }
}

fn change_from(params: &Value) -> Result<(Change, String), String> {
    let text = |k: &str| -> Result<Option<String>, String> {
        match params.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(other) => Err(format!("{k}: expected a string, got {other}")),
        }
    };
    let mut set = Vec::new();
    match params.get("set") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            for (k, v) in m {
                if !KEYS.contains(&k.as_str()) {
                    return Err(format!(
                        "unknown key '{k}', expected one of {}",
                        KEYS.join(", ")
                    ));
                }
                set.push((k.clone(), spelled(k, v)?));
            }
        }
        Some(other) => return Err(format!("set: expected an object, got {other}")),
    }
    let change = Change {
        preset: text("preset")?,
        set,
        mode: text("mode")?,
        accent: text("accent")?,
    };
    Ok((change, text("summary")?.unwrap_or_default()))
}

/// an f32 as the user wrote it, not as `1.2000000476837158`
fn hundredths(x: f32) -> f64 {
    (f64::from(x) * 100.0).round() / 100.0
}

fn look_of(files: &Files) -> theme::Look {
    match theme::read_look(&files.look) {
        theme::LookState::Valid(f) => theme::Look::resolve(Some(&f)),
        _ => theme::Look::default(),
    }
}

/// a home screen as the assistant sees it
fn home(files: &Files, a: &grid::Arranged) -> Value {
    let (map, legend) = grid::map(&a.places);
    let free: Vec<_> = grid::free(&a.places)
        .iter()
        .map(|c| json!([c.x, c.y, c.w, c.h]))
        .collect();
    let titles: serde_json::Map<_, _> = a
        .places
        .keys()
        .chain(&a.no_room)
        .filter_map(|n| {
            let b = blocks::store::get(files, n.strip_prefix("block:")?).ok()?;
            Some((n.clone(), b.spec.title.into()))
        })
        .collect();
    let mut v = json!({
        "map": map, "letters": legend, "places": grid::to_json(&a.places), "free": free,
        "titles": titles,
    });
    if !a.no_room.is_empty() {
        v["no_room"] = json!(a.no_room);
    }
    v
}

/// the places after `params.places` are put over those of now
fn rearranged(look: &theme::Look, params: &Value) -> Result<grid::Arranged, String> {
    let tidy = params["tidy"].as_bool() == Some(true);
    let none = serde_json::Map::new();
    let wanted = match params["places"].as_object() {
        Some(m) if !m.is_empty() => m,
        _ if tidy => &none,
        _ => return Err("places: expected an object, name to [x, y, w, h]".into()),
    };
    let names = grid::names(look);
    if let Some(n) = wanted.keys().find(|n| !names.contains(n)) {
        return Err(format!(
            "{n} is not on home; there are {}",
            names.join(", ")
        ));
    }
    let mut all = grid::to_json(&grid::arranged(look).places);
    for (name, place) in wanted {
        all[name] = place.clone();
    }
    let look = theme::Look {
        places: grid::parse(&all).map_err(|e| {
            format!("{e}. Nothing was changed; move the other one too, see home_get")
        })?,
        ..look.clone()
    };
    let mut a = grid::arranged(&look);
    if tidy {
        a.places = grid::tidied(&a.places);
    }
    Ok(a)
}

fn current(files: &Files) -> Value {
    let look = look_of(files);
    let cards: Vec<_> = look.cards.iter().map(|c| c.as_str()).collect();
    let (mode, accent) = match theme::read_theme(&files.theme) {
        theme::FileState::Valid(t) => (
            match t.mode {
                theme::Mode::Light => "light",
                theme::Mode::Dark => "dark",
                theme::Mode::System => "system",
            },
            t.seed.map(|s| s.to_string()),
        ),
        _ => ("system", None),
    };
    json!({
        "preset": look.preset.as_str(),
        "text_scale": hundredths(look.text_scale),
        "density": look.density.as_str(),
        "radius": hundredths(look.radius),
        "nav": look.nav.as_str(),
        "home.layout": look.home_layout.as_str(),
        "home.today": look.today.as_str(),
        "home.cards": cards,
        "home.places": grid::to_json(&look.places),
        "orb": look.orb.as_str(),
        "animations": look.animations,
        "sounds": look.sounds,
        "mode": mode,
        "accent": accent,
    })
}

/// run one action; the reply is JSON for the assistant, the notice is for the window
pub fn handle(
    files: &Files,
    action: &str,
    params: &[u8],
) -> Result<(Value, Option<Notice>), String> {
    let params: Value = if params.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(params).map_err(|e| format!("params are not JSON: {e}"))?
    };
    match action {
        LOOK_GET => Ok((current(files), None)),
        LOOK_CHANGE => {
            let (change, summary) = change_from(&params)?;
            let entry = look_change::apply(files, &change, "assistant", &summary)
                .map_err(|e| format!("{e:#}"))?;
            let reply =
                json!({ "changed": entry.summary, "look": current(files), "undo": LOOK_UNDO });
            Ok((reply, Some(Notice::Changed(entry))))
        }
        HOME_GET => {
            let look = look_of(files);
            let mut v = home(files, &grid::arranged(&look));
            v["layout"] = look.home_layout.as_str().into();
            if look.home_layout != theme::HomeLayout::Free {
                v["note"] = "the screen now has its usual two columns; this is about how it stands on the grid. home_arrange makes it free".into();
            }
            Ok((v, None))
        }
        HOME_ARRANGE => {
            let look = look_of(files);
            let a = rearranged(&look, &params)?;
            if params["preview"].as_bool() == Some(true) {
                let mut v = home(files, &a);
                v["preview"] = true.into();
                return Ok((v, None));
            }
            let set = |k: &str, v: String| (k.to_string(), v);
            let change = Change {
                set: vec![
                    set("home.places", grid::to_json(&a.places).to_string()),
                    set("home.layout", "free".into()),
                ],
                ..Change::default()
            };
            let summary = params["summary"].as_str().unwrap_or_default();
            let entry = look_change::apply(files, &change, "assistant", summary)
                .map_err(|e| format!("{e:#}"))?;
            let mut v = home(files, &a);
            v["changed"] = entry.summary.clone().into();
            v["undo"] = LOOK_UNDO.into();
            Ok((v, Some(Notice::Changed(entry))))
        }
        LOOK_UNDO => match look_change::undo_last(files).map_err(|e| format!("{e:#}"))? {
            Some(entry) => Ok((
                json!({ "undone": entry.summary, "look": current(files) }),
                Some(Notice::Undone(entry)),
            )),
            None => Err("nothing to undo: the look has no changes in its history".into()),
        },
        other => Err(format!("unknown action: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        let f = Files::new(d.path().join("look.json"), d.path().join("theme.json"));
        (d, f)
    }

    fn call(f: &Files, action: &str, params: Value) -> Result<(Value, Option<Notice>), String> {
        handle(f, action, params.to_string().as_bytes())
    }

    #[test]
    fn specs_match_actions_and_carry_valid_schemas() {
        let s = specs();
        assert_eq!(
            s.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ACTIONS
        );
        for spec in &s {
            let v: Value = serde_json::from_str(&spec.params_schema).unwrap();
            assert_eq!(v["type"], "object", "{}", spec.name);
            assert!(!spec.description.is_empty());
            assert!(!spec.requires_confirmation);
        }
    }

    #[test]
    fn home_is_seen_previewed_arranged_and_undone() {
        let (_d, f) = tmp();
        let (v, n) = call(&f, HOME_GET, json!({})).unwrap();
        assert!(n.is_none() && v["note"].is_string());
        assert_eq!(v["map"].as_array().unwrap().len(), 12);
        let swap = json!({"orb": [5, 2, 7, 10], "hello": [5, 0, 7, 2],
            "suggest": [0, 0, 5, 4], "reply": [0, 4, 5, 3], "last_chat": [0, 7, 5, 2]});

        let (v, n) = call(&f, HOME_ARRANGE, json!({"places": swap, "preview": true})).unwrap();
        assert!(n.is_none() && !f.look.exists(), "a preview changes nothing");
        assert_eq!(v["places"]["orb"], json!([5, 2, 7, 10]));

        // half of the swap stands on the rest
        let half = json!({"summary": "x", "places": {"orb": [5, 2, 7, 10]}});
        let e = call(&f, HOME_ARRANGE, half).unwrap_err();
        assert!(e.contains("each other") && !f.look.exists(), "{e}");
        let e = call(
            &f,
            HOME_ARRANGE,
            json!({"places": {"block:x": [0, 0, 2, 2]}}),
        )
        .unwrap_err();
        assert!(e.contains("not on home"), "{e}");
        assert!(call(&f, HOME_ARRANGE, json!({"summary": "x"})).is_err());

        let all = json!({"summary": "Button on the right", "places": swap});
        let (v, n) = call(&f, HOME_ARRANGE, all).unwrap();
        assert!(matches!(n, Some(Notice::Changed(_))));
        assert_eq!(v["changed"], "Button on the right");
        let (seen, _) = call(&f, HOME_GET, json!({})).unwrap();
        assert_eq!((&seen["layout"], &seen["map"]), (&json!("free"), &v["map"]));
        call(&f, LOOK_UNDO, json!({})).unwrap();
        assert!(!f.look.exists());
    }

    #[test]
    fn change_takes_typed_json_values() {
        let (_d, f) = tmp();
        let (reply, notice) = call(
            &f,
            LOOK_CHANGE,
            json!({
                "summary": "Bigger text, dock",
                "set": {"text_scale": 1.2, "nav": "dock", "animations": false, "home.cards": ["reply", "link"]},
                "mode": "dark",
                "accent": "#3366CC"
            }),
        )
        .unwrap();
        assert_eq!(reply["changed"], "Bigger text, dock");
        assert_eq!(reply["look"]["text_scale"], 1.2);
        assert_eq!(reply["look"]["nav"], "dock");
        assert_eq!(reply["look"]["animations"], false);
        assert_eq!(reply["look"]["home.cards"], json!(["reply", "link"]));
        assert_eq!(reply["look"]["mode"], "dark");
        assert_eq!(reply["look"]["accent"], "#3366CC");
        assert!(matches!(notice, Some(Notice::Changed(e)) if e.summary == "Bigger text, dock"));
    }

    #[test]
    fn bad_params_change_nothing() {
        let (_d, f) = tmp();
        for p in [
            json!({"summary": "x", "set": {"colour": "red"}}),
            json!({"summary": "x", "set": {"text_scale": 9}}),
            json!({"summary": "x", "set": {"home.cards": [1, 2]}}),
            json!({"summary": "x", "set": "big"}),
            json!({"summary": "x", "mode": 1}),
            json!({"summary": "x"}),
            json!({"set": {"nav": "dock"}}),
        ] {
            assert!(call(&f, LOOK_CHANGE, p.clone()).is_err(), "{p}");
        }
        assert!(handle(&f, LOOK_CHANGE, b"not json").is_err());
        assert!(!f.look.exists() && !f.theme.exists() && !f.history.exists());
    }

    #[test]
    fn undo_reverts_and_then_says_nothing_left() {
        let (_d, f) = tmp();
        call(
            &f,
            LOOK_CHANGE,
            json!({"summary": "Rail", "set": {"nav": "rail"}}),
        )
        .unwrap();
        let (reply, notice) = call(&f, LOOK_UNDO, json!({})).unwrap();
        assert_eq!(reply["undone"], "Rail");
        assert_eq!(reply["look"]["nav"], "auto");
        assert!(matches!(notice, Some(Notice::Undone(_))));
        let e = call(&f, LOOK_UNDO, json!({})).unwrap_err();
        assert!(e.contains("nothing to undo"), "{e}");
    }

    #[test]
    fn get_reads_defaults_without_files_and_empty_params() {
        let (_d, f) = tmp();
        let (v, notice) = handle(&f, LOOK_GET, b"").unwrap();
        assert_eq!(v["preset"], "berry");
        assert_eq!(v["mode"], "system");
        assert!(notice.is_none());
        assert!(handle(&f, "look_paint", b"{}").is_err());
    }

    #[test]
    fn tidy_fills_the_holes() {
        let (_d, f) = tmp();
        let places = json!({ "orb": [0, 2, 3, 4], "hello": [0, 0, 5, 2] });
        call(
            &f,
            HOME_ARRANGE,
            json!({ "places": places, "summary": "smaller" }),
        )
        .unwrap();
        call(
            &f,
            HOME_ARRANGE,
            json!({ "tidy": true, "summary": "no holes" }),
        )
        .unwrap();
        let places = look_of(&f).places;
        let orb = places["orb"];
        assert!(orb.w > 3 || orb.h > 4, "{places:?}");
        assert!(call(&f, HOME_ARRANGE, json!({})).is_err());
    }
}
