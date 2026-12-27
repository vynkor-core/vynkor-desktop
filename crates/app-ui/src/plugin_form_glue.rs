//! the settings of the open plugin: loads the form when a plugin is opened, keeps what
//! is typed and saves it. Replies come over a channel and are applied by `poll`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

use app_ui::i18n::tr;
use app_ui::link;
use app_ui::plugin_form::{row, rows, Form};
use app_ui::plugins;
use app_ui::ui::*;
use ipc_local::{Request, Response};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

enum Msg {
    Loaded(u64, Result<serde_json::Value, String>),
    Saved(u64, Result<String, String>),
}

struct State {
    form: Form,
    /// the open plugin of this computer
    id: Option<String>,
    /// replies to anything older are for a page that is gone
    ticket: u64,
    fields: Rc<VecModel<PluginFieldData>>,
    more: Rc<VecModel<PluginFieldData>>,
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
                s.show(w);
            }
            g.set_more_open(false);
            g.set_saving(false);
            g.set_error("".into());
            g.set_note("".into());
            self.load();
        }
        let mut saved = false;
        while let Ok(msg) = self.rx.try_recv() {
            let mut s = self.state.borrow_mut();
            match msg {
                Msg::Loaded(ticket, r) if ticket == s.ticket => match r {
                    Ok(data) => {
                        s.form = Form::parse(s.id.as_deref().unwrap_or_default(), &data);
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
                        }
                        Err(e) => g.set_error(s.form.explain(&e).into()),
                    }
                }
                _ => {}
            }
        }
        saved
    }
}
