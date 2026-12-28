//! the settings of the open plugin: loads the form when a plugin is opened, keeps what
//! is typed and saves it. Replies come over a channel and are applied by `poll`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

use app_ui::choices::{self, Choices};
use app_ui::i18n::{self, tr};
use app_ui::link;
use app_ui::plugin_form::{row, rows, Form};
use app_ui::plugins;
use app_ui::ui::*;
use ipc_local::{Request, Response};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

enum Msg {
    Loaded(u64, Result<serde_json::Value, String>),
    Saved(u64, Result<String, String>),
    /// the services it can work with; `true`: after a change of the person
    Services(u64, bool, Result<serde_json::Value, String>),
    Checked(u64, Result<(), String>),
}

struct State {
    form: Form,
    /// the open plugin of this computer
    id: Option<String>,
    /// replies to anything older are for a page that is gone
    ticket: u64,
    fields: Rc<VecModel<PluginFieldData>>,
    more: Rc<VecModel<PluginFieldData>>,
    /// as the app sent them: the language may change while they are shown
    services: serde_json::Value,
    services_shown: Option<Choices>,
}

pub struct FormGlue {
    state: Rc<RefCell<State>>,
    open: RefCell<Option<(String, String)>>,
    handle: tokio::runtime::Handle,
    socket: PathBuf,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
}

impl State {
    /// new rows, so that every text field starts from the saved value
    fn show(&mut self, w: &AppWindow) {
        let g = w.global::<PluginForm>();
        let (fields, more) = rows(&self.form);
        g.set_fields(ModelRc::from(fields.clone()));
        g.set_more(ModelRc::from(more.clone()));
        g.set_incomplete(self.form.incomplete());
        g.set_changed(self.form.changed());
        (self.fields, self.more) = (fields, more);
    }

    /// true when the plain rows are others now. The same cards are not made anew: a key
    /// is being typed into one
    fn show_services(&mut self, w: &AppWindow) -> bool {
        let next = Choices::parse(&self.services, i18n::current());
        if self.services_shown.as_ref() == Some(&next) {
            return false;
        }
        let g = w.global::<PluginForm>();
        let rows = next.items.iter().map(|s| PluginServiceData {
            id: s.id.as_str().into(),
            name: s.name.as_str().into(),
            text: s.text.as_str().into(),
            address: s.address,
            set: s.set,
            known: s.known,
            current: s.current,
        });
        g.set_services(ModelRc::new(VecModel::from_iter(rows)));
        g.set_services_title(next.title.as_str().into());
        g.set_services_text(next.text.as_str().into());
        g.set_can_check(next.check);
        let other = self.form.hidden != next.covers;
        self.form.hidden.clone_from(&next.covers);
        self.services_shown = Some(next);
        other
    }

    /// one control changed by itself: its row, not the list, or the cursor is lost
    fn redraw(&self, key: &str) {
        let Some(f) = self.form.fields.iter().find(|f| f.key == key) else {
            return;
        };
        for rows in [&self.fields, &self.more] {
            if let Some(i) = rows.iter().position(|r| r.key == key) {
                rows.set_row_data(i, row(&self.form, f));
            }
        }
    }
}

/// what a control does to the form: its key and the new text
type Change = Box<dyn Fn(&mut Form, &str, &str)>;

impl FormGlue {
    pub fn new(window: &AppWindow, handle: tokio::runtime::Handle, socket: PathBuf) -> FormGlue {
        let (tx, rx) = mpsc::channel();
        let state = Rc::new(RefCell::new(State {
            form: Form::default(),
            id: None,
            ticket: 0,
            fields: Rc::default(),
            more: Rc::default(),
            services: serde_json::Value::Null,
            services_shown: None,
        }));
        let g = window.global::<PluginForm>();
        // `redraw`: the control does not show the new value by itself
        let change = |redraw: bool, f: Change| {
            let (state, weak) = (state.clone(), window.as_weak());
            move |key: &str, value: &str| {
                let Some(w) = weak.upgrade() else { return };
                let mut s = state.borrow_mut();
                f(&mut s.form, key, value);
                let g = w.global::<PluginForm>();
                g.set_changed(s.form.changed());
                g.set_note("".into());
                if redraw {
                    s.redraw(key);
                }
            }
        };
        let edited = change(false, Box::new(|f, k, v| f.edit(k, v)));
        g.on_edited(move |k, v| edited(&k, &v));
        let toggled = change(true, Box::new(|f, k, _| f.toggle(k)));
        g.on_toggled(move |k| toggled(&k, ""));
        let chosen = change(
            true,
            Box::new(|f, k, i| f.choose(k, i.parse().unwrap_or_default())),
        );
        g.on_chosen(move |k, i| chosen(&k, &i.to_string()));
        let forgotten = change(true, Box::new(|f, k, _| f.forget(k)));
        g.on_forgotten(move |k| forgotten(&k, ""));
        g.on_save({
            let (state, weak) = (state.clone(), window.as_weak());
            let (h, sock, tx) = (handle.clone(), socket.clone(), tx.clone());
            move || {
                let Some(w) = weak.upgrade() else { return };
                let g = w.global::<PluginForm>();
                let s = state.borrow();
                let (Some(id), true, false) = (s.id.clone(), s.form.changed(), g.get_saving())
                else {
                    return;
                };
                g.set_saving(true);
                g.set_error("".into());
                let (ticket, values) = (s.ticket, s.form.changes());
                let (sock, tx) = (sock.clone(), tx.clone());
                h.spawn(async move {
                    let req = Request::PluginSettingsSet { id, values };
                    let r = match link::request(&sock, &req).await {
                        Ok(Response::Ok { message }) => Ok(message),
                        other => Err(plugins::ok_from(other).err().unwrap_or_default()),
                    };
                    let _ = tx.send(Msg::Saved(ticket, r));
                });
            }
        });
        let ask = |f: fn(String, String, String) -> Request, changes: bool| {
            let (state, weak) = (state.clone(), window.as_weak());
            let (h, sock, tx) = (handle.clone(), socket.clone(), tx.clone());
            move |choice: String, value: String| {
                let (Some(w), s) = (weak.upgrade(), state.borrow()) else {
                    return;
                };
                let Some(id) = s.id.clone() else { return };
                let g = w.global::<PluginForm>();
                g.set_services_error("".into());
                g.set_checked("".into());
                let (ticket, req) = (s.ticket, f(id, choice, value));
                let (sock, tx) = (sock.clone(), tx.clone());
                h.spawn(async move {
                    let r = services(link::request(&sock, &req).await);
                    let _ = tx.send(Msg::Services(ticket, changes, r));
                });
            }
        };
        let choose = ask(
            |id, choice, value| Request::ChoicesSet { id, choice, value },
            true,
        );
        g.on_service_use(move |c, v| choose(c.into(), v.into()));
        let forget = ask(|id, choice, _| Request::ChoicesForget { id, choice }, true);
        g.on_service_forget(move |c| forget(c.into(), String::new()));
        let open = ask(|id, choice, _| Request::ChoicesOpen { id, choice }, false);
        g.on_service_open(move |c| open(c.into(), String::new()));
        g.on_check({
            let (state, weak) = (state.clone(), window.as_weak());
            let (h, sock, tx) = (handle.clone(), socket.clone(), tx.clone());
            move || {
                let (Some(w), s) = (weak.upgrade(), state.borrow()) else {
                    return;
                };
                let Some(id) = s.id.clone() else { return };
                let g = w.global::<PluginForm>();
                g.set_services_error("".into());
                g.set_checked("".into());
                g.set_checking(true);
                let (ticket, sock, tx) = (s.ticket, sock.clone(), tx.clone());
                h.spawn(async move {
                    let r = link::request(&sock, &Request::ChoicesCheck { id }).await;
                    let _ = tx.send(Msg::Checked(ticket, plugins::ok_from(r).map(|_| ())));
                });
            }
        });
        FormGlue {
            state,
            open: RefCell::default(),
            handle,
            socket,
            tx,
            rx,
        }
    }

    fn load(&self) {
        let s = self.state.borrow();
        let Some(id) = s.id.clone() else { return };
        let (ticket, sock, tx) = (s.ticket, self.socket.clone(), self.tx.clone());
        self.handle.spawn(async move {
            let r = match link::request(&sock, &Request::PluginSettingsGet { id }).await {
                Ok(Response::PluginSettings { data }) => Ok(data),
                other => Err(plugins::ok_from(other).err().unwrap_or_default()),
            };
            let _ = tx.send(Msg::Loaded(ticket, r));
        });
    }

    /// after the form: the app may have to fetch the list first
    fn load_services(&self) {
        let s = self.state.borrow();
        let Some(id) = s.id.clone() else { return };
        let (ticket, sock, tx) = (s.ticket, self.socket.clone(), self.tx.clone());
        self.handle.spawn(async move {
            let r = services(link::request(&sock, &Request::ChoicesGet { id }).await);
            let _ = tx.send(Msg::Services(ticket, false, r));
        });
    }

    /// on the ui tick; `open` is the open plugin's scope and id. True after a save
    pub fn poll(&self, w: &AppWindow, open: Option<&(String, String)>) -> bool {
        let g = w.global::<PluginForm>();
        if self.open.borrow().as_ref() != open {
            *self.open.borrow_mut() = open.cloned();
            {
                let mut s = self.state.borrow_mut();
                s.ticket += 1;
                s.form = Form::default();
                // the files of another computer are not ours to write
                s.id = open
                    .filter(|(scope, _)| scope == plugins::LOCAL)
                    .map(|(_, id)| id.clone());
                s.services = serde_json::Value::Null;
                s.show_services(w);
                s.show(w);
            }
            g.set_services_error("".into());
            g.set_checked("".into());
            g.set_checking(false);
            g.set_more_open(false);
            g.set_saving(false);
            g.set_error("".into());
            g.set_note("".into());
            self.load();
            self.load_services();
        }
        let mut saved = false;
        while let Ok(msg) = self.rx.try_recv() {
            let mut s = self.state.borrow_mut();
            match msg {
                Msg::Loaded(ticket, r) if ticket == s.ticket => match r {
                    Ok(data) => {
                        let hidden = std::mem::take(&mut s.form.hidden);
                        s.form = Form::parse(s.id.as_deref().unwrap_or_default(), &data);
                        s.form.hidden = hidden;
                        s.show(w);
                    }
                    // a plugin of the main config has no file to edit: it has no form
                    Err(e) => tracing::info!(error = %e, "no settings form"),
                },
                Msg::Saved(ticket, r) if ticket == s.ticket => {
                    g.set_saving(false);
                    match r {
                        Ok(message) => {
                            saved = true;
                            g.set_note(
                                if message == "restart required" {
                                    tr("Saved. Restart Vynkor to use it")
                                } else {
                                    tr("Saved")
                                }
                                .into(),
                            );
                            drop(s);
                            self.load();
                            self.load_services();
                        }
                        Err(e) => g.set_error(s.form.explain(&e).into()),
                    }
                }
                Msg::Services(ticket, changed, r) if ticket == s.ticket => match r {
                    Ok(data) => {
                        s.services = data;
                        if s.show_services(w) {
                            s.show(w);
                        }
                        saved |= changed;
                    }
                    Err(e) => g.set_services_error(choices::in_words(&e).into()),
                },
                Msg::Checked(ticket, r) if ticket == s.ticket => {
                    g.set_checking(false);
                    match r {
                        Ok(()) => g.set_checked(tr("It works.").into()),
                        Err(e) => g.set_services_error(choices::in_words(&e).into()),
                    }
                }
                _ => {}
            }
        }
        // the language of the window may have changed
        let mut s = self.state.borrow_mut();
        if s.show_services(w) {
            s.show(w);
        }
        drop(s);
        saved
    }
}

fn services(r: std::io::Result<Response>) -> Result<serde_json::Value, String> {
    match r {
        Ok(Response::Choices { data }) => Ok(data),
        other => Err(plugins::ok_from(other).err().unwrap_or_default()),
    }
}
