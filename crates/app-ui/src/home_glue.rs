//! The free home screen on the Slint side: the places from `look.json` → `HomeGrid`, and
//! moving things with the mouse. The rules are in `theme::grid`; nothing is written until
//! «Done».

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use theme::grid::{self, Arranged, Cell, Places};
use theme::look_change::{Change, Files};

use crate::i18n::tr;
use crate::ui::{AppWindow, Blocks, HomeGrid, HomeItem, Look};

/// the space between two things, as in home_screen.slint
const GAP: f32 = 12.0;

/// the things in their cells and the px of the grid's lines, across and down
type Laid = (Places, Vec<f32>, Vec<f32>);
/// px a card needs: the least width, the height
type Need = (f32, f32);

#[derive(Default)]
struct State {
    /// the places while they are changed, not saved yet
    draft: Option<Places>,
    /// while something is held: it in its new place, the others stepped aside
    preview: Option<Places>,
    /// what each card on the grid needs now
    needs: HashMap<String, Need>,
    /// the most each has needed on this screen. A card moved aside gets another width and
    /// so another height; going by the latest alone, two layouts could take turns forever
    most: HashMap<String, Need>,
    /// the cell and the places `most` was gathered for
    seen: ((f32, f32), Places),
    /// the last layout and what it was worked out from
    laid: Option<(Places, Vec<Need>, Laid)>,
    /// px heights of the cards in the «Today» column
    measured: HashMap<String, f32>,
}

pub struct HomeGlue {
    files: Files,
    state: RefCell<State>,
}

/// the look as the window has it
fn look_of(w: &AppWindow) -> theme::Look {
    let g = w.global::<Look>();
    let places = serde_json::from_str(&w.global::<HomeGrid>().get_places()).unwrap_or_default();
    theme::Look {
        cards: g
            .get_cards()
            .iter()
            .filter_map(|c| c.parse().ok())
            .collect(),
        places: grid::parse_lenient(&places).0,
        home_layout: g
            .get_home_layout()
            .parse()
            .unwrap_or(theme::HomeLayout::Split),
        today: g.get_today().parse().unwrap_or(theme::TodaySide::Right),
        ..theme::Look::default()
    }
}

fn title(w: &AppWindow, name: &str) -> SharedString {
    match name {
        grid::HELLO => tr("Greeting").into(),
        grid::ORB => tr("Voice button").into(),
        "suggest" => tr("Try asking").into(),
        "reply" => tr("Last answer").into(),
        "last_chat" => tr("Last chat").into(),
        _ => {
            let id = name.strip_prefix("block:").unwrap_or(name);
            let own = w.global::<Blocks>().get_own();
            let found = own.iter().find(|b| b.id == id).map(|b| b.title);
            found.unwrap_or_else(|| id.into())
        }
    }
}

fn item(name: SharedString, title: SharedString, c: Cell, slot: i32) -> HomeItem {
    let [x, y, w, h] = [c.x, c.y, c.w, c.h].map(i32::from);
    HomeItem {
        name,
        title,
        x,
        y,
        w,
        h,
        slot,
        ..HomeItem::default()
    }
}

impl HomeGlue {
    pub fn new(window: &AppWindow, files: Files) -> Rc<Self> {
        let g = Rc::new(HomeGlue {
            files,
            state: RefCell::default(),
        });
        g.wire(window);
        g
    }

    fn wire(self: &Rc<Self>, window: &AppWindow) {
        let h = window.global::<HomeGrid>();
        let with = |f: fn(&HomeGlue, &AppWindow)| {
            let (g, w) = (self.clone(), window.as_weak());
            move || {
                if let Some(w) = w.upgrade() {
                    f(&g, &w);
                }
            }
        };
        h.on_start(with(|g, w| g.start(w)));
        h.on_done(with(|g, w| g.done(w)));
        h.on_cancel(with(|g, w| g.stop(w)));
        h.on_reset(with(|g, w| g.columns(w)));
        h.on_tidy(with(|g, _| {
            let mut s = g.state.borrow_mut();
            s.draft = s.draft.as_ref().map(grid::tidied);
        }));
        h.on_drop(with(|g, _| {
            let mut s = g.state.borrow_mut();
            if let Some(p) = s.preview.take() {
                s.draft = Some(p);
            }
        }));
        let (g, w) = (self.clone(), window.as_weak());
        h.on_move(move |name, x, y| {
            if let Some(w) = w.upgrade() {
                g.held(&w, |d, least| grid::moved(d, &name, x, y, least));
            }
        });
        let (g, w) = (self.clone(), window.as_weak());
        h.on_pull(move |name, left, top, right, bottom| {
            if let Some(w) = w.upgrade() {
                let by = [left, top, right, bottom];
                g.held(&w, |d, least| grid::pulled(d, &name, by, least));
            }
        });
        let g = self.clone();
        h.on_needs(move |name, wide, tall| {
            let mut s = g.state.borrow_mut();
            let most = s.most.entry(name.to_string()).or_default();
            *most = (most.0.max(wide), most.1.max(tall));
            s.needs.insert(name.into(), (wide, tall));
        });
        let g = self.clone();
        h.on_measured(move |name, px| {
            g.state.borrow_mut().measured.insert(name.into(), px);
        });
    }

    /// the least size of a thing in cells of this window
    fn least(&self, w: &AppWindow) -> impl Fn(&str) -> (u8, u8) {
        let h = w.global::<HomeGrid>();
        let (col, row) = (h.get_col_px().max(1.0), h.get_row_px().max(1.0));
        let needs = {
            let s = self.state.borrow();
            if s.draft.is_some() { &s.needs } else { &s.most }.clone()
        };
        // the lines give way by a part of a cell, see `laid`
        let cells = |px: f32, one: f32| ((px + GAP) / one).round().clamp(0.0, 12.0) as u8;
        move |name| {
            let px = needs.get(name).copied().unwrap_or_default();
            (cells(px.0, col), cells(px.1, row))
        }
    }

    /// always from the places before the drag: who stepped aside comes back
    fn held(&self, w: &AppWindow, rule: impl Fn(&Places, grid::Least) -> Option<Places>) {
        let least = self.least(w);
        let mut s = self.state.borrow_mut();
        // no way to stand there: it stays where it was last
        if let Some(p) = s.draft.as_ref().and_then(|d| rule(d, &least)) {
            s.preview = Some(p);
        }
    }

    /// `places` with room for what every card says: first the lines of the grid give way,
    /// then the neighbours. Worked out again only when something changed
    fn laid(&self, w: &AppWindow, places: Places) -> Laid {
        let h = w.global::<HomeGrid>();
        let seen = ((h.get_col_px(), h.get_row_px()), places);
        {
            let mut s = self.state.borrow_mut();
            if s.seen != seen {
                s.most = s.needs.clone();
                s.seen = seen.clone();
            }
        }
        let ((col, row), places) = seen;
        let least = self.least(w);
        let mut s = self.state.borrow_mut();
        let most = s.most.clone();
        let need = |n: &str| most.get(n).copied().unwrap_or_default();
        let sizes: Vec<_> = places.keys().map(|n| need(n)).collect();
        if let Some((_, _, out)) = s
            .laid
            .as_ref()
            .filter(|(p, z, _)| *p == places && *z == sizes)
        {
            return out.clone();
        }
        let lines = |p: &Places| {
            let across: Vec<_> = p.iter().map(|(n, c)| (c.x, c.w, need(n).0 + GAP)).collect();
            let down: Vec<_> = p.iter().map(|(n, c)| (c.y, c.h, need(n).1 + GAP)).collect();
            let (xs, x_fits) = grid::lines(&across, 12, col * 12.0);
            let (ys, y_fits) = grid::lines(&down, 12, row * 12.0);
            (xs, ys, x_fits && y_fits)
        };
        let (mut xs, mut ys, fits) = lines(&places);
        let mut now = places.clone();
        if !fits {
            now = grid::tidied(&grid::settled(&places, &least));
            (xs, ys, _) = lines(&now);
        }
        let out = (now, xs, ys);
        s.laid = Some((places, sizes, out.clone()));
        out
    }

    fn start(&self, w: &AppWindow) {
        let look = look_of(w);
        if look.home_layout == theme::HomeLayout::Free {
            let places = grid::arranged(&look).places;
            self.state.borrow_mut().draft = Some(places);
        } else {
            self.columns(w);
        }
        w.global::<HomeGrid>().set_editing(true);
    }

    /// the draft becomes the usual two columns
    fn columns(&self, w: &AppWindow) {
        let row = w.global::<HomeGrid>().get_row_px().max(1.0);
        let mut s = self.state.borrow_mut();
        let rows = |name: &str| match s.measured.get(name) {
            Some(px) => ((px + GAP) / row).ceil().clamp(2.0, 12.0) as u8,
            None => 3,
        };
        let places = grid::from_columns(&look_of(w), &rows).places;
        s.draft = Some(places);
    }

    fn stop(&self, w: &AppWindow) {
        let mut s = self.state.borrow_mut();
        (s.draft, s.preview) = (None, None);
        w.global::<HomeGrid>().set_editing(false);
    }

    fn done(&self, w: &AppWindow) {
        let Some(places) = self.state.borrow().draft.clone() else {
            return;
        };
        let places = self.shown(w, places).places;
        let json = grid::to_json(&places).to_string();
        let change = Change {
            set: vec![
                ("home.places".into(), json.clone()),
                ("home.layout".into(), "free".into()),
            ],
            ..Change::default()
        };
        let summary = tr("Home rearranged");
        match theme::look_change::apply(&self.files, &change, "you", &summary) {
            Ok(_) => {
                // the file's watcher says the same a moment later
                w.global::<HomeGrid>().set_places(json.into());
                w.global::<Look>().set_home_layout("free".into());
                self.stop(w);
            }
            Err(e) => tracing::warn!(error = %format!("{e:#}"), "the home screen was not saved"),
        }
    }

    fn shown(&self, w: &AppWindow, places: Places) -> Arranged {
        grid::arranged(&theme::Look {
            places,
            ..look_of(w)
        })
    }

    /// once a tick; `cards`: what `Blocks.slots` is aligned with
    pub fn poll(&self, w: &AppWindow, cards: &[SharedString]) {
        let h = w.global::<HomeGrid>();
        if h.get_editing() && w.get_screen() != 0 {
            self.stop(w);
        }
        let draft = {
            let s = self.state.borrow();
            s.preview.clone().or_else(|| s.draft.clone())
        };
        let editing = draft.is_some();
        if w.get_screen() != 0
            || (draft.is_none() && w.global::<Look>().get_home_layout() != "free")
        {
            return;
        }
        // Parse the saved grid once, even when there is no editing draft.
        let mut look = look_of(w);
        if let Some(places) = draft {
            look.places = places;
        }
        let a = grid::arranged(&look);
        let slot = |name: &str| match name {
            grid::HELLO | grid::ORB => 0,
            _ => cards
                .iter()
                .position(|k| k == name)
                .map_or(-1, |i| i as i32),
        };
        let (places, xs, ys) = if editing {
            let even = |px: f32| (0..=12).map(|k| px * k as f32).collect();
            (a.places, even(h.get_col_px()), even(h.get_row_px()))
        } else {
            self.laid(w, grid::without(&a.places, &|n| slot(n) < 0))
        };
        let rows: Vec<HomeItem> = places
            .iter()
            .map(|(name, c)| {
                let side = |l: &[f32], at: u8, len: u8| {
                    let (a, b) = (l[usize::from(at)], l[usize::from(at + len)]);
                    (a.round(), (b - GAP).round() - a.round())
                };
                let ((left, wide), (top, tall)) = (side(&xs, c.x, c.w), side(&ys, c.y, c.h));
                HomeItem {
                    left,
                    top,
                    wide,
                    tall,
                    ..item(name.into(), title(w, name), *c, slot(name))
                }
            })
            .collect();
        show(&h, rows);
        let lost: Vec<_> = a.no_room.iter().map(|n| title(w, n).to_string()).collect();
        h.set_no_room(lost.join(", ").into());
    }
}

/// the same things: only what moved is written, so widgets are not built anew
fn show(h: &HomeGrid, rows: Vec<HomeItem>) {
    let old = h.get_items();
    if old
        .iter()
        .map(|i| i.name)
        .ne(rows.iter().map(|i| i.name.clone()))
    {
        h.set_items(ModelRc::new(VecModel::from(rows)));
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if old.row_data(i).as_ref() != Some(&row) {
            old.set_row_data(i, row);
        }
    }
}
