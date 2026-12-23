//! Free blocks on the Slint side: blocks on disk → `BlockViews` → the
//! `Blocks` global, aligned with the «Today» cards; presses and the broken
//! card's buttons go out as requests.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use app_ui::blocks_view::{AppBits, BlockViews};
use app_ui::link;
use app_ui::sound::{self, Cue};
use blocks::{Button, Screen};
use ipc_local::{Event, Request, Response};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use theme::look_change::Files;

use crate::{AppWindow, BlockPreset, BlockSlot, Blocks};

/// how often the blocks on disk are looked at again (only changed ones compile)
const RESCAN: Duration = Duration::from_secs(2);
/// how often the built-ins (time, status) are sent
const BUILTINS_EVERY: Duration = Duration::from_millis(500);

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
    drawn: RefCell<Vec<(String, String, bool, u64)>>,
}

fn screen_index(s: Screen) -> i32 {
    match s {
        Screen::Home => 0,
        Screen::Chats => 1,
        Screen::Plugins => 2,
        Screen::Store => 3,
        Screen::Devices => 4,
        Screen::Settings => 5,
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
                Some(Button::Open(s)) => w.set_screen(screen_index(s)),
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
        // presets a click can add; one that needs a picture is for the CLI and
        // the assistant
        let presets: Vec<BlockPreset> = blocks::PRESETS
            .iter()
            .filter(|p| !p.needs_image)
            .map(|p| BlockPreset {
                name: p.name.into(),
                title: p.parsed_spec().title.into(),
                about: p.about.into(),
            })
            .collect();
        b.set_presets(ModelRc::new(VecModel::from(presets)));
        let g = Rc::downgrade(self);
        b.on_add(move |name| {
            if let Some(g) = g.upgrade() {
                sound::play(Cue::Sent);
                g.send(Request::BlockAdd {
                    preset: name.to_string(),
                });
                g.scanned.set(None);
            }
        });
        let g = Rc::downgrade(self);
        b.on_remove(move |id| {
            if let Some(g) = g.upgrade() {
                g.send(Request::BlockRemove { id: id.to_string() });
                g.scanned.set(None);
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
        } = ev
        {
            self.views.borrow().set_values(id, values, error, *loading);
        }
        if let Event::Look { .. } = ev {
            // a block change or its undo: look again now
            self.scanned.set(None);
        }
    }

    /// once a tick: rescan now and then, feed built-ins, keep the slots aligned with `cards`
    pub fn poll(&self, w: &AppWindow, cards: &[SharedString]) {
        let now = Instant::now();
        if self.scanned.get().is_none_or(|t| now - t >= RESCAN) {
            self.scanned.set(Some(now));
            self.views
                .borrow_mut()
                .sync(blocks::store::list(&self.files));
            let ids = app_ui::blocks_view::restorable(&theme::look_change::history(&self.files));
            *self.restorable.borrow_mut() = ids;
        }
        if self.fed.get().is_none_or(|t| now - t >= BUILTINS_EVERY) {
            self.fed.set(Some(now));
            let app = AppBits {
                status: w.get_status().to_string(),
                last_reply: w.get_last_reply().to_string(),
                last_chat_title: w.get_last_chat_title().to_string(),
            };
            self.views.borrow().tick(chrono::Local::now(), &app);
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
        let key: Vec<(String, String, bool, u64)> = slots
            .iter()
            .map(|(s, can)| match s {
                Some(s) => (s.id.clone(), s.broken.clone(), *can, s.version),
                None => (String::new(), String::new(), false, 0),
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
                },
                None => BlockSlot::default(),
            })
            .collect();
        w.global::<Blocks>()
            .set_slots(ModelRc::new(VecModel::from(rows)));
        drop(views);
        *self.drawn.borrow_mut() = key;
    }
}
