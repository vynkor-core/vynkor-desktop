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

#[derive(Default)]
struct State {
    /// the places while they are changed, not saved yet
    draft: Option<Places>,
    landing: Option<(String, Cell)>,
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
        h.on_drop(with(|g, w| {
            let mut s = g.state.borrow_mut();
            if let (Some((name, cell)), Some(draft)) = (s.landing.take(), s.draft.as_mut()) {
                draft.insert(name, cell);
            }
            w.global::<HomeGrid>().set_landing(HomeItem::default());
        }));
        type Rule = fn(&Places, &str, i32, i32) -> Option<Cell>;
        let held = |rule: Rule| {
            let (g, w) = (self.clone(), window.as_weak());
            move |name: SharedString, a: i32, b: i32| {
                let Some(w) = w.upgrade() else { return };
                let mut s = g.state.borrow_mut();
                let Some(c) = s.draft.as_ref().and_then(|d| rule(d, &name, a, b)) else {
                    return;
                };
                s.landing = Some((name.to_string(), c));
                let landing = item(name, SharedString::new(), c, 0);
                w.global::<HomeGrid>().set_landing(landing);
            }
        };
        h.on_move(held(grid::moved));
        h.on_resize(held(grid::resized));
        let g = self.clone();
        h.on_measured(move |name, px| {
            g.state.borrow_mut().measured.insert(name.into(), px);
        });
    }

    fn start(&self, w: &AppWindow) {
        let look = look_of(w);
        if look.home_layout == theme::HomeLayout::Free {
            self.state.borrow_mut().draft = Some(grid::arranged(&look).places);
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
        (s.draft, s.landing) = (None, None);
        let h = w.global::<HomeGrid>();
        h.set_landing(HomeItem::default());
        h.set_editing(false);
    }

    fn done(&self, w: &AppWindow) {
        let Some(places) = self.state.borrow().draft.clone() else {
            return;
        };
        let json = grid::to_json(&self.shown(w, places).places).to_string();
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
        let draft = self.state.borrow().draft.clone();
        if w.get_screen() != 0
            || (draft.is_none() && w.global::<Look>().get_home_layout() != "free")
        {
            return;
        }
        let places = draft.unwrap_or_else(|| look_of(w).places);
        let a = self.shown(w, places);
        let rows: Vec<HomeItem> = a
            .places
            .iter()
            .map(|(name, c)| {
                let slot = match name.as_str() {
                    grid::HELLO | grid::ORB => 0,
                    _ => cards
                        .iter()
                        .position(|k| k == name)
                        .map_or(-1, |i| i as i32),
                };
                item(name.into(), title(w, name), *c, slot)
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
