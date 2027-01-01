//! Free blocks on the Slint side: blocks on disk → `BlockViews` → the
//! `Blocks` global, aligned with the «Today» cards; presses and the broken
//! card's buttons go out as requests.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use app_ui::blocks_view::{AppBits, BlockViews};
use app_ui::i18n::trf;
use app_ui::link;
use app_ui::sound::{self, Cue};
use blocks::{Button, Screen, SettingsPage};
use ipc_local::{Event, Request, Response};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use theme::look_change::Files;

use crate::{AppWindow, BlockPreset, BlockSlot, Blocks, OwnBlock, StoreState};

/// how often the blocks on disk are looked at again (only changed ones compile)
const RESCAN: Duration = Duration::from_secs(2);
/// how often the built-ins (time, status) are sent
const BUILTINS_EVERY: Duration = Duration::from_millis(500);

/// id, why it is broken, can it go back, version, missing plugin, access
type SlotKey = (String, String, bool, u64, String, String);
/// name, title, about, id of its copy on home, version of the preview
type ShelfRow = (String, String, String, String, u64);
type MakeRequest = fn(String) -> Request;

pub struct BlocksGlue {
    views: RefCell<BlockViews>,
    files: Files,
    handle: tokio::runtime::Handle,
    socket: PathBuf,
    scanned: Cell<Option<Instant>>,
    fed: Cell<Option<Instant>>,
    /// block ids with an earlier version in the history
    restorable: RefCell<Vec<String>>,
    /// what the `Blocks.slots` model was built from; rebuilding it remakes the blocks
    drawn: RefCell<Vec<SlotKey>>,
    slots_dirty: Cell<bool>,
    /// widgets on home and whether their originals moved on
    own: RefCell<Vec<Own>>,
    /// the Store's widgets with made-up data, built one a tick while they are looked at
    shelf: RefCell<Option<Shelf>>,
}

#[derive(Default)]
struct Shelf {
    previews: BlockViews,
    all: Vec<blocks::Preset>,
    built: usize,
    drawn: Vec<ShelfRow>,
    query: SharedString,
    lang: blocks::lang::Lang,
}

#[derive(Clone, PartialEq)]
struct Own {
    id: String,
    title: String,
    /// the ready-made widget it was copied from
    origin: String,
    newer: bool,
}

/// the ready-made widgets a click can add; one that needs a picture is for the assistant
/// and the command line
pub fn offered() -> impl Iterator<Item = blocks::Preset> {
    let all = blocks::Catalog::load(&Files::config()).0;
    all.into_iter().filter(|p| !p.needs_image)
}

fn screen_index(s: Screen) -> i32 {
    match s {
        Screen::Home => 0,
        Screen::Chats => 1,
        Screen::Plugins => 2,
        Screen::Store => 3,
        Screen::Devices => 4,
        Screen::Settings | Screen::SettingsPage(_) => 5,
    }
}

/// the number of a page in `SettingsScreen.group`
fn settings_group(p: SettingsPage) -> i32 {
    match p {
        SettingsPage::General => 0,
        SettingsPage::Look => 1,
        SettingsPage::Home => 2,
        SettingsPage::Voice => 3,
        SettingsPage::Shortcuts => 4,
        SettingsPage::Account => 5,
        SettingsPage::Permissions => 6,
    }
}

impl BlocksGlue {
    pub fn new(window: &AppWindow, handle: tokio::runtime::Handle, socket: PathBuf) -> Rc<Self> {
        let g = Rc::new(BlocksGlue {
            views: RefCell::default(),
            files: Files::config(),
            handle,
            socket,
            scanned: Cell::new(None),
            fed: Cell::new(None),
            restorable: RefCell::default(),
            drawn: RefCell::default(),
            slots_dirty: Cell::new(true),
            own: RefCell::default(),
            shelf: RefCell::default(),
        });
        g.views
            .borrow_mut()
            .set_images_dir(blocks::store::images_dir(&g.files));
        g.wire(window);
        g
    }

    fn send(&self, req: Request) {
        let socket = self.socket.clone();
        self.handle.spawn(async move {
            match link::request(&socket, &req).await {
                Ok(Response::Error { message }) => {
                    tracing::warn!(error = %message, "block request failed")
                }
                Err(e) => tracing::warn!(error = %e, "block request failed"),
                Ok(_) => {}
            }
        });
    }

    /// a change to the widgets: what went wrong is shown beside them
    fn change(self: &Rc<Self>, w: &slint::Weak<AppWindow>, req: Request) {
        let (socket, w) = (self.socket.clone(), w.clone());
        self.handle.spawn(async move {
            let error = match link::request(&socket, &req).await {
                Ok(Response::Error { message }) => message,
                Err(e) => format!("{e:#}"),
                Ok(_) => String::new(),
            };
            if !error.is_empty() {
                tracing::warn!(%error, "widget request failed");
            }
            let _ = w.upgrade_in_event_loop(move |w| {
                w.global::<Blocks>().set_error(error.into());
            });
        });
        self.scanned.set(None);
    }

    fn wire(self: &Rc<Self>, window: &AppWindow) {
        let weak_g = Rc::downgrade(self);
        let weak_w = window.as_weak();
        self.views.borrow().on_press(move |id, button| {
            let (Some(g), Some(w)) = (weak_g.upgrade(), weak_w.upgrade()) else {
                return;
            };
            let b = g.views.borrow().button(id, button);
            sound::play(Cue::Sent);
            match b {
                Some(Button::Open(s)) => {
                    if let Screen::SettingsPage(p) = s {
                        w.set_settings_group(settings_group(p));
                    }
                    w.set_screen(screen_index(s));
                }
                Some(Button::OpenPlugin(slug)) => {
                    w.global::<Blocks>().invoke_open_plugin(slug.into())
                }
                Some(Button::Chat { title, say }) => {
                    w.invoke_chat_named(title.into(), say.unwrap_or_default().into())
                }
                Some(Button::Say { text, speak }) => g.send(Request::Say { text, speak }),
                Some(Button::Refresh) => g.send(Request::BlockRefresh {
                    id: Some(id.to_string()),
                }),
                Some(Button::Action(_)) => g.send(Request::BlockPress {
                    id: id.to_string(),
                    button: button.to_string(),
                }),
                None => tracing::warn!(block = id, button, "block pressed an unknown button"),
            }
        });
        let b = window.global::<Blocks>();
        let to_request: [(&str, MakeRequest); 5] = [
            ("add", |preset| Request::BlockAdd { preset }),
            ("remove", |id| Request::BlockRemove { id }),
            ("allow", |id| Request::BlockAllow { id }),
            ("update", |id| Request::BlockUpdate { id, keep: false }),
            ("keep", |id| Request::BlockUpdate { id, keep: true }),
        ];
        for (what, make) in to_request {
            let (g, w) = (Rc::downgrade(self), window.as_weak());
            let go = move |name: SharedString| {
                if let Some(g) = g.upgrade() {
                    sound::play(Cue::Sent);
                    g.change(&w, make(name.to_string()));
                }
            };
            match what {
                "add" => b.on_add(go),
                "remove" => b.on_remove(go),
                "allow" => b.on_allow(go),
                "update" => b.on_update(go),
                _ => b.on_keep(go),
            }
        }
        let (g, weak) = (Rc::downgrade(self), window.as_weak());
        b.on_merge(move |id| {
            let (Some(g), Some(w)) = (g.upgrade(), weak.upgrade()) else {
                return;
            };
            sound::play(Cue::Sent);
            let title = g
                .own
                .borrow()
                .iter()
                .find(|o| o.id == id.as_str())
                .map_or_else(|| id.to_string(), |o| o.title.clone());
            g.send(Request::Say {
                text: trf(
                    "Update the widget “{}” (block {}) to its new version and keep my changes",
                    &[&title, &id],
                ),
                speak: false,
            });
            w.set_screen(screen_index(Screen::Home));
        });
        let weak = window.as_weak();
        b.on_browse(move || {
            if let Some(w) = weak.upgrade() {
                let st = w.global::<StoreState>();
                st.invoke_select("".into());
                st.invoke_pick_view(3);
                w.set_screen(screen_index(Screen::Store));
            }
        });
        let weak = window.as_weak();
        b.on_open_plugin(move |slug| {
            if let Some(w) = weak.upgrade() {
                w.global::<StoreState>().invoke_select(slug);
                w.set_screen(screen_index(Screen::Store));
            }
        });
        let g = Rc::downgrade(self);
        b.on_restore(move |id| {
            let Some(g) = g.upgrade() else { return };
            let newest = theme::look_change::history(&g.files)
                .into_iter()
                .rev()
                .find(|e| e.block.as_ref().is_some_and(|b| b.id == id.as_str()));
            match newest.map(|e| theme::look_change::restore(&g.files, e.id)) {
                Some(Ok(_)) => sound::play(Cue::Done),
                Some(Err(e)) => {
                    tracing::warn!(error = %format!("{e:#}"), "cannot bring the block back");
                    sound::play(Cue::Error);
                }
                None => {}
            }
            g.scanned.set(None);
        });
    }

    /// values the app polled for a block
    pub fn apply_event(&self, ev: &Event) {
        if let Event::BlockData {
            id,
            values,
            error,
            loading,
            missing,
            access,
        } = ev
        {
            let mut views = self.views.borrow_mut();
            views.set_values(id, values, error, *loading);
            views.set_missing(id, missing);
            views.set_access(id, access);
            self.slots_dirty.set(true);
        }
        if let Event::Look { .. } = ev {
            // a block change or its undo: look again now
            self.scanned.set(None);
        }
    }

    /// once a tick: rescan now and then, feed built-ins, keep the slots aligned with `cards`
    pub fn poll(&self, w: &AppWindow, cards: &[SharedString], cards_changed: bool) {
        let now = Instant::now();
        let scan = self.scanned.get().is_none_or(|t| now - t >= RESCAN);
        if scan {
            self.scanned.set(Some(now));
            let list = blocks::store::list(&self.files);
            self.show_own(w, &list);
            self.views.borrow_mut().sync(list);
            let ids = app_ui::blocks_view::restorable(&theme::look_change::history(&self.files));
            *self.restorable.borrow_mut() = ids;
        }
        let feed = self.fed.get().is_none_or(|t| now - t >= BUILTINS_EVERY);
        if feed {
            self.fed.set(Some(now));
            let app = AppBits {
                status: w.get_status().to_string(),
                last_reply: w.get_last_reply().to_string(),
                last_chat_title: w.get_last_chat_title().to_string(),
            };
            self.views.borrow().tick(chrono::Local::now(), &app);
        }
        if w.get_screen() == screen_index(Screen::Store) && w.global::<StoreState>().get_view() == 3
        {
            self.show_shelf(w, scan, feed);
        } else {
            self.close_shelf(w);
        }
        let dirty = self.slots_dirty.replace(false);
        if !dirty && !cards_changed && !scan {
            return;
        }
        let views = self.views.borrow();
        let restorable = self.restorable.borrow();
        let slots: Vec<(Option<app_ui::blocks_view::SlotInfo>, bool)> = cards
            .iter()
            .map(|c| {
                let slot = c.strip_prefix("block:").and_then(|id| views.slot(id));
                let can = slot.as_ref().is_some_and(|s| restorable.contains(&s.id));
                (slot, can)
            })
            .collect();
        let key: Vec<SlotKey> = slots
            .iter()
            .map(|(s, can)| match s {
                Some(s) => (
                    s.id.clone(),
                    s.broken.clone(),
                    *can,
                    s.version,
                    s.missing.clone(),
                    s.access.clone(),
                ),
                None => Default::default(),
            })
            .collect();
        if *self.drawn.borrow() == key {
            return;
        }
        let rows: Vec<BlockSlot> = slots
            .into_iter()
            .map(|(s, can)| match s {
                Some(s) => BlockSlot {
                    id: s.id.into(),
                    title: s.title.into(),
                    broken: s.broken.into(),
                    can_restore: can,
                    factory: s.factory,
                    card: s.card.into(),
                    missing: s.missing.into(),
                    access: s.access.into(),
                },
                None => BlockSlot::default(),
            })
            .collect();
        w.global::<Blocks>()
            .set_slots(ModelRc::new(VecModel::from(rows)));
        drop(views);
        *self.drawn.borrow_mut() = key;
    }

    /// the list in Settings
    fn show_own(&self, w: &AppWindow, list: &[Result<blocks::Block, (String, String)>]) {
        let catalog = blocks::Catalog::load(&self.files);
        let own: Vec<Own> = list
            .iter()
            .map(|b| {
                let (id, title) = match b {
                    Ok(b) => (b.id.clone(), b.spec.title.clone()),
                    Err((id, _)) => (id.clone(), id.clone()),
                };
                let status = blocks::origin::status(&self.files, &catalog, &id);
                Own {
                    // an unchanged copy updates by itself
                    newer: status
                        .as_ref()
                        .is_some_and(|s| s.changed && s.newer.is_some()),
                    origin: status.map(|s| s.origin.name).unwrap_or_default(),
                    id,
                    title,
                }
            })
            .collect();
        if *self.own.borrow() == own {
            return;
        }
        let rows: Vec<OwnBlock> = own
            .iter()
            .map(|o| OwnBlock {
                id: o.id.as_str().into(),
                title: o.title.as_str().into(),
                newer: o.newer,
            })
            .collect();
        w.global::<Blocks>()
            .set_own(ModelRc::new(VecModel::from(rows)));
        *self.own.borrow_mut() = own;
    }

    /// Both the Slint model and the factories retain compiled preview components.
    pub fn close_shelf(&self, w: &AppWindow) {
        if self.shelf.borrow_mut().take().is_some() {
            w.global::<Blocks>().set_presets(ModelRc::default());
        }
    }

    fn show_shelf(&self, w: &AppWindow, scan: bool, feed: bool) {
        let mut state = self.shelf.borrow_mut();
        let opening = state.is_none();
        let shelf = state.get_or_insert_with(Shelf::default);
        let lang = blocks::lang::current();
        let query = w.global::<StoreState>().get_query();
        let reload = opening || scan || lang != shelf.lang;
        if reload {
            shelf.all = offered().collect();
            shelf.lang = lang;
        }
        let building = shelf.built < shelf.all.len();
        if reload || building {
            // Compile one additional preview per tick, then stop parsing specs.
            shelf.built = (shelf.built + 1).min(shelf.all.len());
            app_ui::blocks_view::preview(&mut shelf.previews, &shelf.all[..shelf.built]);
        }
        if feed || reload || building {
            shelf
                .previews
                .tick(chrono::Local::now(), &AppBits::default());
        }
        if !reload && !building && shelf.query == query {
            return;
        }
        shelf.query = query;
        let query = shelf.query.to_lowercase();
        let own = self.own.borrow();
        let shown: Vec<ShelfRow> = shelf
            .all
            .iter()
            .map(|p| (p, p.title(), p.about()))
            .filter(|(p, title, about)| {
                [p.name.as_str(), title, about]
                    .iter()
                    .any(|t| t.to_lowercase().contains(query.trim()))
            })
            .map(|(p, title, about)| {
                let home = own.iter().find(|o| o.origin == p.name);
                let home = home.map(|o| o.id.clone()).unwrap_or_default();
                let version = shelf.previews.slot(&p.name).map_or(0, |s| s.version);
                (p.name.clone(), title, about.to_string(), home, version)
            })
            .collect();
        if shelf.drawn == shown {
            return;
        }
        let rows: Vec<BlockPreset> = shown
            .iter()
            .map(|(name, title, about, home, _)| {
                let slot = shelf.previews.slot(name).filter(|s| s.broken.is_empty());
                BlockPreset {
                    name: name.as_str().into(),
                    title: title.as_str().into(),
                    about: about.as_str().into(),
                    on_home: home.as_str().into(),
                    ready: slot.is_some(),
                    card: slot
                        .as_ref()
                        .map(|s| s.card.as_str().into())
                        .unwrap_or_default(),
                    factory: slot.map(|s| s.factory).unwrap_or_default(),
                }
            })
            .collect();
        w.global::<Blocks>()
            .set_presets(ModelRc::new(VecModel::from(rows)));
        shelf.drawn = shown;
    }
}
