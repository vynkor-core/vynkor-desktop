//! vynkor-ui: the app window. Started by app-core (`vynkor-desktop open`).

use std::cell::RefCell;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use app_ui::chats::{self, ChatsModel, Outcome};
use app_ui::devices::{self, DevicesModel, GRANTS};
use app_ui::link::{self, run_link};
use app_ui::look_notice::{self, Snackbar};
use app_ui::model::{MainModel, UiMsg};
use app_ui::plugins;
use app_ui::sound::{self, Cue};
use app_ui::HIDDEN_EXIT;
use clap::Parser;
use ipc_local::{Event, Request, Response};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

mod blocks_glue;
mod glue;
mod orb_clock;
mod plugin_form_glue;
mod store_glue;

use app_ui::ui::*;

const SCREENS: [&str; 6] = ["home", "chats", "plugins", "store", "devices", "settings"];
const TICK: Duration = Duration::from_millis(16);
/// the chat list is re-read this often while the chats screen is open
const CHAT_REFRESH: Duration = Duration::from_secs(10);
const LIST_PAGE: u32 = 50;
/// a turn can take the agent minutes (it answers when done)
const CHAT_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Parser)]
#[command(name = "vynkor-ui", version)]
struct Args {
    /// app-core's ctl socket; default as for vynkor-desktop
    #[arg(long)]
    socket: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let socket = link::socket_or_default(Args::parse().socket)?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    rt.spawn(run_link(socket.clone(), tx));
    // slint's timer is on the ui thread; a std channel is enough to cross over
    let (msg_tx, msg_rx) = mpsc::channel::<UiMsg>();
    rt.spawn(async move {
        let mut rx = rx;
        while let Some(m) = rx.recv().await {
            if msg_tx.send(m).is_err() {
                return;
            }
        }
    });

    // Rust-made texts read the language from the start; Slint's once the window exists
    let ui_language = app_ui::i18n::read_pref(&app_ui::i18n::pref_path());
    app_ui::i18n::set(app_ui::i18n::resolve(&ui_language, |k| {
        std::env::var(k).ok()
    }));
    let window = AppWindow::new().context("creating the window")?;
    slint::set_xdg_app_id("io.github.vynkor_core.Vynkor")
        .context("setting the desktop application id")?;
    app_ui::i18n::apply(app_ui::i18n::current());
    window
        .global::<SettingsState>()
        .set_mac(cfg!(target_os = "macos"));
    window
        .global::<SettingsState>()
        .set_ui_language(ui_language.as_str().into());
    app_ui::ui::wire_humanize(&window);
    window.global::<Device>().set_name(device_name().into());
    let mut palette_rx = rt.block_on(start_theme_watch())?;
    let mut look_rx = rt.block_on(async { theme::watch_look(theme::config_look_path()) })?;
    // the task holds the latest pair, so a change of either repaints with both
    let mut pair = (palette_rx.borrow().clone(), look_rx.borrow().clone());
    apply_appearance(&window, &pair);
    rt.spawn({
        let weak = window.as_weak();
        async move {
            loop {
                tokio::select! {
                    r = palette_rx.changed() => match r {
                        Ok(()) => pair.0 = palette_rx.borrow_and_update().clone(),
                        Err(_) => return,
                    },
                    r = look_rx.changed() => match r {
                        Ok(()) => pair.1 = look_rx.borrow_and_update().clone(),
                        Err(_) => return,
                    },
                }
                let p = pair.clone();
                if weak
                    .upgrade_in_event_loop(move |w| apply_appearance(&w, &p))
                    .is_err()
                {
                    return;
                }
            }
        }
    });
    if let Some(i) = saved_screen(&rt, &socket) {
        window.set_screen(i);
    }
    let model = Rc::new(RefCell::new(MainModel::default()));
    let started = Instant::now();
    let hidden_since: Rc<RefCell<Option<Instant>>> = Rc::default();

    // one after another: a release must not overtake its press
    let (talk_tx, mut talk_rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
    rt.spawn({
        let socket = socket.clone();
        async move {
            while let Some(req) = talk_rx.recv().await {
                match link::request(&socket, &req).await {
                    Ok(Response::Error { message }) => tracing::warn!(%message, "ptt refused"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "ptt failed"),
                }
            }
        }
    });
    window.on_talk({
        let model = model.clone();
        let key = RefCell::new(app_ui::talk::TalkKey::default());
        move |down| {
            let (mut key, now) = (key.borrow_mut(), Instant::now());
            let req = if down {
                Some(key.press(now, model.borrow().listening))
            } else {
                key.release(now)
            };
            if let Some(req) = req {
                let _ = talk_tx.send(req);
            }
        }
    });

    window.on_voice_cancel({
        let (handle, socket) = (rt.handle().clone(), socket.clone());
        move || {
            let socket = socket.clone();
            handle.spawn(async move {
                match link::request(&socket, &Request::PttCancel).await {
                    Ok(Response::Error { message }) => {
                        tracing::warn!(%message, "voice cancellation refused")
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "voice cancellation failed"),
                }
            });
        }
    });

    let dev = Rc::new(RefCell::new(DevicesModel::default()));
    let (dev_tx, dev_rx) = mpsc::channel::<Response>();
    let (pair_tx, pair_rx) = mpsc::channel();
    wire_devices(&window, &dev, rt.handle(), &socket, &dev_tx, &pair_tx);
    let qr_cache: Rc<RefCell<Option<(String, slint::Image)>>> = Rc::default();
    let plugins_glue = Rc::new(PluginsGlue::new(
        &window,
        rt.handle().clone(),
        socket.clone(),
    ));
    let setup_glue = glue::SetupGlue::new(&window, rt.handle().clone(), socket.clone());
    let store_glue = store_glue::StoreGlue::new(&window, rt.handle().clone(), socket.clone());
    let blocks_glue = blocks_glue::BlocksGlue::new(&window, rt.handle().clone(), socket.clone());
    let home_glue = app_ui::home_glue::HomeGlue::new(&window, theme::look_change::Files::config());
    let (chat_tx, chat_rx) = mpsc::channel::<ChatMsg>();
    let chats = Rc::new(ChatsCtl {
        model: RefCell::default(),
        handle: rt.handle().clone(),
        socket: socket.clone(),
        tx: chat_tx,
        wanted_query: RefCell::default(),
        wanted_chat: RefCell::default(),
        bubbles: Rc::new(VecModel::default()),
    });
    window.set_chat_bubbles(ModelRc::from(chats.bubbles.clone()));
    wire_chats(&window, &chats);

    let snack = Rc::new(RefCell::new(Snackbar::default()));
    // the app itself puts a setting back; on success it tells with an event
    let (undo_tx, mut undo_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    wire_look_changes(&window, &snack, {
        let (socket, handle) = (socket.clone(), rt.handle().clone());
        move |id| {
            let (socket, tx) = (socket.clone(), undo_tx.clone());
            handle.spawn(async move {
                let why = match link::request(&socket, &Request::SettingsUndo { id }).await {
                    Ok(Response::Error { message }) => message,
                    Ok(_) => return,
                    Err(e) => format!("{e:#}"),
                };
                let _ = tx.send(why);
            });
        }
    });
    show_look_changes(&window);

    let (approval_tx, approval_rx) = mpsc::channel();
    window.on_voice_decision({
        let (handle, socket, weak) = (rt.handle().clone(), socket.clone(), window.as_weak());
        move |goal, approve, all| {
            let Some(w) = weak.upgrade() else { return };
            if goal.is_empty() || goal != w.get_voice_goal() { return; }
            w.set_voice_goal("".into());
            let socket = socket.clone();
            handle.spawn(async move {
                let req = Request::VoiceDecision { goal_id: goal.to_string(), approve, all };
                if !matches!(link::request(&socket, &req).await, Ok(Response::Turn { outcome, .. }) if outcome != "failed") {
                    tracing::warn!("voice decision was not accepted");
                }
            });
        }
    });
    let mut approval_check = Instant::now();
    // what the question on screen is about, and which question that was asked for
    let (details_tx, details_rx) = mpsc::channel::<(SharedString, serde_json::Value)>();
    let asked_details: RefCell<SharedString> = RefCell::default();
    let tick = Timer::default();
    let mut orb_clock = orb_clock::OrbClock::default();
    let mut cards = HomeCards::default();
    let mut prev_screen = -1;
    let app = std::os::unix::process::parent_id();
    let mut last_list = Instant::now();
    let mut was_connected = false;
    tick.start(TimerMode::Repeated, TICK, {
        let weak = window.as_weak();
        let handle = rt.handle().clone();
        move || {
            let Some(w) = weak.upgrade() else { return };
            let mut show = false;
            while let Ok(msg) = chat_rx.try_recv() {
                chats.handle_msg(&w, msg);
            }
            let screen = w.get_screen();
            let connected_now = model.borrow().connected;
            // the app that started this window is gone for good: its next start
            // opens a window of its own
            if !connected_now && std::os::unix::process::parent_id() != app {
                let _ = slint::quit_event_loop();
                return;
            }
            // home shows the last chat too, so the list loads there as well
            let visible = w.window().is_visible();
            if visible
                && (screen == 0 || screen == 1)
                && (prev_screen != screen
                    || (connected_now && !was_connected)
                    || (screen == 1 && last_list.elapsed() >= CHAT_REFRESH))
            {
                chats.refresh_list(false);
                last_list = Instant::now();
            }
            if visible && screen == 5 && prev_screen != screen {
                show_look_changes(&w);
            }
            // the app hands the screen to the next window when it restarts
            if visible && connected_now && (prev_screen != screen || !was_connected) {
                let socket = socket.clone();
                handle.spawn(async move { keep_screen(&socket, screen).await });
            }
            // Re-enter the screen on restore, including when the link changed
            // while hidden. No periodic HistoryList calls from a hidden chat.
            prev_screen = if visible { screen } else { -1 };
            was_connected = connected_now;
            let mut m = model.borrow_mut();
            while let Ok(msg) = msg_rx.try_recv() {
                show |= matches!(msg, UiMsg::Event(Event::Show));
                if let UiMsg::Event(ev) = &msg {
                    dev.borrow_mut().apply_event(ev);
                    setup_glue.apply_event(ev);
                    blocks_glue.apply_event(ev);
                    snack.borrow_mut().settings(ev, Instant::now());
                    if let Event::Remembered { facts } = ev {
                        snack.borrow_mut().remembered(facts, Instant::now());
                    }
                    if snack.borrow_mut().on_event(ev, Instant::now()) {
                        sound::play(Cue::Done);
                        show_look_changes(&w);
                    }
                }
                if let UiMsg::Event(Event::State { role, .. }) = &msg {
                    plugins_glue.set_client_role(role == "client");
                }
                m.apply(msg);
            }
            // it listens for a yes or no by itself, and the question stays on screen
            let waiting =
                m.connected && (m.voice == "awaiting_confirmation" || m.voice == "listening");
            if !waiting {
                w.set_voice_goal("".into());
                approval_check = Instant::now();
            }
            while let Ok(resp) = approval_rx.try_recv() {
                if let Response::Turn {
                    outcome,
                    text,
                    goal_id: Some(id),
                    ..
                } = resp
                {
                    if waiting
                        && outcome == "needs_confirmation"
                        && !id.trim().is_empty()
                        && !text.trim().is_empty()
                    {
                        w.set_voice_tool(chats::approval_label(&text).into());
                        w.set_voice_action(text.into());
                        w.set_voice_goal(id.into());
                    }
                }
            }
            if waiting && w.get_voice_goal().is_empty() && Instant::now() >= approval_check {
                send(&handle, &socket, Request::VoiceApproval, &approval_tx);
                approval_check = Instant::now() + Duration::from_secs(2);
            }
            {
                let mut goal = w.get_approval_goal();
                if goal.is_empty() {
                    goal = w.get_voice_goal();
                }
                if *asked_details.borrow() != goal {
                    w.set_decision_details("".into());
                    w.set_decision_critical(false);
                    if !goal.is_empty() {
                        let (socket, tx, id) = (socket.clone(), details_tx.clone(), goal.clone());
                        handle.spawn(async move {
                            let req = Request::ApprovalDetails {
                                goal_id: id.to_string(),
                            };
                            if let Ok(Response::History { data, .. }) =
                                link::request(&socket, &req).await
                            {
                                let _ = tx.send((id, data));
                            }
                        });
                    }
                    *asked_details.borrow_mut() = goal;
                }
                while let Ok((id, data)) = details_rx.try_recv() {
                    if *asked_details.borrow() == id {
                        w.set_decision_details(app_ui::access::asked(&data).into());
                        w.set_decision_critical(data["critical"] == true);
                    }
                }
            }
            if show {
                let _ = w.show();
            }
            while let Ok(why) = undo_rx.try_recv() {
                sound::play(Cue::Error);
                snack.borrow_mut().failed(&why, Instant::now());
            }
            snack.borrow_mut().tick(Instant::now());
            show_snack(&w, &snack.borrow());
            let visible = w.window().is_visible();
            {
                let mut h = hidden_since.borrow_mut();
                match (visible, *h) {
                    (true, _) => *h = None,
                    (false, None) => *h = Some(Instant::now()),
                    (false, Some(at)) if at.elapsed() >= HIDDEN_EXIT => {
                        save_state(&handle, &socket, w.get_screen());
                        let _ = slint::quit_event_loop();
                        return;
                    }
                    _ => {}
                }
            }
            // a hidden window sounds too: an agent called by name starts to listen with it hidden
            let listening = m.connected && m.listening;
            if listening != w.get_listening() {
                sound::play(if listening {
                    Cue::ListenOn
                } else {
                    Cue::ListenOff
                });
            }
            w.set_listening(listening);
            if !visible {
                orb_clock.reset();
                blocks_glue.close_shelf(&w);
                return;
            }
            // The setup wizard covers Home, but Home is still mounted underneath.
            if w.get_screen() == 0 && !w.get_onboarding_open() {
                draw_orb(&w, &m, &mut orb_clock, started.elapsed());
            } else {
                orb_clock.reset();
            }
            w.set_status(m.status_text(setup_glue.waits_for().as_deref()).into());
            w.set_last_reply(m.last_reply.as_str().into());
            w.set_connected(m.connected);
            w.global::<Device>().set_connected(m.connected);
            w.set_speaking(m.connected && m.voice == "speaking");
            let changed = cards.refresh(&w, &m);
            blocks_glue.poll(&w, &cards.shown, changed);
            home_glue.poll(&w, &cards.shown);
            w.global::<Device>().set_host(dev.borrow().role != "client");
            let mut d = dev.borrow_mut();
            while let Ok((generation, resp)) = pair_rx.try_recv() {
                if generation == d.generation
                    && matches!(&resp, Response::PairState { state, .. } if state == "paired")
                {
                    sound::play(Cue::Done);
                }
                d.apply_pair(generation, resp);
            }
            while let Ok(resp) = dev_rx.try_recv() {
                match &resp {
                    Response::PairState { state, .. } if state == "paired" => {
                        sound::play(Cue::Done)
                    }
                    Response::Error { .. } => sound::play(Cue::Error),
                    _ => {}
                }
                d.apply_response(resp);
            }
            let unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |t| t.as_secs());
            for req in d.due(Instant::now(), unix, w.get_screen() == 4) {
                if matches!(req, Request::PairStatus { .. }) {
                    send_pair(&handle, &socket, req, d.generation, &pair_tx);
                } else {
                    send(&handle, &socket, req, &dev_tx);
                }
            }
            show_devices(&w, &d, unix, &qr_cache);
            plugins_glue.poll(&w);
            store_glue.poll(&w, w.get_screen() == 3);
            setup_glue.poll(&w, w.get_screen());
        }
    });

    window.show()?;
    // closing the window hides it; only the unload timer ends the process
    slint::run_event_loop_until_quit()?;
    Ok(())
}

/// the snackbar's text stays while it fades out
fn show_snack(w: &AppWindow, s: &Snackbar) {
    match s.current() {
        Some(c) => {
            if w.get_snack_text().as_str() != c.text {
                w.set_snack_text(c.text.as_str().into());
            }
            w.set_snack_undo(c.undo.is_some());
            w.set_snack_memory(c.memory);
            w.set_snack_shown(true);
        }
        None => w.set_snack_shown(false),
    }
}

/// «Undo» on the snackbar and on the rows of «Changes by the assistant»
fn wire_look_changes(
    window: &AppWindow,
    snack: &Rc<RefCell<Snackbar>>,
    undo: impl Fn(u64) + 'static,
) {
    window.on_snack_act({
        let (snack, weak) = (snack.clone(), window.as_weak());
        move || {
            if snack.borrow().current().is_some_and(|c| c.memory) {
                snack.borrow_mut().dismiss();
                if let Some(w) = weak.upgrade() {
                    w.set_settings_group(10);
                    w.set_screen(5);
                }
                return;
            }
            let setting = snack
                .borrow()
                .current()
                .filter(|c| c.settings)
                .and_then(|c| c.undo);
            if let Some(id) = setting {
                snack.borrow_mut().dismiss();
                undo(id);
                return;
            }
            let files = theme::look_change::Files::config();
            match snack.borrow_mut().undo(&files, Instant::now()) {
                Ok(()) => sound::play(Cue::Done),
                Err(e) => {
                    tracing::warn!(error = %e, "look change not undone");
                    sound::play(Cue::Error);
                }
            }
            if let Some(w) = weak.upgrade() {
                show_look_changes(&w);
            }
        }
    });
    window.on_snack_close({
        let snack = snack.clone();
        move || snack.borrow_mut().dismiss()
    });
    window.global::<SettingsState>().on_look_undo({
        let weak = window.as_weak();
        move |id| {
            let files = theme::look_change::Files::config();
            if let Err(e) = look_notice::undo_row(&files, &id) {
                tracing::warn!(error = %e, "look change not undone");
                sound::play(Cue::Error);
            }
            if let Some(w) = weak.upgrade() {
                show_look_changes(&w);
            }
        }
    });
}

/// re-read the history for Settings
fn show_look_changes(w: &AppWindow) {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_secs());
    let rows: Vec<LookChange> = look_notice::rows(&theme::look_change::Files::config(), unix, 8)
        .into_iter()
        .map(|r| LookChange {
            id: r.id.into(),
            summary: r.summary.into(),
            when: r.when.into(),
        })
        .collect();
    w.global::<SettingsState>()
        .set_look_changes(ModelRc::new(VecModel::from(rows)));
}

fn draw_orb(w: &AppWindow, m: &MainModel, clock: &mut orb_clock::OrbClock, elapsed: Duration) {
    let look = w.global::<Look>();
    let cookie = look.get_orb() == "cookie";
    let animate = look.get_anim() > 0;
    let active = m.connected && (m.listening || m.voice == "speaking");
    if !clock.due(elapsed, active, cookie, animate) {
        return;
    }
    let t = elapsed.as_secs_f32();
    let c = m.circle(if animate { t } else { 0.0 });
    if cookie {
        w.set_orb_path(app_ui::home::orb_frame(c, t, animate).into());
    } else {
        w.set_circle_radius(c.radius);
        w.set_circle_wave(c.wave);
    }
}

/// Slint and both widget controllers share the same filtered card order.
#[derive(Default)]
struct HomeCards {
    order: Vec<String>,
    flags: Option<(bool, bool, bool)>,
    shown: Vec<SharedString>,
}

impl HomeCards {
    fn refresh(&mut self, w: &AppWindow, m: &MainModel) -> bool {
        use slint::Model;
        let hour = chrono::Timelike::hour(&chrono::Local::now());
        w.set_greeting(app_ui::home::greeting(hour).into());
        let last = w.get_chat_rows().row_data(0);
        w.set_last_chat_id(last.as_ref().map(|r| r.id.clone()).unwrap_or_default());
        w.set_last_chat_title(last.as_ref().map(|r| r.title.clone()).unwrap_or_default());
        let order = w.global::<Look>().get_cards();
        let changed = self.update(
            &order,
            m.connected,
            !m.last_reply.is_empty(),
            last.is_some(),
        );
        if changed {
            w.set_today_cards(ModelRc::new(VecModel::from(self.shown.clone())));
        }
        changed
    }

    fn update(
        &mut self,
        order: &impl slint::Model<Data = SharedString>,
        connected: bool,
        reply: bool,
        chat: bool,
    ) -> bool {
        let flags = (connected, reply, chat);
        if self.flags == Some(flags) && order.iter().eq(self.order.iter().map(String::as_str)) {
            return false;
        }
        self.flags = Some(flags);
        self.order = order.iter().map(|s| s.to_string()).collect();
        let next = app_ui::home::today_cards(&self.order, connected, reply, chat);
        if self
            .shown
            .iter()
            .map(SharedString::as_str)
            .eq(next.iter().map(String::as_str))
        {
            return false;
        }
        self.shown = next.into_iter().map(SharedString::from).collect();
        true
    }
}

/// this computer's name for the device card
fn device_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| app_ui::i18n::tr("This computer"))
}

/// one request on the runtime; the answer (or the failure) comes back on `tx`
fn send(
    handle: &tokio::runtime::Handle,
    socket: &std::path::Path,
    req: Request,
    tx: &mpsc::Sender<Response>,
) {
    let (socket, tx) = (socket.to_path_buf(), tx.clone());
    handle.spawn(async move {
        let resp = link::request(&socket, &req)
            .await
            .unwrap_or_else(|e| Response::Error {
                message: format!("cannot reach the app: {e}"),
            });
        let _ = tx.send(resp);
    });
}

fn send_pair(
    handle: &tokio::runtime::Handle,
    socket: &std::path::Path,
    req: Request,
    generation: u64,
    tx: &mpsc::Sender<(u64, Response)>,
) {
    let (socket, tx) = (socket.to_path_buf(), tx.clone());
    handle.spawn(async move {
        let resp = link::request(&socket, &req)
            .await
            .unwrap_or_else(|_| Response::Error {
                message: "Could not reach Desktop".into(),
            });
        let _ = tx.send((generation, resp));
    });
}

fn wire_devices(
    window: &AppWindow,
    dev: &Rc<RefCell<DevicesModel>>,
    handle: &tokio::runtime::Handle,
    socket: &std::path::Path,
    tx: &mpsc::Sender<Response>,
    pair_tx: &mpsc::Sender<(u64, Response)>,
) {
    let st = window.global::<DevicesState>();
    st.on_pair_open_clicked({
        let dev = dev.clone();
        move || dev.borrow_mut().open_dialog()
    });
    st.on_pair_close({
        let dev = dev.clone();
        move || dev.borrow_mut().close_dialog()
    });
    st.on_pair_create({
        let (handle, socket, tx, dev) = (
            handle.clone(),
            socket.to_path_buf(),
            pair_tx.clone(),
            dev.clone(),
        );
        move |name, preset, relay| {
            let Some(generation) = dev.borrow_mut().begin_pair() else {
                return;
            };
            let req = Request::PairVia {
                relay,
                name: match name.trim() {
                    "" => app_ui::i18n::tr("Phone"),
                    n => n.to_string(),
                },
                preset: preset.to_string(),
            };
            send_pair(&handle, &socket, req, generation, &tx);
        }
    });
    st.on_relay_set({
        let (handle, socket, tx, dev) = (
            handle.clone(),
            socket.to_path_buf(),
            tx.clone(),
            dev.clone(),
        );
        move |on| {
            dev.borrow_mut().relay_asked(on);
            send(&handle, &socket, Request::RelaySet { on }, &tx)
        }
    });
    let simple = |make: fn(String) -> Request| {
        let (handle, socket, tx) = (handle.clone(), socket.to_path_buf(), tx.clone());
        move |id: slint::SharedString| send(&handle, &socket, make(id.to_string()), &tx)
    };
    st.on_revoke(simple(|id| Request::DeviceRevoke { id }));
    st.on_remove(simple(|id| Request::DeviceRemove { id }));
    st.on_save_perms({
        let (handle, socket, tx) = (handle.clone(), socket.to_path_buf(), tx.clone());
        move |id, _preset, g0, g1, g2, g3, g4, g5| {
            // an exact set: start from nothing, add what is ticked
            let add = [g0, g1, g2, g3, g4, g5]
                .iter()
                .zip(GRANTS)
                .filter(|(on, _)| **on)
                .map(|(_, g)| g.to_string())
                .collect();
            let req = Request::DeviceGrants {
                id: id.to_string(),
                preset: Some("guest".into()),
                add,
                remove: vec![],
            };
            send(&handle, &socket, req, &tx);
        }
    });
    st.on_reconnect({
        let (handle, socket, tx) = (handle.clone(), socket.to_path_buf(), tx.clone());
        move || send(&handle, &socket, Request::Reconnect, &tx)
    });
}

/// the model onto the Slint global
fn show_devices(
    w: &AppWindow,
    d: &DevicesModel,
    unix: u64,
    qr_cache: &RefCell<Option<(String, slint::Image)>>,
) {
    let st = w.global::<DevicesState>();
    st.set_is_host(d.role != "client");
    st.set_error(app_ui::i18n::tr(&d.error).into());
    st.set_unreadable(d.unreadable_text().into());
    st.set_relay(d.relay.as_str().into());
    st.set_relay_error(app_ui::i18n::tr(&d.relay_error).into());
    st.set_lan(d.lan);
    app_ui::devices_glue::show_rows(w, &d.rows, unix);
    app_ui::devices_glue::show_cloud(w, &d.cloud, unix);
    let (head, detail) = d.link_text();
    st.set_client_head(head.into());
    st.set_client_detail(detail.into());
    st.set_client_host(d.host.as_str().into());
    st.set_client_ok(d.health == "ok");
    st.set_pair_open(d.dialog);
    let stage = match &d.ticket {
        None => 0,
        Some(t) if t.expired => 2,
        Some(_) => 1,
    };
    st.set_pair_stage(stage);
    st.set_pair_busy(d.creating);
    st.set_countdown(d.countdown(unix).into());
    // the image is rebuilt only for a new ticket, and dropped with it
    let mut cache = qr_cache.borrow_mut();
    match d.ticket.as_ref().filter(|t| !t.expired) {
        Some(t) => {
            if cache.as_ref().map(|(id, _)| id.as_str()) != Some(t.id.as_str()) {
                let img = slint::Image::from_rgba8(devices::qr_image(&t.link));
                *cache = Some((t.id.clone(), img));
                st.set_pair_link(t.link.as_str().into());
            }
            if let Some((_, img)) = cache.as_ref() {
                st.set_qr(img.clone());
            }
        }
        None => {
            if cache.take().is_some() {
                st.set_pair_link(SharedString::default());
                st.set_qr(slint::Image::default());
            }
        }
    }
}

/// the live palette: `theme.json` (or `$VYNKOR_THEME_FILE`), else the portal, else built in
async fn start_theme_watch() -> anyhow::Result<tokio::sync::watch::Receiver<theme::Palette>> {
    let sys = theme::system_appearance().await;
    theme::watch(theme::config_theme_path(), sys)
}

fn saved_screen(rt: &tokio::runtime::Runtime, socket: &std::path::Path) -> Option<i32> {
    let resp = rt.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(1),
            link::request(socket, &Request::UiStateGet),
        )
        .await
    });
    let Ok(Ok(Response::UiState { state })) = resp else {
        return None;
    };
    let name = state.get("screen")?.as_str()?;
    SCREENS.iter().position(|s| *s == name).map(|i| i as i32)
}

fn save_state(handle: &tokio::runtime::Handle, socket: &std::path::Path, screen: i32) {
    handle.block_on(keep_screen(socket, screen));
}

async fn keep_screen(socket: &std::path::Path, screen: i32) {
    let name = SCREENS.get(screen as usize).copied().unwrap_or("home");
    let req = Request::UiStateSet {
        state: serde_json::json!({ "screen": name }),
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), link::request(socket, &req)).await;
}

/// the Plugins screen: requests run on the runtime, replies come back over a
/// std channel and are applied on the ui thread by `poll`
struct PluginsGlue {
    model: Rc<RefCell<plugins::PluginsModel>>,
    handle: tokio::runtime::Handle,
    socket: PathBuf,
    tx: mpsc::Sender<PluginsMsg>,
    rx: mpsc::Receiver<PluginsMsg>,
    /// the plugin whose logs are open
    logs_for: Rc<RefCell<Option<(String, String)>>>,
    form: plugin_form_glue::FormGlue,
    detail_request: Rc<std::cell::Cell<u64>>,
    /// the tab and the search words the list was drawn for
    filter: RefCell<(i32, String)>,
    was_open: std::cell::Cell<bool>,
    dirty: std::cell::Cell<bool>,
    /// when to ask again for a list with a plugin that is starting
    again_at: std::cell::Cell<Option<std::time::Instant>>,
}

enum PluginsMsg {
    List(String, Result<Vec<plugins::Row>, String>),
    Control(String, String, Result<(), String>),
    Detail(
        u64,
        Result<Vec<String>, String>,
        Result<Vec<String>, String>,
    ),
}

impl PluginsGlue {
    fn new(window: &AppWindow, handle: tokio::runtime::Handle, socket: PathBuf) -> PluginsGlue {
        let (tx, rx) = mpsc::channel();
        let g = PluginsGlue {
            form: plugin_form_glue::FormGlue::new(window, handle.clone(), socket.clone()),
            model: Rc::new(RefCell::new(plugins::PluginsModel::new(false))),
            handle,
            socket,
            tx,
            rx,
            logs_for: Rc::default(),
            detail_request: Rc::default(),
            filter: RefCell::default(),
            was_open: std::cell::Cell::new(false),
            dirty: std::cell::Cell::new(true),
            again_at: std::cell::Cell::new(None),
        };
        let (model, h, sock, tx) = (
            g.model.clone(),
            g.handle.clone(),
            g.socket.clone(),
            g.tx.clone(),
        );
        window.on_plugins_refresh({
            let (model, h, sock, tx) = (model.clone(), h.clone(), sock.clone(), tx.clone());
            move || refresh(&model, &h, &sock, &tx)
        });
        window.on_plugin_control({
            let (model, h, sock, tx) = (model.clone(), h.clone(), sock.clone(), tx.clone());
            let weak = window.as_weak();
            move |scope, id, action| {
                let (scope, id, action) = (scope.to_string(), id.to_string(), action.to_string());
                // a second click while the request runs does nothing
                if !model.borrow_mut().begin_control(&scope, &id) {
                    return;
                }
                if let Some(w) = weak.upgrade() {
                    update_plugin_detail(&w, &model.borrow(), &scope, &id);
                }
                let (sock, tx) = (sock.clone(), tx.clone());
                h.spawn(async move {
                    let req = plugins::control_request(&scope, &id, &action);
                    let r = plugins::ok_from(link::request(&sock, &req).await);
                    let _ = tx.send(PluginsMsg::Control(scope, id, r));
                });
            }
        });
        let logs_for = g.logs_for.clone();
        let detail_request = g.detail_request.clone();
        window.on_plugin_show_logs({
            let (h, sock, tx, logs_for, weak, detail_request, model) = (
                h.clone(),
                sock.clone(),
                tx.clone(),
                logs_for.clone(),
                window.as_weak(),
                detail_request.clone(),
                model.clone(),
            );
            move |scope, id| {
                *logs_for.borrow_mut() = Some((scope.to_string(), id.to_string()));
                if let Some(w) = weak.upgrade() {
                    w.set_plugin_detail_scope(scope.clone());
                    w.set_plugin_detail_error("".into());
                    w.set_plugin_facts(Default::default());
                    update_plugin_detail(&w, &model.borrow(), &scope, &id);
                    w.set_plugin_logs_text(app_ui::i18n::tr("Loading…").into());
                    w.set_plugin_logs_open(true);
                }
                fetch_plugin_detail(&h, &sock, &tx, &detail_request, &scope, &id);
            }
        });
        window.on_plugin_refresh_logs({
            let (h, sock, tx, logs_for) = (h.clone(), sock.clone(), tx.clone(), logs_for.clone());
            move || {
                if let Some((scope, id)) = logs_for.borrow().clone() {
                    fetch_plugin_detail(&h, &sock, &tx, &detail_request, &scope, &id);
                }
            }
        });
        window.on_plugin_close_logs({
            let weak = window.as_weak();
            move || {
                *logs_for.borrow_mut() = None;
                if let Some(w) = weak.upgrade() {
                    w.set_plugin_logs_open(false);
                }
            }
        });
        g
    }

    fn set_client_role(&self, client: bool) {
        self.model.borrow_mut().set_client_role(client);
        self.dirty.set(true);
    }

    /// on the ui tick: refresh when the screen is entered, apply replies, redraw
    fn poll(&self, w: &AppWindow) {
        let open = w.get_screen() == 2;
        if !open && self.was_open.get() {
            *self.logs_for.borrow_mut() = None;
            w.set_plugin_logs_open(false);
        }
        if open && !self.was_open.get() {
            refresh(&self.model, &self.handle, &self.socket, &self.tx);
            self.dirty.set(true);
        }
        self.was_open.set(open);
        if open
            && self
                .again_at
                .get()
                .is_some_and(|t| t <= std::time::Instant::now())
        {
            self.again_at.set(None);
            for scope in self.model.borrow().starting() {
                request_list(&self.handle, &self.socket, &self.tx, scope);
            }
        }
        while let Ok(msg) = self.rx.try_recv() {
            if let PluginsMsg::List(scope, r) = msg {
                let mut model = self.model.borrow_mut();
                if model.apply_list(&scope, r) {
                    self.dirty.set(true);
                }
                if !model.starting().is_empty() {
                    let soon = std::time::Instant::now() + Duration::from_secs(2);
                    self.again_at.set(Some(soon));
                }
                continue;
            }
            self.dirty.set(true);
            match msg {
                PluginsMsg::List(..) => {}
                PluginsMsg::Control(scope, id, r) => {
                    if self
                        .logs_for
                        .borrow()
                        .as_ref()
                        .is_some_and(|pair| pair.0 == scope && pair.1 == id)
                    {
                        w.set_plugin_detail_error(
                            r.as_ref().err().map_or("", String::as_str).into(),
                        );
                        fetch_plugin_detail(
                            &self.handle,
                            &self.socket,
                            &self.tx,
                            &self.detail_request,
                            &scope,
                            &id,
                        );
                    }
                    let again = self.model.borrow_mut().finish_control(&scope, &id, &r);
                    if again {
                        request_list(&self.handle, &self.socket, &self.tx, &scope);
                    }
                }
                PluginsMsg::Detail(ticket, r, metrics) => {
                    if ticket != self.detail_request.get() || self.logs_for.borrow().is_none() {
                        continue;
                    }
                    let facts = plugins::usage_facts(&metrics.unwrap_or_default());
                    w.set_plugin_facts(facts_model(&facts));
                    let text = match r {
                        Ok(lines) if lines.is_empty() => app_ui::i18n::tr("No log lines."),
                        Ok(lines) => lines.join("\n"),
                        Err(e) => e,
                    };
                    w.set_plugin_logs_text(text.into());
                }
            }
        }
        let shown = self.logs_for.borrow().clone();
        if self.form.poll(w, shown.as_ref()) {
            // the plugin starts again with the new settings
            request_list(&self.handle, &self.socket, &self.tx, plugins::LOCAL);
        }
        let filter = (w.get_plugin_filter(), w.get_plugin_query().to_string());
        if *self.filter.borrow() != filter {
            *self.filter.borrow_mut() = filter;
            self.dirty.set(true);
        }
        if open && self.dirty.replace(false) {
            let model = self.model.borrow();
            let (filter, query) = &*self.filter.borrow();
            w.set_plugin_counts(slint::ModelRc::new(slint::VecModel::from(
                model.counts().map(|n| n as i32).to_vec(),
            )));
            w.set_plugin_sections(slint::ModelRc::new(slint::VecModel::from(sections(
                &model, *filter, query,
            ))));
            if let Some((scope, id)) = self.logs_for.borrow().as_ref() {
                update_plugin_detail(w, &model, scope, id);
            }
        }
    }
}

fn refresh(
    model: &Rc<RefCell<plugins::PluginsModel>>,
    h: &tokio::runtime::Handle,
    sock: &std::path::Path,
    tx: &mpsc::Sender<PluginsMsg>,
) {
    let scopes = {
        let mut m = model.borrow_mut();
        m.begin_refresh();
        m.scopes()
    };
    for scope in scopes {
        request_list(h, sock, tx, scope);
    }
}

fn request_list(
    h: &tokio::runtime::Handle,
    sock: &std::path::Path,
    tx: &mpsc::Sender<PluginsMsg>,
    scope: &str,
) {
    let (sock, tx, scope) = (sock.to_path_buf(), tx.clone(), scope.to_string());
    h.spawn(async move {
        let r = plugins::rows_from(link::request(&sock, &plugins::list_request(&scope)).await);
        let _ = tx.send(PluginsMsg::List(scope, r));
    });
}

fn fetch_plugin_detail(
    h: &tokio::runtime::Handle,
    sock: &std::path::Path,
    tx: &mpsc::Sender<PluginsMsg>,
    generation: &std::cell::Cell<u64>,
    scope: &str,
    id: &str,
) {
    let ticket = generation.get().wrapping_add(1);
    generation.set(ticket);
    let (sock, tx) = (sock.to_path_buf(), tx.clone());
    let logs = plugins::logs_request(scope, id);
    let metrics = Request::PluginMetrics {
        scope: scope.into(),
        id: id.into(),
    };
    h.spawn(async move {
        let (logs, metrics) =
            tokio::join!(link::request(&sock, &logs), link::request(&sock, &metrics));
        let _ = tx.send(PluginsMsg::Detail(
            ticket,
            plugins::lines_from(logs),
            plugins::lines_from(metrics),
        ));
    });
}

fn facts_model(facts: &[(String, String)]) -> slint::ModelRc<PluginFact> {
    let facts: Vec<PluginFact> = facts
        .iter()
        .map(|(label, value)| PluginFact {
            label: label.into(),
            value: value.into(),
        })
        .collect();
    slint::ModelRc::new(slint::VecModel::from(facts))
}

fn plugin_row(section: &plugins::Section, r: &plugins::Row) -> PluginRowData {
    let fallback = if r.name.is_empty() { &r.id } else { &r.name };
    let (name, description) = app_ui::store::plugin_copy(&r.id, fallback, &r.description);
    PluginRowData {
        id: r.id.as_str().into(),
        group: app_ui::groups::of(&r.id, "").into(),
        name: name.into(),
        state: r.state_line().into(),
        kind: plugins::chip_kind(&r.state),
        alert: r.needs_attention(),
        device: r.device.as_str().into(),
        description: description.into(),
        version: r.version.as_str().into(),
        busy: section.busy.contains(&r.id),
    }
}

fn update_plugin_detail(w: &AppWindow, model: &plugins::PluginsModel, scope: &str, id: &str) {
    let found = model
        .sections
        .iter()
        .find(|section| section.scope == scope)
        .and_then(|s| Some((s, s.rows().iter().find(|row| row.id == id)?)));
    let Some((section, row)) = found else {
        w.set_plugin_detail_actions(Default::default());
        w.set_plugin_detail_permissions(Default::default());
        w.set_plugin_detail(PluginRowData {
            name: app_ui::store::plugin_copy(id, id, "").0.into(),
            state: app_ui::i18n::tr("Status unavailable").into(),
            kind: 1,
            ..PluginRowData::default()
        });
        return;
    };
    w.set_plugin_detail_actions(facts_model(&row.actions));
    let permissions: Vec<slint::SharedString> = row.permissions.iter().map(Into::into).collect();
    w.set_plugin_detail_permissions(slint::ModelRc::new(slint::VecModel::from(permissions)));
    w.set_plugin_detail(plugin_row(section, row));
}

fn sections(m: &plugins::PluginsModel, filter: i32, query: &str) -> Vec<PluginSectionData> {
    use plugins::SectionState;
    m.sections
        .iter()
        .map(|s| {
            let (status, message) = match &s.state {
                SectionState::Loading => (0, ""),
                SectionState::Message(t) => (2, t.as_str()),
                SectionState::Rows(_) => (1, ""),
            };
            PluginSectionData {
                scope: s.scope.into(),
                title: s.title.as_str().into(),
                status,
                message: message.into(),
                groups: slint::ModelRc::new(slint::VecModel::from(plugin_groups(s, filter, query))),
            }
        })
        .collect()
}

/// first what should be running and is not, then the rest by purpose
fn plugin_groups(s: &plugins::Section, filter: i32, query: &str) -> Vec<PluginGroupData> {
    use app_ui::{groups, i18n::tr};
    let group = |title: String, hint: String, alert: bool, rows: Vec<&plugins::Row>| {
        let mut rows: Vec<PluginRowData> = rows.into_iter().map(|r| plugin_row(s, r)).collect();
        rows.sort_by_key(|r| r.name.to_lowercase());
        PluginGroupData {
            title: title.into(),
            hint: hint.into(),
            alert,
            rows: slint::ModelRc::new(slint::VecModel::from(rows)),
        }
    };
    let (broken, fine): (Vec<_>, Vec<_>) = s
        .rows()
        .iter()
        .filter(|r| plugins::matches_filter(&r.state, filter) && plugins::matches_query(r, query))
        .partition(|r| r.needs_attention());
    let mut out = Vec::new();
    if !broken.is_empty() {
        let hint = tr("These should be running. Start one, or open it to see its log.");
        out.push(group(tr("Not running"), hint, true, broken));
    }
    for (key, rows) in groups::split(fine, |r| groups::of(&r.id, "")) {
        let hint = match key {
            groups::BASE => tr("Other plugins rely on these."),
            _ => String::new(),
        };
        out.push(group(groups::title(key), hint, false, rows));
    }
    out
}

/// what a request to app-core came back with, for the ui thread
enum ChatMsg {
    List {
        resp: io::Result<Response>,
        append: bool,
    },
    Show {
        id: String,
        resp: io::Result<Response>,
    },
    Search {
        query: String,
        resp: io::Result<Response>,
    },
    Deleted {
        id: String,
        resp: io::Result<Response>,
    },
    /// the chat a widget's button asked for by name
    Found {
        title: String,
        say: String,
        resp: io::Result<Response>,
    },
    Sent {
        session: Option<String>,
        text: String,
        resp: io::Result<Response>,
    },
    /// the Stop button's answer; the turn itself ends through its `Sent`
    Cancelled { resp: io::Result<Response> },
}

struct ChatsCtl {
    model: RefCell<ChatsModel>,
    handle: tokio::runtime::Handle,
    socket: PathBuf,
    tx: mpsc::Sender<ChatMsg>,
    /// the search the user last asked for; an older answer is dropped
    wanted_query: RefCell<String>,
    /// the chat a widget's button asked for; opening another one drops it
    wanted_chat: RefCell<String>,
    /// the open chat's bubbles, kept across renders so shown bubbles stay put
    bubbles: Rc<VecModel<BubbleData>>,
}

impl ChatsCtl {
    fn ask(
        &self,
        req: Request,
        wrap: impl FnOnce(io::Result<Response>) -> ChatMsg + Send + 'static,
    ) {
        let (socket, tx) = (self.socket.clone(), self.tx.clone());
        self.handle.spawn(async move {
            let resp = tokio::time::timeout(CHAT_REQUEST_TIMEOUT, link::request(&socket, &req))
                .await
                .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
            let _ = tx.send(wrap(resp));
        });
    }

    fn refresh_list(&self, append: bool) {
        let before = {
            let m = self.model.borrow();
            if !m.query.is_empty() {
                return;
            }
            if append {
                m.next_before.clone()
            } else {
                None
            }
        };
        let req = Request::HistoryList {
            limit: LIST_PAGE,
            kind: None,
            before,
        };
        self.ask(req, move |resp| ChatMsg::List { resp, append });
    }

    fn show(&self, id: &str) {
        let id = id.to_string();
        let req = Request::HistoryShow {
            id: id.clone(),
            last: 100,
        };
        self.ask(req, move |resp| ChatMsg::Show { id, resp });
    }

    /// a message into the open chat, or the first one of a new chat
    fn send(&self, w: &AppWindow, text: String) {
        let (session, title) = {
            let mut m = self.model.borrow_mut();
            let session = m.open.clone();
            m.begin_send(session.clone(), &text);
            (session, m.new_title.clone())
        };
        sound::play(Cue::Sent);
        let req = Request::ChatSend {
            title: title.filter(|_| session.is_none()),
            session_id: session.clone(),
            text: text.clone(),
        };
        self.ask(req, move |resp| ChatMsg::Sent {
            session,
            text,
            resp,
        });
        self.render(w);
    }

    fn handle_msg(&self, w: &AppWindow, msg: ChatMsg) {
        let history = |resp: &io::Result<Response>| match resp {
            Ok(Response::History { offline, data }) => Some((*offline, data.clone())),
            Ok(Response::Error { message }) => {
                tracing::warn!(%message, "chats request refused");
                None
            }
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(error = %e, "chats request failed");
                None
            }
        };
        match msg {
            ChatMsg::List { resp, append } => {
                let mut m = self.model.borrow_mut();
                match history(&resp) {
                    Some((offline, data)) if m.query.is_empty() => {
                        m.apply_list(&data, offline, append)
                    }
                    Some(_) => {}
                    None => m.offline = true,
                }
            }
            ChatMsg::Show { id, resp } => {
                let mut m = self.model.borrow_mut();
                if m.open.as_deref() == Some(id.as_str()) {
                    match history(&resp) {
                        Some((offline, data)) => m.apply_show(&data, offline),
                        None => m.offline = true,
                    }
                }
            }
            ChatMsg::Search { query, resp } => {
                if *self.wanted_query.borrow() == query {
                    if let Some((offline, data)) = history(&resp) {
                        self.model.borrow_mut().apply_search(&query, &data, offline);
                    }
                }
            }
            ChatMsg::Deleted { id, resp } => {
                if history(&resp).is_some() {
                    self.model.borrow_mut().apply_delete(&id);
                    self.refresh_list(false);
                }
            }
            ChatMsg::Found { title, say, resp } => {
                if *self.wanted_chat.borrow() != title {
                    return;
                }
                self.wanted_chat.borrow_mut().clear();
                let Some((_, data)) = history(&resp) else {
                    // not known whether there is one: a second of the same name is worse
                    sound::play(Cue::Error);
                    self.model.borrow_mut().offline = true;
                    self.render(w);
                    return;
                };
                let id = data["id"].as_str();
                self.model.borrow_mut().open_named(&title, id);
                if let Some(id) = id {
                    self.show(id);
                }
                if !say.is_empty() && !self.model.borrow().turn_running() {
                    self.send(w, say);
                }
            }
            ChatMsg::Cancelled { resp } => match resp {
                Ok(Response::Error { message }) => {
                    tracing::warn!(error = %message, "chat cancel failed")
                }
                Err(e) => tracing::warn!(error = %e, "chat cancel failed"),
                Ok(_) => {}
            },
            ChatMsg::Sent {
                session,
                text,
                resp,
            } => {
                let new_session = match &resp {
                    Ok(Response::Turn { session_id, .. }) => session_id.clone(),
                    _ => None,
                };
                let outcome = match &resp {
                    Ok(r) => Outcome::from_response(r),
                    Err(_) => Outcome::Failed("app is not running".into()),
                };
                match &outcome {
                    Outcome::Answer(_) | Outcome::NeedsConfirmation { .. } => {
                        sound::play(Cue::Reply)
                    }
                    Outcome::Failed(_) => sound::play(Cue::Error),
                    Outcome::Declined | Outcome::Cancelled => {}
                }
                let target = new_session.clone().or(session.clone());
                let reload = {
                    let mut m = self.model.borrow_mut();
                    m.finish_send(session, &text, outcome, new_session);
                    if !m.draft.is_empty() {
                        w.set_chat_draft(std::mem::take(&mut m.draft).into());
                    }
                    target.filter(|t| m.open.as_deref() == Some(t.as_str()))
                };
                if let Some(id) = reload {
                    self.show(&id);
                }
                self.refresh_list(false);
            }
        }
        self.render(w);
    }

    fn render(&self, w: &AppWindow) {
        let m = self.model.borrow();
        let (goal, tool, prompt) = m.approval(&w.get_approval_goal()).unwrap_or_default();
        w.set_approval_tool(chats::approval_label(tool).into());
        w.set_approval_action(tool.into());
        w.set_approval_prompt(prompt.into());
        w.set_approval_goal(goal.into());
        let now = chrono::Local::now().timestamp();
        let mut prev_group = String::new();
        let rows: Vec<ChatRowData> = m
            .list
            .iter()
            .map(|r| {
                let group = chats::day_group(r.last_at, now);
                let heading = if group == prev_group {
                    String::new()
                } else {
                    group.clone()
                };
                prev_group = group;
                ChatRowData {
                    id: r.id.as_str().into(),
                    title: r.title.as_str().into(),
                    subtitle: chats::kind_label(r).into(),
                    voice: r.kind == "voice",
                    // no headings in search results: they are ranked, not dated
                    group: if m.query.is_empty() {
                        heading
                    } else {
                        String::new()
                    }
                    .into(),
                    time: chats::short_time(r.last_at, now).into(),
                }
            })
            .collect();
        let mut bubbles: Vec<BubbleData> = m
            .bubbles()
            .into_iter()
            .map(|b| match b.role {
                chats::Role::User => bubble(0, b.text, ""),
                chats::Role::Agent => {
                    let used: Vec<_> = b.used.into_iter().map(used_row).collect();
                    BubbleData {
                        used: ModelRc::new(VecModel::from(used)),
                        ..bubble(1, b.text, "")
                    }
                }
                chats::Role::Pending => bubble(2, b.text, ""),
                chats::Role::Confirm { goal_id, tool } => bubble(3, tool, &goal_id),
                chats::Role::Error => bubble(4, b.text, ""),
            })
            .collect();
        w.set_chat_rows(ModelRc::new(VecModel::from(rows)));
        // the same plugins in a new model would look like a change on every poll
        for (i, b) in bubbles.iter_mut().enumerate() {
            if let Some(old) = self.bubbles.row_data(i) {
                if old.used.iter().eq(b.used.iter()) {
                    b.used = old.used;
                }
            }
        }
        // a row of another kind is a new bubble: it animates in
        sync_model(&self.bubbles, bubbles, |a, b| {
            a.role == b.role && a.goal_id == b.goal_id
        });
        w.set_chat_open_id(m.open.clone().unwrap_or_default().into());
        let title = if m.open_title.is_empty() {
            m.open
                .as_ref()
                .and_then(|id| m.list.iter().find(|r| &r.id == id))
                .map(|r| r.title.clone())
                .unwrap_or_default()
        } else {
            m.open_title.clone()
        };
        w.set_chat_open_title(title.into());
        w.set_chat_has_chat(m.open.is_some() || m.composing_new);
        w.set_chat_turn_running(m.turn_running());
        w.set_chat_offline(m.offline);
        w.set_chat_can_load_more(m.next_before.is_some());
        w.set_chat_search_active(!m.query.is_empty());
    }
}

fn bubble(role: i32, text: String, goal_id: &str) -> BubbleData {
    BubbleData {
        role,
        text: text.into(),
        goal_id: goal_id.into(),
        ..Default::default()
    }
}

fn used_row(u: app_ui::tools_used::Used) -> UsedData {
    UsedData {
        plugin: u.plugin.into(),
        name: u.name.into(),
        what: u.what.into(),
        failed: u.failed,
    }
}

fn wire_chats(window: &AppWindow, chats: &Rc<ChatsCtl>) {
    window.on_chat_open({
        let (c, weak) = (chats.clone(), window.as_weak());
        move |id| {
            let Some(w) = weak.upgrade() else { return };
            c.wanted_chat.borrow_mut().clear();
            c.model.borrow_mut().open_chat(&id);
            c.show(&id);
            c.render(&w);
        }
    });
    window.on_chat_new({
        let (c, weak) = (chats.clone(), window.as_weak());
        move || {
            let Some(w) = weak.upgrade() else { return };
            c.wanted_chat.borrow_mut().clear();
            c.model.borrow_mut().new_chat();
            c.render(&w);
        }
    });
    window.on_chat_named({
        let (c, weak) = (chats.clone(), window.as_weak());
        move |title, say| {
            let Some(w) = weak.upgrade() else { return };
            let (title, say) = (title.to_string(), say.to_string());
            *c.wanted_chat.borrow_mut() = title.clone();
            w.set_screen(1);
            let req = Request::ChatFind {
                title: title.clone(),
            };
            c.ask(req, move |resp| ChatMsg::Found { title, say, resp });
        }
    });
    window.on_chat_search({
        let (c, weak) = (chats.clone(), window.as_weak());
        move |q| {
            let Some(w) = weak.upgrade() else { return };
            let q = q.trim().to_string();
            *c.wanted_query.borrow_mut() = q.clone();
            if q.is_empty() {
                c.model.borrow_mut().clear_search();
                c.refresh_list(false);
                c.render(&w);
            } else {
                let req = Request::HistorySearch {
                    query: q.clone(),
                    limit: 20,
                };
                c.ask(req, move |resp| ChatMsg::Search { query: q, resp });
            }
        }
    });
    window.on_chat_load_more({
        let c = chats.clone();
        move || c.refresh_list(true)
    });
    window.on_chat_send({
        let (c, weak) = (chats.clone(), window.as_weak());
        move |text: SharedString| {
            let Some(w) = weak.upgrade() else { return };
            let text = text.trim().to_string();
            if text.is_empty() {
                return;
            }
            w.set_chat_draft("".into());
            c.send(&w, text);
        }
    });
    window.on_chat_cancel({
        let c = chats.clone();
        move || {
            // the pending ChatSend answers `cancelled` and clears the bubble
            c.ask(Request::ChatCancel, |resp| ChatMsg::Cancelled { resp });
        }
    });
    window.on_chat_resume({
        let (c, weak) = (chats.clone(), window.as_weak());
        move |goal_id, approve, all| {
            let Some(w) = weak.upgrade() else { return };
            let Some(session) = c.model.borrow_mut().take_approval(&goal_id) else {
                return;
            };
            let req = Request::Resume {
                goal_id: goal_id.to_string(),
                approve,
                all,
            };
            c.ask(req, move |resp| ChatMsg::Sent {
                session,
                text: String::new(),
                resp,
            });
            c.render(&w);
        }
    });
    window.on_chat_delete({
        let c = chats.clone();
        move || {
            let Some(id) = c.model.borrow().open.clone() else {
                return;
            };
            let req = Request::HistoryDelete { id: id.clone() };
            c.ask(req, move |resp| ChatMsg::Deleted { id, resp });
        }
    });
}

#[cfg(test)]
mod card_tests {
    use super::*;
    #[test]
    fn changes_only_publish_a_different_card_order() {
        let mut cards = HomeCards::default();
        let order = VecModel::from(vec!["last_chat".into(), "reply".into(), "link".into()]);
        assert!(cards.update(&order, false, false, false));
        assert_eq!(cards.shown, ["link"]);
        assert!(!cards.update(&order, false, false, false));
        assert!(cards.update(&order, true, true, true));
        assert_eq!(cards.shown, ["last_chat", "reply"]);
        order.set_vec(vec!["reply".into(), "last_chat".into()]);
        assert!(cards.update(&order, true, true, true));
        assert_eq!(cards.shown, ["reply", "last_chat"]);
        assert!(!cards.update(&order, false, true, true));
        assert!(cards.update(&order, false, false, false));
        assert!(cards.shown.is_empty());
    }
}
