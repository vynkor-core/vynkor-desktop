//! Free blocks in the window: each block's code is compiled once (and again
//! when it changes), handed to its «Today» card as a component factory, and
//! fed its inputs: the values the app polls, the built-ins (time, status) and
//! the app's live colors and sizes.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use blocks::{BlockSpec, CardStyle, FieldKind};
use slint::{ComponentFactory, ComponentHandle, ModelRc, SharedString, VecModel};
pub use slint_interpreter::Value;
use slint_interpreter::{ComponentDefinition, ComponentInstance};

include!(concat!(env!("OUT_DIR"), "/block_icons.rs"));

/// what the app shows that a block may show too
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppBits {
    pub status: String,
    pub last_reply: String,
    pub last_chat_title: String,
}

/// what a «Today» card needs for block `id`
#[derive(Clone)]
pub struct SlotInfo {
    pub id: String,
    pub title: String,
    /// why the block is not shown; empty when it works
    pub broken: String,
    pub factory: ComponentFactory,
    /// changes when the block's code or spec changes
    pub version: u64,
    /// the card style from block.json: plain, tonal, accent, outline or none
    pub card: String,
    /// the plugin it needs, when that is not installed
    pub missing: String,
    /// why it has no data: "ask", "refused" or empty
    pub access: String,
}

type PressFn = Rc<dyn Fn(&str, &str)>;

#[derive(Default)]
struct Live {
    /// the newest instance the card made; a card made again replaces it
    instance: Option<ComponentInstance>,
    inputs: BTreeMap<String, Value>,
    theme_seen: u64,
    card: CardStyle,
}

struct View {
    hash: u64,
    title: String,
    spec: Option<BlockSpec>,
    broken: String,
    missing: String,
    access: String,
    factory: ComponentFactory,
    live: Rc<RefCell<Live>>,
}

#[derive(Default)]
pub struct BlockViews {
    views: HashMap<String, View>,
    press: Rc<RefCell<Option<PressFn>>>,
    /// where the pictures block.json names live
    images_dir: Option<std::path::PathBuf>,
}

/// generation, then `(global, property) → value`
type ThemeValues = (u64, BTreeMap<(&'static str, String), Value>);

thread_local! {
    /// the app's live Theme and Look values as the blocks' globals take them
    static THEME: RefCell<ThemeValues> = RefCell::default();
    /// the palette behind `THEME`, for the `Card` colors
    static PALETTE: RefCell<HashMap<String, theme::Rgb>> = RefCell::default();
    /// pictures by path, with the file's change time, so a cover polled every
    /// 15 s is read once
    static PICTURES: RefCell<HashMap<String, (std::time::SystemTime, slint::Image)>> = RefCell::default();
    static ICONS: Vec<(String, slint::Image)> = BLOCK_ICONS
        .iter()
        .filter_map(|(n, svg)| slint::Image::load_from_svg_data(svg).ok().map(|i| (n.to_string(), i)))
        .collect();
}

fn remember(global: &'static str, items: Vec<(String, Value)>) {
    THEME.with(|t| {
        let mut t = t.borrow_mut();
        t.1.retain(|(g, _), _| *g != global);
        for (n, v) in items {
            t.1.insert((global, n), v);
        }
        t.0 += 1;
    });
}

/// the palette the window just got, for the blocks' `Theme`
pub fn remember_palette(dark: bool, tokens: &[(String, theme::Rgb)]) {
    let mut items: Vec<(String, Value)> = tokens
        .iter()
        .map(|(n, c)| {
            let color = slint::Color::from_rgb_u8(c.0, c.1, c.2);
            (n.clone(), Value::Brush(slint::Brush::SolidColor(color)))
        })
        .collect();
    items.push(("dark".into(), Value::Bool(dark)));
    PALETTE.with(|p| *p.borrow_mut() = tokens.iter().cloned().collect());
    remember("Theme", items);
}

fn mix(a: theme::Rgb, b: theme::Rgb, t: f32) -> theme::Rgb {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    theme::Rgb(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// the `Card` global's values for a card style on this palette
pub fn card_values(
    style: CardStyle,
    p: &HashMap<String, theme::Rgb>,
) -> Vec<(&'static str, Value)> {
    let c = |n: &str| p.get(n).copied().unwrap_or(theme::Rgb(0, 0, 0));
    let brush = |rgb: theme::Rgb| {
        Value::Brush(slint::Brush::SolidColor(slint::Color::from_rgb_u8(
            rgb.0, rgb.1, rgb.2,
        )))
    };
    let clear = Value::Brush(slint::Brush::SolidColor(slint::Color::from_argb_u8(
        0, 0, 0, 0,
    )));
    // a filled card: text on it, a softer text, an inner surface and a line
    // mixed from the fill and its text color
    let filled = |bg: theme::Rgb, ink: theme::Rgb, accent: &str, on_accent: &str| {
        vec![
            ("bg", brush(bg)),
            ("ink", brush(ink)),
            ("ink-soft", brush(mix(ink, bg, 0.3))),
            ("tile", brush(mix(bg, ink, 0.08))),
            ("line", brush(mix(bg, ink, 0.2))),
            ("accent", brush(c(accent))),
            ("on-accent", brush(c(on_accent))),
        ]
    };
    let mut v = match style {
        CardStyle::Plain => vec![
            ("bg", brush(c("surface-container-low"))),
            ("ink", brush(c("on-surface"))),
            ("ink-soft", brush(c("on-surface-variant"))),
            ("tile", brush(c("surface-container-high"))),
            ("line", brush(c("outline-variant"))),
            ("accent", brush(c("primary"))),
            ("on-accent", brush(c("on-primary"))),
        ],
        CardStyle::Tonal => filled(
            c("secondary-container"),
            c("on-secondary-container"),
            "secondary",
            "on-secondary",
        ),
        CardStyle::Accent => filled(
            c("primary-container"),
            c("on-primary-container"),
            "primary",
            "on-primary",
        ),
        CardStyle::Outline | CardStyle::None => vec![
            ("bg", clear),
            (
                "ink",
                brush(c(if style == CardStyle::None {
                    "on-background"
                } else {
                    "on-surface"
                })),
            ),
            ("ink-soft", brush(c("on-surface-variant"))),
            ("tile", brush(c("surface-container"))),
            ("line", brush(c("outline-variant"))),
            ("accent", brush(c("primary"))),
            ("on-accent", brush(c("on-primary"))),
        ],
    };
    v.push(("style", Value::String(style.name().into())));
    v
}

const MAX_PICTURE: u64 = 8 * 1024 * 1024;

/// a local png, jpg or svg as an image; anything else is an empty image
pub fn load_picture(path: &str) -> slint::Image {
    let p = std::path::Path::new(path);
    let ext_ok = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|e| blocks::IMAGE_TYPES.contains(&e.as_str()));
    if !p.is_absolute() || !ext_ok {
        return slint::Image::default();
    }
    let Ok(meta) = std::fs::metadata(p) else {
        return slint::Image::default();
    };
    if !meta.is_file() || meta.len() > MAX_PICTURE {
        return slint::Image::default();
    }
    let changed = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    PICTURES.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((t, img)) = c.get(path) {
            if *t == changed {
                return img.clone();
            }
        }
        let img = std::panic::catch_unwind(|| slint::Image::load_from_path(p))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        if c.len() > 64 {
            c.clear();
        }
        c.insert(path.to_string(), (changed, img.clone()));
        img
    })
}

/// the look the window just got, for the blocks' `Look`
pub fn remember_look(v: &crate::look::LookValues) {
    let n = |x: f32| Value::Number(f64::from(x));
    let s = |x: &str| Value::String(x.into());
    remember(
        "Look",
        vec![
            ("text-display".into(), n(v.text_display)),
            ("text-title".into(), n(v.text_title)),
            ("text-heading".into(), n(v.text_heading)),
            ("text-body".into(), n(v.text_body)),
            ("text-small".into(), n(v.text_small)),
            ("text-caption".into(), n(v.text_caption)),
            ("pad".into(), n(v.pad)),
            ("row".into(), n(v.row)),
            ("r-sheet".into(), n(v.r_sheet)),
            ("r-card".into(), n(v.r_card)),
            ("r-tile".into(), n(v.r_tile)),
            ("r-chip".into(), n(v.r_chip)),
            ("preset".into(), s(&v.preset)),
            ("text-scale".into(), n(v.text_scale)),
            ("density".into(), s(&v.density)),
            ("radius".into(), n(v.radius)),
            ("nav".into(), s(&v.nav)),
            ("home-layout".into(), s(&v.home_layout)),
            ("today".into(), s(&v.today)),
            ("orb".into(), s(&v.orb)),
            ("anim".into(), Value::Number(v.anim_ms as f64)),
            ("sounds".into(), Value::Bool(v.sounds)),
        ],
    );
}

fn push_theme(inst: &ComponentInstance, live: &mut Live) {
    THEME.with(|t| {
        let t = t.borrow();
        if live.theme_seen == t.0 {
            return;
        }
        for ((g, n), v) in &t.1 {
            let _ = inst.set_global_property(g, n, v.clone());
        }
        PALETTE.with(|p| {
            let p = p.borrow();
            if !p.is_empty() {
                for (n, v) in card_values(live.card, &p) {
                    let _ = inst.set_global_property("Card", n, v);
                }
            }
        });
        live.theme_seen = t.0;
    });
}

fn push_icons(inst: &ComponentInstance) {
    ICONS.with(|icons| {
        for (n, img) in icons {
            let _ = inst.set_global_property("Icons", n, Value::Image(img.clone()));
        }
    });
}

/// blocks whose newest change in the history replaced an earlier version, so
/// undoing it brings that version back (not: removes the block)
pub fn restorable(history: &[theme::look_change::Entry]) -> Vec<String> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for b in history.iter().rev().filter_map(|e| e.block.as_ref()) {
        if seen.contains(&b.id) {
            continue;
        }
        seen.push(b.id.clone());
        if b.slint.is_some() {
            out.push(b.id.clone());
        }
    }
    out
}

/// the built-in inputs at `now`
pub fn builtins(now: chrono::DateTime<chrono::Local>, app: &AppBits) -> Vec<(&'static str, Value)> {
    use chrono::{Datelike, Timelike};
    let lang = blocks::lang::current();
    let s = |x: String| Value::String(x.into());
    vec![
        ("now-time", s(now.format("%H:%M").to_string())),
        ("now-date", s(format!("{} {}", now.day(), lang.month(&now)))),
        ("weekday", s(lang.weekday(&now).into())),
        (
            "minute",
            Value::Number(f64::from(now.hour() * 60 + now.minute())),
        ),
        ("status", s(app.status.clone())),
        ("last-reply", s(app.last_reply.clone())),
        ("last-chat-title", s(app.last_chat_title.clone())),
    ]
}

fn text(v: Option<&serde_json::Value>) -> SharedString {
    match v {
        Some(serde_json::Value::String(s)) => s.as_str().into(),
        Some(serde_json::Value::Null) | None => SharedString::default(),
        Some(other) => other.to_string().into(),
    }
}

/// the polled values (field name → JSON) as Slint values, by field kind
pub fn field_values(spec: &BlockSpec, values: &serde_json::Value) -> Vec<(String, Value)> {
    spec.fields
        .iter()
        .map(|(name, f)| {
            let v = values.get(name);
            let value = match &f.kind {
                FieldKind::Text => Value::String(text(v)),
                FieldKind::Number => Value::Number(v.and_then(|v| v.as_f64()).unwrap_or(0.0)),
                FieldKind::Bool => Value::Bool(v.and_then(|v| v.as_bool()).unwrap_or(false)),
                FieldKind::Time(_) => Value::String(text(v)),
                FieldKind::Image => {
                    Value::Image(load_picture(v.and_then(|v| v.as_str()).unwrap_or("")))
                }
                FieldKind::List(item) => {
                    let rows: Vec<Value> = v
                        .and_then(|v| v.as_array())
                        .map(|rows| {
                            rows.iter()
                                .map(|row| {
                                    Value::Struct(
                                        item.keys()
                                            .map(|k| (k.clone(), Value::String(text(row.get(k)))))
                                            .collect(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Value::Model(ModelRc::new(VecModel::from(rows)))
                }
            };
            (name.clone(), value)
        })
        .collect()
}

fn hash_of(b: &blocks::Block) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.slint.hash(&mut h);
    format!("{:?}", b.spec).hash(&mut h);
    h.finish()
}

fn panic_text(p: Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "the block crashed while loading".into())
}

fn apply_inputs(live: &mut Live) {
    if let Some(inst) = live.instance.as_ref().map(|i| i.clone_strong()) {
        push_theme(&inst, live);
        for (n, v) in &live.inputs {
            let _ = inst.set_property(n, v.clone());
        }
    }
}

impl BlockViews {
    /// what a block's button does is decided here: `(block id, button)`
    pub fn on_press(&self, f: impl Fn(&str, &str) + 'static) {
        *self.press.borrow_mut() = Some(Rc::new(f));
    }

    /// where the pictures block.json names live (`blocks::store::images_dir`)
    pub fn set_images_dir(&mut self, dir: std::path::PathBuf) {
        self.images_dir = Some(dir);
    }

    /// take the blocks on disk; only new or changed ones are compiled
    pub fn sync(&mut self, list: Vec<Result<blocks::Block, (String, String)>>) {
        self.sync_with(list, &blocks::compile);
    }

    pub fn sync_with(
        &mut self,
        list: Vec<Result<blocks::Block, (String, String)>>,
        compile: &dyn Fn(&str, &BlockSpec) -> Result<ComponentDefinition, String>,
    ) {
        let ids: Vec<String> = list
            .iter()
            .map(|b| match b {
                Ok(b) => b.id.clone(),
                Err((id, _)) => id.clone(),
            })
            .collect();
        self.views.retain(|id, _| ids.contains(id));
        for b in list {
            match b {
                Err((id, why)) => {
                    let live = Rc::new(RefCell::new(Live::default()));
                    self.views.insert(
                        id.clone(),
                        View {
                            hash: 0,
                            title: id,
                            spec: None,
                            broken: why,
                            missing: String::new(),
                            access: String::new(),
                            factory: ComponentFactory::default(),
                            live,
                        },
                    );
                }
                Ok(b) => {
                    let hash = hash_of(&b);
                    if self.views.get(&b.id).is_some_and(|v| v.hash == hash) {
                        continue;
                    }
                    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        compile(&b.slint, &b.spec)
                    }))
                    .unwrap_or_else(|p| Err(panic_text(p)));
                    let mut start = Live {
                        card: b.spec.card,
                        ..Live::default()
                    };
                    if let Some(dir) = &self.images_dir {
                        for (name, file) in &b.spec.images {
                            let path = dir.join(file);
                            let img = load_picture(&path.to_string_lossy());
                            start.inputs.insert(name.clone(), Value::Image(img));
                        }
                    }
                    start.inputs.extend(
                        b.spec
                            .texts
                            .iter()
                            .map(|(name, t)| (name.clone(), Value::String(t.as_str().into()))),
                    );
                    // code or texts changed: what it was waiting for did not
                    let (missing, access) = self
                        .views
                        .remove(&b.id)
                        .map(|v| (v.missing, v.access))
                        .unwrap_or_default();
                    let live = Rc::new(RefCell::new(start));
                    let (broken, factory) = match built {
                        Ok(def) => (String::new(), self.factory(&b.id, def, live.clone())),
                        Err(e) => (e, ComponentFactory::default()),
                    };
                    self.views.insert(
                        b.id.clone(),
                        View {
                            hash,
                            title: b.spec.title.clone(),
                            spec: Some(b.spec),
                            broken,
                            missing,
                            access,
                            factory,
                            live,
                        },
                    );
                }
            }
        }
    }

    fn factory(
        &self,
        id: &str,
        def: ComponentDefinition,
        live: Rc<RefCell<Live>>,
    ) -> ComponentFactory {
        let press = self.press.clone();
        let id = id.to_string();
        ComponentFactory::new(move |ctx| {
            let inst =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| def.create_embedded(ctx)))
                    .ok()?
                    .ok()?;
            push_icons(&inst);
            let (press, id) = (press.clone(), id.clone());
            let _ = inst.set_callback("press", move |args| {
                if let (Some(Value::String(button)), Some(f)) =
                    (args.first(), press.borrow().clone())
                {
                    f(&id, button);
                }
                Value::Void
            });
            {
                let mut l = live.borrow_mut();
                l.instance = Some(inst.clone_strong());
                l.theme_seen = 0;
                apply_inputs(&mut l);
            }
            Some(inst)
        })
    }

    /// the card data for block `id`, if there is such a block
    pub fn slot(&self, id: &str) -> Option<SlotInfo> {
        self.views.get(id).map(|v| SlotInfo {
            id: id.to_string(),
            title: v.title.clone(),
            broken: v.broken.clone(),
            factory: v.factory.clone(),
            version: v.hash,
            card: v.live.borrow().card.name().to_string(),
            missing: v.missing.clone(),
            access: v.access.clone(),
        })
    }

    /// the plugin block `id` waits for; empty: none
    pub fn set_missing(&mut self, id: &str, plugin: &str) {
        if let Some(v) = self.views.get_mut(id) {
            v.missing = plugin.to_string();
        }
    }

    /// why block `id` has no data, as `Event::BlockData` says it
    pub fn set_access(&mut self, id: &str, access: &str) {
        if let Some(v) = self.views.get_mut(id) {
            v.access = access.to_string();
        }
    }

    /// the button `button` of block `id`, as its spec says
    pub fn button(&self, id: &str, button: &str) -> Option<blocks::Button> {
        self.views
            .get(id)?
            .spec
            .as_ref()?
            .buttons
            .get(button)
            .cloned()
    }

    /// the newest polled values of block `id`
    pub fn set_values(&self, id: &str, values: &serde_json::Value, error: &str, loading: bool) {
        let Some(v) = self.views.get(id) else { return };
        let Some(spec) = &v.spec else { return };
        let mut live = v.live.borrow_mut();
        for (n, val) in field_values(spec, values) {
            live.inputs.insert(n, val);
        }
        live.inputs
            .insert("error".into(), Value::String(error.into()));
        live.inputs.insert("loading".into(), Value::Bool(loading));
        apply_inputs(&mut live);
    }

    /// built-ins and theme, once a tick
    pub fn tick(&self, now: chrono::DateTime<chrono::Local>, app: &AppBits) {
        let bits = builtins(now, app);
        for v in self.views.values() {
            let mut live = v.live.borrow_mut();
            for (n, val) in &bits {
                live.inputs.insert(n.to_string(), val.clone());
            }
            live.inputs.entry("loading".into()).or_insert(Value::Bool(
                !v.spec.as_ref().is_some_and(|s| s.sources.is_empty()),
            ));
            apply_inputs(&mut live);
        }
    }
}

/// ready-made widgets as they look with their made-up data
pub fn preview(views: &mut BlockViews, list: &[blocks::Preset]) {
    views.sync(
        list.iter()
            .map(|p| {
                let spec = p.parsed().map_err(|e| (p.name.clone(), e))?;
                Ok(blocks::Block {
                    id: p.name.clone(),
                    slint: p.slint.clone(),
                    spec,
                })
            })
            .collect(),
    );
    for p in list {
        let sample = p.sample(blocks::lang::current());
        views.set_values(&p.name, sample, "", false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const CODE: &str = r#"import { Big, Theme } from "vynkor";
export component Block inherits Rectangle {
    in property <string> now-time;
    in property <float> temp;
    Rectangle { background: Theme.primary; }
    Big { text: now-time + " " + temp; }
}"#;
    const SPEC: &str = r#"{"title":"Clock","sources":{"s":{"action":"sys_info","every":"1m"}},
        "fields":{"temp":{"from":"s","path":"/t","type":"number"}}}"#;

    fn block(id: &str, code: &str) -> Result<blocks::Block, (String, String)> {
        Ok(blocks::Block {
            id: id.into(),
            spec: blocks::parse_spec(SPEC).unwrap(),
            slint: code.into(),
        })
    }

    #[test]
    fn restorable_only_when_newest_change_had_a_version() {
        use theme::look_change::{BlockBefore, Entry};
        let e = |id: u64, block: &str, slint: Option<&str>| Entry {
            id,
            at: 0,
            by: "assistant".into(),
            summary: String::new(),
            look: None,
            theme: None,
            block: Some(BlockBefore {
                id: block.into(),
                slint: slint.map(String::from),
                spec: None,
                origin: None,
            }),
        };
        // a: v1 created, then replaced → the newest change had a version before it
        // b: existed once, removed, created again → the newest is a creation
        let h = vec![
            e(1, "a", None),
            e(2, "a", Some("v1")),
            e(3, "b", Some("old")),
            e(4, "b", None),
        ];
        assert_eq!(restorable(&h), vec!["a".to_string()]);
    }

    #[test]
    fn builtins_format() {
        let t = chrono::Local
            .with_ymd_and_hms(2026, 12, 9, 14, 5, 0)
            .unwrap();
        let b = builtins(t, &AppBits::default());
        let get = |k: &str| {
            b.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        assert_eq!(get("now-time"), Value::String("14:05".into()));
        assert_eq!(get("now-date"), Value::String("9 December".into()));
        assert_eq!(get("weekday"), Value::String("Wednesday".into()));
        assert_eq!(get("minute"), Value::Number(14.0 * 60.0 + 5.0));
    }

    #[test]
    fn sync_recompiles_only_changed() {
        let count = std::cell::Cell::new(0);
        let compile = |s: &str, spec: &blocks::BlockSpec| {
            count.set(count.get() + 1);
            blocks::compile(s, spec)
        };
        let mut v = BlockViews::default();
        v.sync_with(vec![block("a", CODE), block("b", CODE)], &compile);
        assert_eq!(count.get(), 2);
        v.sync_with(vec![block("a", CODE), block("b", CODE)], &compile);
        assert_eq!(count.get(), 2, "nothing changed");
        let changed = CODE.replace("Big {", "Big { color: red;");
        v.sync_with(vec![block("a", &changed), block("b", CODE)], &compile);
        assert_eq!(count.get(), 3);
        v.sync_with(vec![block("a", &changed)], &compile);
        assert!(v.slot("b").is_none(), "removed block forgotten");
    }

    #[test]
    fn broken_block_gives_broken_slot() {
        let mut v = BlockViews::default();
        v.sync_with(
            vec![
                block("a", "export component Block inherits Rectangle {"),
                Err(("b".into(), "block.json: bad".into())),
            ],
            &blocks::compile,
        );
        let a = v.slot("a").unwrap();
        assert!(!a.broken.is_empty());
        assert_eq!(a.title, "Clock");
        let b = v.slot("b").unwrap();
        assert_eq!(b.broken, "block.json: bad");
        assert_eq!(b.title, "b");
    }

    #[test]
    fn panic_in_compile_becomes_broken() {
        let mut v = BlockViews::default();
        let boom =
            |_: &str, _: &blocks::BlockSpec| -> Result<_, String> { panic!("interpreter bug") };
        v.sync_with(vec![block("a", CODE)], &boom);
        assert!(v.slot("a").unwrap().broken.contains("interpreter bug"));
    }

    #[test]
    fn good_block_slot_is_not_broken() {
        let mut v = BlockViews::default();
        v.sync_with(vec![block("a", CODE)], &blocks::compile);
        assert_eq!(v.slot("a").unwrap().broken, "");
    }

    fn palette() -> HashMap<String, theme::Rgb> {
        [
            "surface-container-low",
            "surface-container",
            "surface-container-high",
            "on-surface",
            "on-surface-variant",
            "outline-variant",
            "primary",
            "on-primary",
            "primary-container",
            "on-primary-container",
            "secondary",
            "on-secondary",
            "secondary-container",
            "on-secondary-container",
            "background",
            "on-background",
        ]
        .iter()
        .enumerate()
        .map(|(i, n)| (n.to_string(), theme::Rgb(i as u8 * 10, 0, 0)))
        .collect()
    }

    fn color_of(v: &[(&str, Value)], name: &str) -> slint::Color {
        match v.iter().find(|(n, _)| *n == name).map(|(_, v)| v) {
            Some(Value::Brush(b)) => b.color(),
            other => panic!("{name}: {other:?}"),
        }
    }

    fn rgb(p: &HashMap<String, theme::Rgb>, n: &str) -> slint::Color {
        let c = p[n];
        slint::Color::from_rgb_u8(c.0, c.1, c.2)
    }

    #[test]
    fn card_colors_follow_the_style() {
        use blocks::CardStyle;
        let p = palette();
        let plain = card_values(CardStyle::Plain, &p);
        assert_eq!(color_of(&plain, "bg"), rgb(&p, "surface-container-low"));
        assert_eq!(color_of(&plain, "ink"), rgb(&p, "on-surface"));
        assert_eq!(color_of(&plain, "accent"), rgb(&p, "primary"));
        let accent = card_values(CardStyle::Accent, &p);
        assert_eq!(color_of(&accent, "bg"), rgb(&p, "primary-container"));
        assert_eq!(color_of(&accent, "ink"), rgb(&p, "on-primary-container"));
        let tonal = card_values(CardStyle::Tonal, &p);
        assert_eq!(color_of(&tonal, "bg"), rgb(&p, "secondary-container"));
        assert_eq!(color_of(&tonal, "ink"), rgb(&p, "on-secondary-container"));
        let outline = card_values(CardStyle::Outline, &p);
        assert_eq!(color_of(&outline, "bg").alpha(), 0);
        let none = card_values(CardStyle::None, &p);
        assert_eq!(color_of(&none, "bg").alpha(), 0);
        assert_eq!(color_of(&none, "ink"), rgb(&p, "on-background"));
        assert!(none
            .iter()
            .any(|(n, v)| *n == "style" && *v == Value::String("none".into())));
    }

    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"><rect width="4" height="3"/></svg>"#;

    #[test]
    fn pictures_load_from_paths() {
        let d = tempfile::tempdir().unwrap();
        let pic = d.path().join("a.svg");
        std::fs::write(&pic, SVG).unwrap();
        let img = load_picture(pic.to_str().unwrap());
        assert_eq!((img.size().width, img.size().height), (4, 3));
        for bad in ["", "relative.svg", "/nope/a.svg", "/etc/hostname"] {
            assert_eq!(load_picture(bad).size().width, 0, "{bad}");
        }
        let spec = blocks::parse_spec(
            r#"{"title":"t","sources":{"s":{"action":"media_status","every":"1m"}},
            "fields":{"cover":{"from":"s","path":"/art","type":"image"}}}"#,
        )
        .unwrap();
        let v = field_values(&spec, &serde_json::json!({ "cover": pic }));
        let Value::Image(i) = &v[0].1 else {
            panic!("{:?}", v[0].1)
        };
        assert_eq!(i.size().width, 4);
    }

    #[test]
    fn spec_pictures_become_inputs() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("0011223344556677.svg"), SVG).unwrap();
        let mut v = BlockViews::default();
        v.set_images_dir(d.path().to_path_buf());
        let code = r#"import { Picture } from "vynkor";
export component Block inherits Rectangle {
    in property <image> cat;
    Picture { source: cat; }
}"#;
        let b = blocks::Block {
            id: "p".into(),
            spec: blocks::parse_spec(
                r#"{"title":"P","card":"accent","images":{"cat":"0011223344556677.svg"}}"#,
            )
            .unwrap(),
            slint: code.into(),
        };
        v.sync_with(vec![Ok(b)], &blocks::compile);
        assert_eq!(v.slot("p").unwrap().card, "accent");
        let live = v.views["p"].live.borrow();
        let Some(Value::Image(i)) = live.inputs.get("cat") else {
            panic!()
        };
        assert_eq!(i.size().height, 3);
    }

    #[test]
    fn values_follow_field_kinds() {
        let spec = blocks::parse_spec(
            r#"{"title":"t","sources":{"s":{"action":"sys_info","every":"1m"}},
            "fields":{"n":{"from":"s","path":"/n","type":"number"},
                      "l":{"from":"s","path":"/l","type":"list","item":{"a":"/a"}}}}"#,
        )
        .unwrap();
        let v = field_values(&spec, &serde_json::json!({"n": 2.5, "l": [{"a": "x"}]}));
        assert_eq!(v[0].0, "l");
        assert_eq!(
            format!("{:?}", v[0].1),
            r#"Value::Model([Value::Struct(Struct({"a": Value::String("x")}))]])"#
        );
        assert_eq!(v[1], ("n".to_string(), Value::Number(2.5)));
        // a missing value is the kind's empty one
        let v = field_values(&spec, &serde_json::json!({}));
        assert_eq!(v[1], ("n".to_string(), Value::Number(0.0)));
    }
}
