//! The Store screen on the Slint side: callbacks in, `StoreModel` in the
//! middle, properties out.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

use app_ui::groups;
use app_ui::link;
use app_ui::sets;
use app_ui::sound;
use app_ui::store::{self, StoreModel};
use ipc_local::{Request, Response};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{AppWindow, StoreGroup, StoreItemData, StoreSectionData, StoreSet, StoreState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    List(u64),
    Runtime(u64),
    Change,
    Restart,
}

pub struct StoreGlue {
    model: RefCell<StoreModel>,
    handle: tokio::runtime::Handle,
    socket: PathBuf,
    tx: mpsc::Sender<(Op, Response)>,
    rx: mpsc::Receiver<(Op, Response)>,
    /// the screen was on show at the last poll
    shown: std::cell::Cell<bool>,
    list_generation: std::cell::Cell<u64>,
    /// what was drawn last; redrawing an unchanged list would reset its scroll
    drawn: RefCell<Option<StoreModel>>,
}

impl StoreGlue {
    pub fn new(window: &AppWindow, handle: tokio::runtime::Handle, socket: PathBuf) -> Rc<Self> {
        let (tx, rx) = mpsc::channel();
        let g = Rc::new(StoreGlue {
            model: RefCell::default(),
            handle,
            socket,
            tx,
            rx,
            shown: std::cell::Cell::new(false),
            list_generation: std::cell::Cell::new(0),
            drawn: RefCell::default(),
        });
        g.wire(window);
        g
    }

    fn send(&self, op: Op, req: Request) {
        let (socket, tx) = (self.socket.clone(), self.tx.clone());
        self.handle.spawn(async move {
            let resp = link::request(&socket, &req)
                .await
                .unwrap_or_else(|e| Response::Error {
                    message: format!("cannot reach the app: {e}"),
                });
            let _ = tx.send((op, resp));
        });
    }

    fn list(&self, refresh: bool) {
        let req = self.model.borrow_mut().list_request(refresh);
        let generation = self.list_generation.get().wrapping_add(1);
        self.list_generation.set(generation);
        self.send(Op::List(generation), req);
        self.send(
            Op::Runtime(generation),
            app_ui::plugins::list_request(app_ui::plugins::LOCAL),
        );
    }

    /// «Update all» goes on with the next plugin
    fn next_update(&self) {
        let req = self.model.borrow_mut().next_update();
        if let Some(req) = req {
            self.send(Op::Change, req);
        }
    }

    fn wire(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<StoreState>();
        let g = self.clone();
        st.on_search(move |q| g.model.borrow_mut().query = q.to_string());
        let g = self.clone();
        st.on_pick_group(move |c| g.model.borrow_mut().group = c.to_string());
        let g = self.clone();
        st.on_pick_view(move |v| g.model.borrow_mut().set_view(v));
        let g = self.clone();
        st.on_refresh(move || g.list(true));
        let g = self.clone();
        st.on_select(move |slug| {
            let mut model = g.model.borrow_mut();
            model.selected = (!slug.is_empty()).then(|| slug.to_string());
        });
        let g = self.clone();
        st.on_press(move |slug| {
            let req = g.model.borrow_mut().press(&slug);
            if let Some(req) = req {
                g.send(Op::Change, req);
            }
        });
        let g = self.clone();
        st.on_press_set(move |id| g.model.borrow_mut().press_set(&id));
        let g = self.clone();
        st.on_accept_consent(move || {
            let req = g.model.borrow_mut().accept_consent();
            if let Some(req) = req {
                g.send(Op::Change, req);
            }
        });
        let g = self.clone();
        st.on_confirm_remove(move || {
            let req = g.model.borrow_mut().confirm_removal();
            if let Some(req) = req {
                g.send(Op::Change, req);
            }
        });
        let g = self.clone();
        st.on_cancel_dialog(move || {
            g.model.borrow_mut().cancel_dialog();
            g.next_update();
        });
        let g = self.clone();
        st.on_update_all(move || {
            let req = g.model.borrow_mut().update_all();
            if let Some(req) = req {
                g.send(Op::Change, req);
            }
        });
        let g = self.clone();
        st.on_install_base(move || {
            let req = g.model.borrow_mut().install_base();
            if let Some(req) = req {
                g.send(Op::Change, req);
            }
        });
        let g = self.clone();
        st.on_restart(move || g.send(Op::Restart, Request::Restart));
    }

    /// answers in, properties out; the catalog is read when the screen opens
    pub fn poll(&self, w: &AppWindow, on_show: bool) {
        let entered = on_show && !self.shown.get();
        if entered {
            let idle = !self.model.borrow().loading;
            if idle {
                self.list(false);
            }
        }
        // The next visit redraws the catalog. Do not retain a full second
        // copy of it or compare the two snapshots while the Store is closed.
        if !on_show && self.shown.get() {
            self.drawn.borrow_mut().take();
        }
        self.shown.set(on_show);
        while let Ok((op, resp)) = self.rx.try_recv() {
            match op {
                Op::List(generation) if generation == self.list_generation.get() => {
                    self.model.borrow_mut().apply_list(resp);
                }
                Op::List(_) => {}
                Op::Change => {
                    let cue = match &resp {
                        Response::Ok { .. } => Some(sound::Cue::Done),
                        Response::Error { .. } => Some(sound::Cue::Error),
                        _ => None,
                    };
                    if let Some(c) = cue {
                        sound::play(c);
                    }
                    let reload = self.model.borrow_mut().apply_op(resp);
                    self.next_update();
                    if reload {
                        self.list(false);
                    }
                }
                Op::Runtime(generation) => {
                    if generation == self.list_generation.get() {
                        self.model.borrow_mut().runtime =
                            Some(app_ui::plugins::rows_from(Ok(resp)));
                    }
                }
                Op::Restart => {
                    if let Response::Error { message } = resp {
                        self.model.borrow_mut().error = message;
                    }
                }
            }
        }
        if on_show && self.drawn.borrow().as_ref() != Some(&*self.model.borrow()) {
            self.render(w);
            *self.drawn.borrow_mut() = Some(self.model.borrow().clone());
        }
    }

    fn render(&self, w: &AppWindow) {
        let m = self.model.borrow();
        let st = w.global::<StoreState>();
        let item_data = |i: &store::Item| {
            let (name, summary) = store::catalog_copy(i);
            StoreItemData {
                slug: i.slug.as_str().into(),
                name: name.into(),
                summary: summary.into(),
                description: i.description.as_str().into(),
                category: store::category_label(&i.category).into(),
                group: store::group(i).into(),
                version: i.version.as_str().into(),
                status: if i.status == "stable" {
                    ""
                } else {
                    i.status.as_str()
                }
                .into(),
                state: m.runtime_text(i).into(),
                action: store::action(i).label().into(),
                action_kind: store::action(i).kind().into(),
                busy: m.busy.as_deref() == Some(i.slug.as_str()),
            }
        };
        let selected = m
            .selected
            .as_ref()
            .and_then(|slug| m.items.iter().find(|item| &item.slug == slug));
        st.set_detail(selected.map(item_data).unwrap_or_default());
        st.set_scenario_hint(
            selected
                .map(|item| m.scenario_text(item))
                .unwrap_or_default()
                .into(),
        );
        st.set_permissions(ModelRc::new(VecModel::from(
            selected
                .into_iter()
                .flat_map(|item| &item.permissions)
                .map(|permission| SharedString::from(store::permission_label(permission)))
                .collect::<Vec<_>>(),
        )));
        let sections: Vec<StoreSectionData> = m
            .sections()
            .into_iter()
            .map(|(key, items)| StoreSectionData {
                title: groups::title(key).into(),
                items: ModelRc::new(VecModel::from(
                    items.into_iter().map(item_data).collect::<Vec<_>>(),
                )),
            })
            .collect();
        st.set_sections(ModelRc::new(VecModel::from(sections)));
        let working_set = m.batch.as_ref().map_or("", |b| b.set);
        let sets: Vec<StoreSet> = m
            .sets()
            .map(|set| {
                let items = m.set_items(set);
                let names: Vec<String> = items.iter().map(|i| store::catalog_copy(i).0).collect();
                let have = items.iter().filter(|i| i.installed.is_some()).count();
                StoreSet {
                    id: set.id.into(),
                    title: sets::title(set.id).into(),
                    contents: names.join(", ").into(),
                    have: have as i32,
                    total: items.len() as i32,
                    busy: working_set == set.id,
                }
            })
            .collect();
        st.set_sets(ModelRc::new(VecModel::from(sets)));
        let chips = m.groups();
        let in_view: usize = chips.iter().map(|(_, n)| n).sum();
        st.set_groups(ModelRc::new(VecModel::from(
            chips
                .into_iter()
                .map(|(key, count)| StoreGroup {
                    key: key.into(),
                    label: groups::title(key).into(),
                    count: count as i32,
                })
                .collect::<Vec<_>>(),
        )));
        st.set_group(m.group.as_str().into());
        st.set_view(m.view);
        let (installed, updates) = m.counts();
        let catalog = match m.view {
            0 => in_view,
            _ => m.items.iter().filter(|i| i.status != "deprecated").count(),
        };
        st.set_counts(ModelRc::new(VecModel::from(vec![
            catalog as i32,
            installed as i32,
            updates as i32,
            crate::blocks_glue::offered().count() as i32,
        ])));
        st.set_base_missing(m.missing_base() as i32);
        st.set_query(m.query.as_str().into());
        st.set_phase(if m.loaded {
            1
        } else if m.loading {
            0
        } else {
            2
        });
        st.set_working(m.busy.is_some());
        st.set_updating(m.batch.as_ref().map_or(0, |b| b.left()) as i32);
        st.set_error(m.error.as_str().into());
        st.set_notice(m.notice.as_str().into());
        st.set_restart_needed(m.restart_needed);
        let (cname, cperms) = match &m.consent {
            Some((slug, perms)) => (
                m.asked_set.map_or_else(|| m.name_of(slug), sets::title),
                perms
                    .iter()
                    .map(|p| SharedString::from(store::permission_label(p)))
                    .collect(),
            ),
            None => (String::new(), Vec::new()),
        };
        st.set_consent_name(cname.into());
        st.set_consent_permissions(ModelRc::new(VecModel::from(cperms)));
        st.set_remove_name(
            m.confirm_remove
                .as_deref()
                .map(|s| m.name_of(s))
                .unwrap_or_default()
                .into(),
        );
    }
}
