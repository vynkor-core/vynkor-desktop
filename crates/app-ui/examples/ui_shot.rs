//! Render a screen of the window offscreen to a PNG, with sample data:
//! `cargo run -p app-ui --example ui_shot -- --screen 1 --dark --out chats.png`.
//! No compositor and no running app needed; used for the screenshots in PRs.

use std::path::PathBuf;
use std::rc::Rc;

use anyhow::{bail, Context, Result};
use clap::Parser;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, Model, ModelRc, Rgb8Pixel, SharedString, VecModel};

use app_ui::ui::*;

#[derive(Parser)]
struct Args {
    /// what is typed into the search field of the Plugins screen
    #[arg(long)]
    query: Option<String>,
    /// the services of the open plugin: a file with the data of `Response::Choices`
    #[arg(long)]
    services: Option<PathBuf>,
    /// the app's own update: a state of `Response::Update`, on Settings, About
    #[arg(long)]
    update: Option<String>,
    /// 0 Home, 1 Chats, 2 Plugins, 3 Store, 4 Devices, 5 Settings, or "onboarding"
    #[arg(long, default_value = "0")]
    screen: String,
    #[arg(long, default_value_t = 1280)]
    width: u32,
    #[arg(long, default_value_t = 800)]
    height: u32,
    /// device pixels per logical pixel
    #[arg(long, default_value_t = 1.0)]
    scale: f32,
    #[arg(long)]
    dark: bool,
    /// a look.json to apply (default: «Berry»)
    #[arg(long)]
    look: Option<PathBuf>,
    /// home: while things are moved
    #[arg(long)]
    arrange: bool,
    /// show the window as disconnected
    #[arg(long)]
    offline: bool,
    /// show a sample plugin detail on screen 2 or 3
    #[arg(long)]
    plugin_detail: bool,
    /// with `--plugin-detail` on screen 2: the plugin has settings
    #[arg(long)]
    plugin_form: bool,
    #[arg(long)]
    approval: bool,
    /// the question is about the settings of a plugin
    #[arg(long)]
    approval_settings: bool,
    /// store: 0 the catalog, 1 installed, 2 updates
    #[arg(long, default_value_t = 0)]
    store_view: i32,
    /// show empty lists (no devices yet, nothing installed)
    #[arg(long)]
    empty: bool,
    /// nobody to call by name yet
    #[arg(long)]
    no_agents: bool,
    /// Reflex: missing, fetching, ready, unsupported
    #[arg(long, default_value = "ready")]
    reflex: String,
    /// devices: the kernel can be reached from the local network
    #[arg(long)]
    lan: bool,
    /// devices: this device is a client of another host
    #[arg(long)]
    client: bool,
    /// devices: how Vynkor Relay is doing (off, connecting, online, failed)
    #[arg(long, default_value = "online")]
    relay: String,
    /// devices: open the pairing dialog at this stage (0 form, 1 code, 2 expired)
    #[arg(long)]
    pair: Option<i32>,
    /// onboarding: the step to show (0 language, 1 role, 2 link, 3 AI, 4 test, 5 done, 6 basics, 7 settings)
    #[arg(long, default_value_t = 0)]
    step: i32,
    /// show this raw error wherever a screen has one
    #[arg(long)]
    error: Option<String>,
    /// start on this screen, then switch to `--screen` (to catch the transition)
    #[arg(long)]
    from: Option<i32>,
    /// take the picture this many ms after the switch (or after the window shows);
    /// default: once everything has settled
    #[arg(long)]
    at: Option<u64>,
    /// click at x,y (logical px) once the window has settled; repeatable
    #[arg(long)]
    click: Vec<String>,
    /// the window's language: en or ru
    #[arg(long, default_value = "en")]
    lang: String,
    /// chats: the assistant is thinking (a pending bubble)
    #[arg(long)]
    thinking: bool,
    /// the assistant changed the look: the snackbar and three history rows in Settings
    #[arg(long)]
    look_changes: bool,
    /// free blocks on home, from crates/blocks/presets, with made-up data;
    /// "broken" is one that does not compile. E.g. --blocks weather,plans
    #[arg(long, value_delimiter = ',')]
    blocks: Vec<String>,
    /// show every block on this card style (plain, tonal, accent, outline, none)
    #[arg(long)]
    card: Option<String>,
    /// the Vynkor account: out, linking or in (Settings → Account, the wizard's AI step)
    #[arg(long)]
    account: Option<String>,
    /// hosted server fixture: running, stopped, ready, or unavailable
    #[arg(long)]
    hosted: Option<String>,
    /// the settings page: 0 General, 1 Appearance, 2 Home, 3 Voice, 4 Shortcuts, 5 Account,
    /// 6 Permissions, 7 Agents, 8 Reflex
    #[arg(long)]
    group: Option<i32>,
    /// the shortcut's state, as `HotkeyState::as_str` (Settings, Shortcuts)
    #[arg(long, default_value = "active")]
    hotkey: String,
    /// recognition and speech through servers (Settings, Voice)
    #[arg(long)]
    servers: bool,
    /// open the menu of the device card
    #[arg(long)]
    menu: bool,
    /// click, drag and scroll at random this many times instead of taking a picture, to
    /// look for crashes; `--seed` picks another run
    #[arg(long)]
    monkey: Option<u32>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// on the real screen with the real renderer (`WLR_BACKENDS=headless cage -- …` hides it)
    #[arg(long)]
    real: bool,
    /// 24: the mouse and the keys; 28 adds the system: another scale, focus, language, colors;
    /// 32 the widgets: time, new values, cards coming and going; 36 the desktop's settings
    #[arg(long, default_value_t = 36)]
    monkey_kinds: u32,
    #[arg(long)]
    out: PathBuf,
}

thread_local! {
    /// the clock the window sees: moved by hand, so animations can be caught mid-way
    static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// move the clock forward by `ms` a frame at a time, running timers and animations
/// and drawing (elements under an `if` only come to life when drawn)
fn advance(mw: &MinimalSoftwareWindow, buf: &mut [Rgb8Pixel], stride: usize, ms: u64) {
    let end = NOW.with(|n| n.get()) + ms;
    loop {
        mw.request_redraw();
        mw.draw_if_needed(|r| {
            r.render(buf, stride);
        });
        if NOW.with(|n| n.get()) >= end {
            break;
        }
        NOW.with(|n| n.set((n.get() + 16).min(end)));
        slint::platform::update_timers_and_animations();
    }
}

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> std::time::Duration {
        std::time::Duration::from_millis(NOW.with(|n| n.get()))
    }
}

fn strings(v: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        v.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>(),
    ))
}

fn list<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// id, registry category, installed («», «installed», «update»), status
const STORE: [(&str, &str, &str, &str); 20] = [
    ("calendar", "productivity", "installed", ""),
    ("email", "integration", "", ""),
    ("notes", "productivity", "update", ""),
    ("tasks", "productivity", "", ""),
    ("weather", "integration", "installed", ""),
    ("telegram-bot", "integration", "", ""),
    ("rss", "integration", "", ""),
    ("home", "iot", "", "beta"),
    ("media", "media", "installed", ""),
    ("mqtt", "integration", "", ""),
    ("browser", "desktop", "", ""),
    ("filesystem", "system", "installed", ""),
    ("capture", "desktop", "", ""),
    ("a11y", "desktop", "", "beta"),
    ("agent", "ai", "installed", ""),
    ("ai", "ai", "update", ""),
    ("speech", "voice", "installed", ""),
    ("database", "data", "installed", ""),
    ("secrets", "security", "installed", ""),
    ("network", "network", "installed", ""),
];

fn sample_store(w: &AppWindow, empty: bool, view: i32) {
    use app_ui::{groups, store};
    let st = w.global::<StoreState>();
    let items: Vec<StoreItemData> = STORE
        .iter()
        .map(|(slug, category, installed, status)| {
            let installed = if empty { "" } else { *installed };
            let (action, state) = match installed {
                "installed" => (
                    store::Action::Remove,
                    app_ui::plugins::state_line("running"),
                ),
                "update" => (
                    store::Action::Update,
                    app_ui::i18n::trf("Installed {}, {} available", &[&"0.1.4", &"0.2.0"]),
                ),
                _ => (store::Action::Install, String::new()),
            };
            let (name, summary) = store::plugin_copy(slug, "MQTT", "");
            StoreItemData {
                slug: (*slug).into(),
                group: groups::of(slug, category).into(),
                name: name.into(),
                summary: summary.into(),
                version: "0.1.4".into(),
                state: state.into(),
                action: action.label().into(),
                action_kind: action.kind().into(),
                status: (*status).into(),
                ..Default::default()
            }
        })
        .collect();
    let of = |v: i32| -> Vec<StoreItemData> {
        let shown = |i: &&StoreItemData| match v {
            1 => i.action_kind != "install",
            2 => i.action_kind == "update",
            _ => true,
        };
        items.iter().filter(shown).cloned().collect()
    };
    let split = groups::split(of(view), |i| groups::of(&i.slug, ""));
    let chips = split.iter().map(|(key, items)| StoreGroup {
        key: (*key).into(),
        label: groups::title(key).into(),
        count: items.len() as i32,
    });
    st.set_groups(list(chips.collect()));
    st.set_counts(list(
        (0..3).map(|v| of(v).len() as i32).chain([10]).collect(),
    ));
    let sections = split.into_iter().map(|(key, items)| StoreSectionData {
        title: groups::title(key).into(),
        items: list(items),
    });
    st.set_sections(list(sections.collect()));
    let sets = app_ui::sets::ALL.iter().enumerate().map(|(n, set)| {
        let names = set
            .plugins
            .iter()
            .map(|slug| store::plugin_copy(slug, slug, "").0);
        StoreSet {
            id: set.id.into(),
            title: app_ui::sets::title(set.id).into(),
            contents: names.collect::<Vec<_>>().join(", ").into(),
            have: [0, 2, 4, 0, 0][n],
            total: set.plugins.len() as i32,
            busy: n == 3,
        }
    });
    st.set_sets(list(sets.collect()));
    st.set_view(view);
    st.set_phase(1);
    st.set_base_missing(if empty { 7 } else { 0 });
}

/// the settings of the email plugin, half filled in
fn sample_plugin_form(w: &AppWindow) {
    use app_ui::plugin_form::{rows, Form};
    let setting = |key: &str, kind: &str, value: &str| serde_json::json!({"key": key, "kind": kind, "value": value});
    let mut fields = vec![
        serde_json::json!({"key": "EMAIL_SECRET", "kind": "secret", "required": true}),
        serde_json::json!({"key": "WORK_PASSWORD", "kind": "secret", "set": true}),
        setting("EMAIL_PLUGIN_DEFAULT_ACCOUNT", "text", "anna@example.com"),
        setting("EMAIL_PLUGIN_DEFAULT_IMAP_HOST", "text", "imap.example.com"),
        setting("EMAIL_PLUGIN_DEFAULT_IMAP_PORT", "integer", ""),
        setting("CALENDAR_PLUGIN_NOTIFY", "bool", "true"),
        setting("MAPS_PLUGIN_KIND", "choice", ""),
        setting("EMAIL_PLUGIN_TIMEOUT_MS", "integer", ""),
    ];
    fields[6]["options"] = serde_json::json!(["one", "two"]);
    let form = Form::parse("email", &serde_json::json!({ "fields": fields }));
    let (fields, more) = rows(&form);
    let g = w.global::<PluginForm>();
    g.set_fields(ModelRc::from(fields));
    g.set_more(ModelRc::from(more));
    g.set_incomplete(form.incomplete());
}

/// a plugin that works with one of several services; `file` is what the app sends
fn sample_services(w: &AppWindow, file: &std::path::Path) -> Result<()> {
    let data = serde_json::from_str(&std::fs::read_to_string(file)?)?;
    let c = app_ui::choices::Choices::parse(&data, app_ui::i18n::current());
    let g = w.global::<PluginForm>();
    g.set_fields(list(vec![]));
    g.set_more(list(vec![]));
    g.set_incomplete(false);
    g.set_can_check(c.check);
    g.set_services_title(c.title.into());
    g.set_services_text(c.text.into());
    let rows = c.items.into_iter().map(|s| PluginServiceData {
        id: s.id.into(),
        name: s.name.into(),
        text: s.text.into(),
        address: s.address,
        set: s.set,
        known: s.known,
        current: s.current,
    });
    g.set_services(list(rows.collect()));
    Ok(())
}

fn sample_plugins(w: &AppWindow) {
    use app_ui::{
        groups,
        i18n::{self, tr},
        plugins,
        store::plugin_copy,
    };
    let row = |id: &str, state: &str, alert: bool| {
        let (name, about) = plugin_copy(id, "MQTT", "");
        PluginRowData {
            id: id.into(),
            group: groups::of(id, "").into(),
            name: name.into(),
            description: about.into(),
            version: "0.1.2".into(),
            state: plugins::state_line(state).into(),
            kind: plugins::chip_kind(state),
            alert,
            ..Default::default()
        }
    };
    let mut email = row("email", "failed", true);
    email.state = i18n::trf("Crashed with code {}", &[&1]).into();
    let mut rss = row("rss", "starting", true);
    let why = i18n::trf("Crashed ({})", &[&"SIGSEGV"]);
    rss.state = i18n::trf("{}. Starting again", &[&why]).into();
    let broken = vec![email, rss];
    let fine = vec![
        row("calendar", "running", false),
        row("notes", "stopped", false),
        row("weather", "lazy", false),
        row("media", "running", false),
        row("home", "lazy", false),
        row("filesystem", "running", false),
        row("notify", "running", false),
        row("browser", "lazy", false),
        row("agent", "running", false),
        row("ai", "running", false),
        row("speech", "running", false),
        row("database", "running", false),
        row("secrets", "running", false),
        row("network", "running", false),
    ];
    let mut shown = vec![PluginGroupData {
        title: tr("Not running").into(),
        hint: tr("These should be running. Start one, or open it to see its log.").into(),
        alert: true,
        rows: list(broken),
    }];
    for (key, rows) in groups::split(fine, |r| groups::of(&r.id, "")) {
        let hint = match key {
            groups::BASE => tr("Other plugins rely on these."),
            _ => String::new(),
        };
        shown.push(PluginGroupData {
            title: groups::title(key).into(),
            hint: hint.into(),
            alert: false,
            rows: list(rows),
        });
    }
    w.set_plugin_counts(list(vec![15, 10, 3, 2]));
    w.set_plugin_sections(list(vec![PluginSectionData {
        scope: "local".into(),
        title: tr("This computer").into(),
        status: 1,
        message: "".into(),
        groups: list(shown),
    }]));
}

/// the Permissions page: a fresh install with notes and a phone, one group open
fn sample_access(w: &AppWindow) {
    use app_ui::access::AccessModel;
    use serde_json::json;
    let act = |name: &str, about: &str, mode: &str, critical: bool| json!({"name": name, "description": about, "mode": mode, "critical": critical});
    let mut m = AccessModel::default();
    m.apply(json!({"here": true, "groups": [
        {"id": "desktop", "name": "", "actions": [act("look_change", "", "allow", false), act("block_add", "", "allow", false)]},
        {"id": "notes", "name": "Notes", "actions": [act("note_create", "", "allow", false),
            act("note_list", "", "allow", false), act("note_delete", "", "ask", false),
            act("note_export", "Write every note to a folder. Overwrites.", "off", true)]},
        {"id": "system", "name": "System", "actions": [act("sys_volume_set", "", "allow", false), act("sys_lock", "", "ask", false)]}]}));
    m.toggle("notes");
    let groups = m
        .groups()
        .into_iter()
        .map(|g| AccessGroup {
            id: g.id.into(),
            name: g.name.into(),
            summary: g.summary.into(),
            open: g.open,
            mode: g.mode,
            rows: list(
                g.rows
                    .into_iter()
                    .map(|r| AccessRow {
                        name: r.name.into(),
                        label: r.label.into(),
                        mode: r.mode,
                        critical: r.critical,
                    })
                    .collect(),
            ),
        })
        .collect();
    let st = w.global::<SettingsState>();
    st.set_access_loaded(true);
    st.set_access_groups(list(groups));
    let now = chrono::Local::now().timestamp();
    let log = [("note_delete", "allowed"), ("sys_lock", "declined")]
        .map(|(tool, result)| {
            let r = json!({"tool": tool, "result": result, "updated": (now - 600) * 1000});
            let (what, how, bad) = app_ui::access::log_row(&r, now);
            AccessLog {
                what: what.into(),
                how: how.into(),
                bad,
            }
        })
        .to_vec();
    st.set_access_log(list(log));
}

fn sample_voice(w: &AppWindow, hotkey: &str, servers: bool) {
    let about = w.global::<SettingsState>();
    about.set_app_version("0.3.4".into());
    about.set_kernel_version("0.1.17".into());
    use app_ui::{keys, settings::speech_languages};
    let st = w.global::<SettingsState>();
    let strings = |v: Vec<String>| list(v.into_iter().map(SharedString::from).collect());
    let keys = if hotkey == "off" {
        ""
    } else {
        "SUPER+ALT+space"
    };
    let detail = match hotkey {
        "manual" => {
            "/usr/bin/vynkor-desktop ctl --config /home/me/.config/vyn/config.yaml ptt toggle"
        }
        "taken" => "App menu",
        "failed" => "The desktop did not allow the shortcut",
        _ => "",
    };
    let line = keys::status_line(hotkey, "", detail, false);
    st.set_hotkey_caps(strings(keys::caps(keys, false)));
    st.set_hotkey_status(line.text.into());
    st.set_hotkey_alert(line.alert);
    st.set_hotkey_command(line.command.into());
    st.set_language_names(strings(
        speech_languages("ru").into_iter().map(|l| l.1).collect(),
    ));
    st.set_language_index(1);
    st.set_ui_russian(app_ui::i18n::current() == app_ui::i18n::Lang::Ru);
    st.set_voice_note(app_ui::i18n::tr("Another language downloads its own speech models").into());
    if servers {
        st.set_stt_provider("openai".into());
        st.set_tts_provider("openai".into());
        st.set_stt_key(true);
        st.set_tts_ready(false);
    }
}

/// what the person told, and what the assistant picked up
fn sample_memory(w: &AppWindow) {
    let st = w.global::<SettingsState>();
    st.set_owner_name("Laura".into());
    st.set_memory_loaded(true);
    st.set_memory_learn(true);
    let row = |text: &str, from: &str, ago: &str| MemoryRow {
        id: text.into(),
        text: app_ui::i18n::tr(text).into(),
        from: app_ui::i18n::trf(from, &[&ago]).into(),
        chat: "".into(),
    };
    st.set_memory_total(3);
    st.set_memory_facts(list(vec![
        row("The cat is called Whiskers", "From a conversation, {}", "2 h"),
        row(
            "Does not eat meat and is allergic to nuts, so recipes with either of them are of no use",
            "You asked to remember it, {}",
            "1 d",
        ),
        row("Lives in Tashkent", "You wrote it, {}", "5 d"),
    ]));
}

/// automation rules: one that fired, one that waits for a yes, one whose event is not allowed, one
/// that failed
fn sample_rules(w: &AppWindow) {
    use app_ui::automations::AutomationsModel;
    let now = 100_000_000;
    let mut m = AutomationsModel::default();
    m.press("3");
    m.apply(&ipc_local::Response::Automations {
        data: serde_json::json!({"rules": [
            {"id": "3", "name": "The lamp when I come home", "enabled": true, "heard": true,
             "trigger": {"event_type": "plugin.presence.arrived"},
             "actions": [{"target_action": "home_set"}, {"target_action": "notify_send"}],
             "needs": ["PERMISSION_HOME"], "approved": true, "approvable": true,
             "last_fired_ms": now - 7_200_000, "fire_count": 12},
            {"id": "4", "name": "Tell the server I left", "enabled": true, "heard": true,
             "trigger": {"event_type": "plugin.presence.left"},
             "conditions": [{"path": "/person", "equals": "me"}],
             "actions": [{"target_action": "http_request", "params_json":
                 {"method": "POST", "url": "https://example.org/away", "body": "{{/person}}"}}],
             "needs": ["PERMISSION_NETWORK"], "approved": false, "approval_key": "k", "approvable": true},
            {"id": "2", "name": "Rain", "enabled": true, "heard": false,
             "trigger": {"event_type": "plugin.weather.alert"}, "actions": [{"target_action": "notify_send"}]},
            {"id": "1", "name": "Before a meeting", "enabled": false, "heard": true,
             "trigger": {"event_type": "plugin.calendar.due"}, "actions": [{"target_action": "media_pause"}],
             "last_fired_ms": now - 90_000_000, "fire_count": 2, "last_error": "permission denied"},
        ], "history": {"id": "3", "fires": [
            {"at_ms": now - 7_200_000, "outcome": "dispatched"},
            {"at_ms": now - 90_000_000, "outcome": "failed", "error": "timeout"}]}}),
    });
    let st = w.global::<SettingsState>();
    st.set_rules_loaded(true);
    let rows = m.rules(now).into_iter().map(|r| RuleRow {
        id: r.id.into(),
        name: r.name.into(),
        on: r.on,
        when: r.when.into(),
        does: r.does.into(),
        state: r.state.into(),
        alert: r.alert,
        event: r.event.into(),
        approval_key: r.approval_key.into(),
        details: r.details.into(),
        allowed: r.allowed.into(),
        open: r.open,
        fires: r.fires.join("\n").into(),
    });
    st.set_rules(list(rows.collect()));
}

/// what the models cost
fn sample_spending(w: &AppWindow) {
    use serde_json::json;
    let st = w.global::<SettingsState>();
    let sum = |c: f64, r: i64, i: i64| {
        json!({"cost_usd": c, "requests": r, "input_tokens": i,
        "cached_input_tokens": i * 7 / 10, "output_tokens": i / 60, "unpriced_requests": 12})
    };
    let goal = |t: &str, c: f64| json!({"text": app_ui::i18n::tr(t), "cost_usd": c});
    let part = |k: &str, c: f64, r: i64| json!({"key": k, "cost_usd": c, "requests": r});
    let mut m = app_ui::spending::SpendingModel::default();
    m.apply(&ipc_local::Response::Spending {
        data: json!({
            "today": {
                "total": sum(0.0191, 45, 372_000),
                "by_purpose": [part("goal_step", 0.0182, 30), part("memory_extract", 0.0009, 3), part("goal_query", 0.0, 12)],
                "top_goals": [goal("What's on my list today?", 0.0036), goal("How much charge is left?", 0.0005)]
            },
            "week": {"total": sum(0.0702, 300, 1_900_000)},
            "month": {"total": sum(0.0852, 675, 2_460_000)}
        }),
    });
    let s = m.shown().unwrap();
    let lines = |l: Vec<app_ui::spending::Line>| {
        list(
            l.into_iter()
                .map(|l| SpendingLine {
                    label: l.label.into(),
                    value: l.value.into(),
                    part: l.part,
                })
                .collect(),
        )
    };
    st.set_spending_loaded(true);
    st.set_spending_totals(list(s.totals.into_iter().map(Into::into).collect()));
    st.set_spending_summary(s.summary.into());
    st.set_spending_unpriced(s.unpriced as i32);
    st.set_spending_purposes(lines(s.purposes));
    st.set_spending_goals(lines(s.goals));
}

/// agents called by name, and Reflex watching
fn sample_agents(w: &AppWindow) {
    use app_ui::i18n::{tr, trf};
    let st = w.global::<SettingsState>();
    let agent = |id: &str, name: String, character: String| AgentRow {
        id: id.into(),
        name: name.into(),
        character: character.into(),
        ..Default::default()
    };
    st.set_agents(list(vec![
        agent("a", tr("Jarvis"), tr("Calm, brief, a little ironic")),
        agent("b", "Friday".into(), String::new()),
    ]));
    st.set_agents_listen(true);
    let ready = "Ready. Say “{}”, wait for the sound and ask. Or in one go: “{}, what time is it?”";
    let first = tr("Jarvis");
    st.set_agents_note(trf(ready, &[&first, &first]).into());
    st.set_reflex_here(true);
    st.set_reflex_mode(1);
    st.set_reflex_status(tr("The model is in memory and ready.").into());
    let counts = trf(
        "Since the start: took {} commands, passed {} on.",
        &[&14, &3],
    );
    st.set_reflex_counts(counts.into());
}

fn sample_errors(w: &AppWindow, raw: &str) {
    w.global::<StoreState>().set_error(raw.into());
    w.global::<SettingsState>().set_error(raw.into());
    w.global::<DevicesState>().set_error(raw.into());
    w.global::<OnboardingState>().set_error(raw.into());
    let host = PluginSectionData {
        scope: "host".into(),
        title: "Host".into(),
        status: 2,
        message: raw.into(),
        groups: ModelRc::default(),
    };
    let sections = w.get_plugin_sections();
    let mut v: Vec<PluginSectionData> = sections.iter().collect();
    v.push(host);
    w.set_plugin_sections(ModelRc::new(VecModel::from(v)));
}

fn sample_devices(w: &AppWindow, a: &Args) {
    let st = w.global::<DevicesState>();
    let row = |id: &str, name: &str, status: &str, online, last_seen, grants: &[&str]| {
        app_ui::devices::DeviceRow {
            id: id.into(),
            name: name.into(),
            status: status.into(),
            grants: grants.iter().map(|g| g.to_string()).collect(),
            online: Some(online),
            last_seen,
            created: 1_798_104_000,
            os: "android".into(),
            os_version: "16".into(),
            model: "Google Pixel 8".into(),
            zone: "Asia/Tashkent".into(),
        }
    };
    let user = ["plugins.view", "plugins.logs", "plugins.control"];
    let rows = [
        row(
            "dev_7f3a91",
            "Pixel 8",
            "active",
            true,
            9_990,
            &app_ui::devices::GRANTS,
        ),
        row(
            "dev_02c4e8",
            "Kitchen tablet",
            "active",
            false,
            2_000,
            &user,
        ),
        row("dev_b1d077", "Old phone", "revoked", false, 0, &[]),
    ];
    let rows = if a.empty { &[][..] } else { &rows[..] };
    app_ui::devices_glue::show_rows(w, rows, 10_000);
    let mut model = app_ui::devices::DevicesModel::default();
    model.apply_response(ipc_local::Response::Cloud {
        data: serde_json::json!({
            "server": {"state": "running"},
            "devices": [
                {"name": "Vynkor on laptop", "current": true, "online": true},
                {"name": "Pixel 8", "current": false, "online": false, "last_used_at": 2_800, "created_at": 1_798_104_000},
            ]
        }),
    });
    if !a.empty {
        app_ui::devices_glue::show_cloud(w, &model.cloud, 10_000);
    }
    st.set_lan(a.lan);
    st.set_is_host(!a.client);
    st.set_relay(a.relay.as_str().into());
    st.set_relay_error(
        app_ui::i18n::tr("Vynkor Relay is not reachable. Check the internet and try again.").into(),
    );
    st.set_client_ok(!a.offline);
    st.set_client_head(
        if a.offline {
            "Can't reach the host"
        } else {
            "Connected"
        }
        .into(),
    );
    st.set_client_host("desktop.local:7311".into());
    st.set_client_detail("The host computer is off or on another network.".into());
    if let Some(stage) = a.pair {
        st.set_pair_open(true);
        st.set_pair_stage(stage);
        st.set_qr(slint::Image::from_rgba8(app_ui::devices::qr_image(
            "vynkor://pair?d=preview-only",
        )));
        st.set_countdown(if stage == 2 {
            "Expired — create a new link".into()
        } else {
            "4:52".into()
        });
    }
}

fn sample(w: &AppWindow, thinking: bool) {
    sample_plugins(w);
    w.global::<SettingsState>()
        .set_swatches(ModelRc::new(VecModel::from(swatches())));
    w.set_status(app_ui::i18n::tr("Tap the circle or press Space to talk").into());
    w.set_last_reply("Saturday is free. On Sunday there is lunch at 12:00.".into());
    let rows = [
        (
            "Weekend plan",
            "Saturday is free, on Sunday there is…",
            "14:32",
        ),
        (
            "Letter to the landlord",
            "The draft is ready to send",
            "11:05",
        ),
        (
            "Pilaf for six",
            "900 g of rice, about a kilo of meat",
            "Yesterday",
        ),
    ];
    let rows: Vec<ChatRowData> = rows
        .iter()
        .enumerate()
        .map(|(i, (t, s, d))| ChatRowData {
            id: format!("c{i}").into(),
            title: (*t).into(),
            subtitle: (*s).into(),
            time: (*d).into(),
            group: match i {
                0 => app_ui::i18n::tr("Today"),
                2 => app_ui::i18n::tr("Yesterday"),
                _ => String::new(),
            }
            .into(),
            ..Default::default()
        })
        .collect();
    w.set_chat_rows(ModelRc::new(VecModel::from(rows)));
    w.set_chat_open_id("c0".into());
    w.set_chat_open_title("Weekend plan".into());
    w.set_chat_has_chat(true);
    let bubbles = [
        (true, "What is on this weekend?"),
        (
            false,
            "Saturday is free. On Sunday there is lunch at 12:00 and training at 18:30.",
        ),
    ];
    let mut bubbles: Vec<BubbleData> = bubbles
        .iter()
        .map(|(me, t)| BubbleData {
            role: if *me { 0 } else { 1 },
            text: (*t).into(),
            ..Default::default()
        })
        .collect();
    let asked = [
        (true, "Will it rain? Note it if so", serde_json::json!([])),
        (
            false,
            "Yes, after three. Saved.",
            serde_json::json!([{"tool": "weather_now"}, {"tool": "weather_forecast"}, {"tool": "note_create"}]),
        ),
        (
            true,
            "Send it to Ann and turn the lamp off",
            serde_json::json!([]),
        ),
        (
            false,
            "The lamp is off. Telegram did not answer, so the message is not sent.",
            serde_json::json!([{"tool": "contact_resolve"}, {"tool": "tg_send_message", "error": "timeout"},
                {"tool": "home_set"}, {"tool": "my-phone.battery"}, {"tool": "gh_search"}]),
        ),
    ];
    bubbles.extend(asked.into_iter().map(|(me, text, trace)| {
        let used: Vec<UsedData> = app_ui::tools_used::from_trace(&trace)
            .into_iter()
            .map(|u| UsedData {
                plugin: u.plugin.into(),
                name: u.name.into(),
                what: u.what.into(),
                failed: u.failed,
            })
            .collect();
        BubbleData {
            role: if me { 0 } else { 1 },
            text: text.into(),
            used: ModelRc::new(VecModel::from(used)),
            ..Default::default()
        }
    }));
    if thinking {
        bubbles.push(BubbleData {
            role: 2,
            ..Default::default()
        });
    }
    w.set_chat_bubbles(ModelRc::new(VecModel::from(bubbles)));
}

/// the look file (if any) and the built-in palette, as the app applies them
fn appearance(w: &AppWindow, look: Option<&PathBuf>, dark: bool) -> Result<()> {
    let look = match look {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("read {}", path.display()))?;
            let file = theme::parse_look(&text).map_err(anyhow::Error::msg)?;
            theme::Look::resolve(Some(&file))
        }
        None => theme::Look::default(),
    };
    let mut palette = theme::resolve(
        std::path::Path::new("/nonexistent/theme.json"),
        &theme::NoSystem,
    );
    palette.dark_active = dark;
    if dark {
        palette.mode = theme::Mode::Dark;
    }
    apply_appearance(w, &(palette, look));
    Ok(())
}

const COVER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#2E3A87"/><stop offset="1" stop-color="#C86B98"/></linearGradient></defs><rect width="256" height="256" fill="url(#g)"/><circle cx="128" cy="128" r="70" fill="none" stroke="#FFE7F1" stroke-width="10" opacity="0.8"/><circle cx="128" cy="128" r="14" fill="#FFE7F1"/></svg>"##;

const PHOTO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><defs><linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#F6B38F"/><stop offset="0.6" stop-color="#F7D9C4"/></linearGradient></defs><rect width="640" height="360" fill="url(#s)"/><circle cx="470" cy="150" r="42" fill="#FFF4E8"/><path d="M0 260 L120 170 L220 240 L340 140 L470 250 L560 200 L640 240 L640 360 L0 360 Z" fill="#7A6F9B"/><path d="M0 300 L160 230 L300 290 L440 240 L640 300 L640 360 L0 360 Z" fill="#4C4772"/></svg>"##;

/// a preset's made-up data, with a cover for the player
fn sample_values(name: &str, pics: &std::path::Path) -> serde_json::Value {
    let c = blocks::Catalog::builtin();
    let p = c.get(name);
    let mut v = p
        .map(|p| p.sample(blocks::lang::current()).clone())
        .unwrap_or_default();
    if name == "now-playing" {
        v["cover"] = serde_json::json!(pics.join("cover.svg"));
    }
    v
}

/// a widget's own folder is named after it
fn block_id(name: &str) -> &str {
    name.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(name)
}

/// the named presets with made-up data on home; "broken" does not compile
fn sample_blocks(
    w: &AppWindow,
    names: &[String],
    card: Option<&str>,
) -> Result<app_ui::blocks_view::BlockViews> {
    let card = card
        .map(|c| blocks::CardStyle::parse(c).with_context(|| format!("no card style {c}")))
        .transpose()?;
    let pics = std::env::temp_dir().join("vynkor-ui-shot");
    std::fs::create_dir_all(&pics)?;
    std::fs::write(pics.join("cover.svg"), COVER_SVG)?;
    std::fs::write(pics.join("photo.svg"), PHOTO_SVG)?;
    let read = |name: &str| -> Result<blocks::Block> {
        // one's own widget by its folder
        if name.contains('/') {
            let dir = std::path::Path::new(name);
            return Ok(blocks::Block {
                id: block_id(name).into(),
                spec: blocks::parse_spec(&std::fs::read_to_string(dir.join("block.json"))?)
                    .map_err(anyhow::Error::msg)?,
                slint: std::fs::read_to_string(dir.join("block.slint"))?,
            });
        }
        let c = blocks::Catalog::builtin();
        let p = c.get(name).with_context(|| format!("no preset {name}"))?;
        let spec = if p.needs_image {
            p.spec_with_image("photo.svg")
        } else {
            p.spec.to_string()
        };
        Ok(blocks::Block {
            id: name.into(),
            spec: blocks::parse_spec(&spec).map_err(anyhow::Error::msg)?,
            slint: p.slint.clone(),
        })
    };
    let mut list = Vec::new();
    for n in names {
        if n == "broken" {
            let mut b = read("clock")?;
            b.id = "broken".into();
            b.spec.title = "Sleep timer".into();
            b.slint = b.slint.replace("in property <string> now-time;", "");
            list.push(Ok(b));
        } else {
            list.push(Ok(read(n)?));
        }
    }
    if let Some(c) = card {
        for b in list.iter_mut().flatten() {
            b.spec.card = c;
        }
    }
    let mut v = app_ui::blocks_view::BlockViews::default();
    v.set_images_dir(pics.clone());
    v.sync(list);
    for n in names {
        v.set_values(block_id(n), &sample_values(block_id(n), &pics), "", false);
    }
    let rows: Vec<BlockSlot> = names
        .iter()
        .map(|n| block_id(n))
        .map(|id| match v.slot(id) {
            Some(s) => BlockSlot {
                id: s.id.into(),
                title: s.title.into(),
                broken: s.broken.into(),
                can_restore: true,
                factory: s.factory,
                card: s.card.into(),
                missing: std::env::var("MISSING")
                    .ok()
                    .filter(|m| id == m)
                    .unwrap_or_default()
                    .into(),
                // ACCESS=weather:ask or weather:refused
                access: std::env::var("ACCESS")
                    .ok()
                    .and_then(|a| Some(a.split_once(':').filter(|(n, _)| *n == id)?.1.to_string()))
                    .unwrap_or_default()
                    .into(),
            },
            None => BlockSlot::default(),
        })
        .collect();
    w.global::<Blocks>()
        .set_slots(ModelRc::new(VecModel::from(rows)));
    let own: Vec<OwnBlock> = names
        .iter()
        .enumerate()
        .filter_map(|(i, id)| Some((i, v.slot(id)?)))
        .map(|(i, s)| OwnBlock {
            id: s.id.into(),
            title: s.title.into(),
            newer: i == 1,
        })
        .collect();
    w.global::<Blocks>()
        .set_own(ModelRc::new(VecModel::from(own)));
    Ok(v)
}

/// the Store's widgets
fn sample_shelf(w: &AppWindow) -> app_ui::blocks_view::BlockViews {
    let all: Vec<_> = blocks::builtin()
        .iter()
        .filter(|p| !p.needs_image)
        .cloned()
        .collect();
    let mut v = app_ui::blocks_view::BlockViews::default();
    app_ui::blocks_view::preview(&mut v, &all);
    let rows: Vec<BlockPreset> = all
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((i, p, v.slot(&p.name)?)))
        .map(|(i, p, s)| BlockPreset {
            name: p.name.as_str().into(),
            title: p.title().into(),
            about: p.about().into(),
            on_home: if i == 1 { "weather".into() } else { "".into() },
            ready: true,
            factory: s.factory,
            card: s.card.into(),
        })
        .collect();
    w.global::<Blocks>()
        .set_presets(ModelRc::new(VecModel::from(rows)));
    v
}

/// the Account card through the real model, so the words are the app's
fn sample_account(
    w: &AppWindow,
    stage: &str,
    error: Option<&str>,
    hosted: Option<&str>,
) -> Result<()> {
    use app_ui::account::{AccountModel, AccountOp};
    use serde_json::json;
    let mut me = json!({
        "plan": "basic", "plan_title": "Basic", "active": true, "period_end": 1_799_625_600,
        "plan_credits": 13180, "plan_credits_total": 17500, "wallet_credits": 10000,
        "credits": 23180, "answers_left": 5795, "blocked": null,
        "period_usage": {"calls": 412, "input_tokens": 1_684_000, "output_tokens": 141_000, "credits": 4320},
    });
    if stage == "low" {
        me["plan_credits"] = json!(0);
        me["wallet_credits"] = json!(48);
        me["credits"] = json!(48);
        me["answers_left"] = json!(12);
    }
    if let Some(mode) = hosted {
        let size = json!({"memory_mb": 512, "cpu_percent": 50, "disk_mb": 2048});
        me["hosting"] = match mode {
            "running" | "stopped" => json!({
                "included": size, "server": {"state": mode, "size": size}
            }),
            "ready" => json!({"included": size, "server": null}),
            "unavailable" => json!({"included": null, "server": null}),
            _ => bail!("--hosted: running, stopped, ready or unavailable"),
        };
    }
    let data = match stage {
        "out" => json!({"configured": true, "signed_in": false, "linking": null, "me": null}),
        "linking" => json!({"configured": true, "signed_in": false,
            "linking": {"code": "KXTB-7QMP", "url": "https://example.invalid/link?code=KXTB-7QMP"}, "me": null}),
        "in" | "low" => {
            json!({"configured": true, "signed_in": true, "email": "anna@example.com", "linking": null, "me": me})
        }
        "none" => json!({"configured": false, "signed_in": false, "linking": null, "me": null}),
        _ => bail!("--account: out, linking, in, low or none"),
    };
    let mut m = AccountModel::default();
    m.apply(AccountOp::Show, &ipc_local::Response::Account { data });
    if let Some(e) = error {
        m.error = e.into();
    }
    if stage == "in" {
        // two weeks of made-up requests ending today
        let now = chrono::Local::now();
        let midnight = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .timestamp();
        let per = [12, 30, 8, 0, 44, 61, 25, 18, 0, 0, 37, 52, 70, 29];
        let days: Vec<_> = per
            .iter()
            .enumerate()
            .map(|(i, c)| json!({"day": midnight - (13 - i as i64) * 86_400, "calls": c / 4, "credits": c * 9}))
            .collect();
        let recent: Vec<_> = (0..8)
            .map(|i| json!({"at": now.timestamp() - i * 2400, "device": if i % 3 == 0 { "Pixel 8" } else { "Vynkor on laptop" },
                "input_tokens": 5400 - i * 310, "cached_tokens": 3900 - i * 200, "output_tokens": 520 + i * 31, "credits": 9 - i % 4}))
            .collect();
        m.apply(
            AccountOp::Usage,
            &ipc_local::Response::Account {
                data: json!({"days": days, "recent": recent,
                    "total": {"calls": 96, "input_tokens": 481_000, "cached_tokens": 352_000, "output_tokens": 41_200, "credits": 3906}}),
            },
        );
    }
    let v = m.view();
    let st = w.global::<AccountState>();
    st.set_configured(v.configured);
    st.set_stage(v.stage.as_str().into());
    st.set_email(v.email.as_str().into());
    st.set_code(v.code.as_str().into());
    st.set_verification_qr(if v.verification_url.is_empty() {
        slint::Image::default()
    } else {
        slint::Image::from_rgba8(app_ui::devices::qr_image(&v.verification_url))
    });
    st.set_credits(v.credits.as_str().into());
    st.set_answers(v.answers.as_str().into());
    st.set_plan(v.plan.as_str().into());
    st.set_plan_fraction(v.plan_fraction);
    st.set_usage(v.usage.as_str().into());
    st.set_blocked(v.blocked.as_str().into());
    st.set_low(v.low.as_str().into());
    st.set_hosted_status(v.hosted_status.as_str().into());
    st.set_hosted_size(v.hosted_size.as_str().into());
    st.set_hosted_running(v.hosted_running);
    st.set_error(m.error.as_str().into());
    if let Some(u) = m.usage(chrono::Local::now().timestamp()) {
        st.set_usage_shown(true);
        st.set_usage_empty(u.empty);
        let bars: Vec<UsageBarData> = u
            .bars
            .iter()
            .map(|b| UsageBarData {
                label: b.label.as_str().into(),
                fraction: b.fraction,
                tip: b.tip.as_str().into(),
                today: b.today,
            })
            .collect();
        st.set_usage_bars(ModelRc::new(VecModel::from(bars)));
        let totals: Vec<UsageTotal> = u
            .totals
            .iter()
            .map(|(v, l)| UsageTotal {
                value: v.as_str().into(),
                label: l.as_str().into(),
            })
            .collect();
        st.set_usage_totals(ModelRc::new(VecModel::from(totals)));
        let rows: Vec<UsageRowData> = u
            .rows
            .iter()
            .map(|r| UsageRowData {
                when: r.when.as_str().into(),
                device: r.device.as_str().into(),
                tokens: r.tokens.as_str().into(),
                credits: r.credits.as_str().into(),
            })
            .collect();
        st.set_usage_rows(ModelRc::new(VecModel::from(rows)));
    }
    Ok(())
}

fn main() -> Result<()> {
    let a = Args::parse();
    let mw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    if !a.real {
        slint::platform::set_platform(Box::new(Offscreen(mw.clone())))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let lang = app_ui::i18n::resolve(&a.lang, |_| None);
    app_ui::i18n::set(lang);
    let w = AppWindow::new()?;
    app_ui::i18n::apply(lang);
    wire_humanize(&w);
    appearance(&w, a.look.as_ref(), a.dark)?;
    sample(&w, a.thinking);
    sample_store(&w, a.empty, a.store_view);
    if a.approval_settings {
        let asked = serde_json::json!({"tool": "plugin_settings_set", "params": {
            "plugin": "weather", "changes": [
                {"key": "WEATHER_PLUGIN_CACHE_SECS", "from": "60", "to": "600"},
                {"key": "WEATHER_PLUGIN_DEFAULT_LAT", "from": "", "to": "41.31"}]}});
        w.set_approval_goal("sample#1".into());
        w.set_approval_tool(app_ui::chats::approval_label("plugin_settings_set").into());
        w.set_approval_action("plugin_settings_set".into());
        w.set_decision_details(app_ui::access::asked(&asked).into());
        w.set_decision_critical(true);
        w.set_approval_prompt("Keep the weather for ten minutes".into());
    }
    if a.approval {
        w.set_approval_goal("sample#1".into());
        w.set_approval_tool(app_ui::chats::approval_label("note_create").into());
        w.set_approval_action("note_create".into());
        w.set_decision_details(
            app_ui::access::details(&serde_json::json!({
                "title": "Shopping", "text": "Milk, bread, two lemons", "pinned": true}))
            .into(),
        );
        w.set_approval_prompt("Save the shopping list to my notes".into());
    }
    sample_devices(&w, &a);
    if let Some(raw) = &a.error {
        sample_errors(&w, raw);
    }
    w.set_connected(!a.offline);
    w.set_status(
        app_ui::i18n::tr(if a.offline {
            "Reconnecting…"
        } else {
            "Tap the circle or press Space to talk"
        })
        .into(),
    );
    w.set_greeting(app_ui::home::greeting(19).into());
    w.global::<Device>().set_name("laptop".into());
    let look = w.global::<Look>();
    let order: Vec<String> = look.get_cards().iter().map(|s| s.to_string()).collect();
    let mut cards = app_ui::home::today_cards(&order, !a.offline, true, true);
    if !a.blocks.is_empty() {
        let blocks: Vec<String> = a
            .blocks
            .iter()
            .map(|b| format!("block:{}", block_id(b)))
            .collect();
        cards.retain(|c| a.look.is_some() && !c.starts_with("block:"));
        cards.splice(0..0, blocks);
    }
    let cards: Vec<&str> = cards.iter().map(String::as_str).collect();
    w.set_today_cards(strings(&cards));
    if !a.blocks.is_empty() {
        look.set_cards(strings(&cards));
    }
    let views = if a.blocks.is_empty() {
        None
    } else {
        Some(sample_blocks(&w, &a.blocks, a.card.as_deref())?)
    };
    w.set_last_chat_title("Weekend plan".into());
    let files = theme::look_change::Files::new("/nonexistent".into(), "/nonexistent".into());
    let home = app_ui::home_glue::HomeGlue::new(&w, files);
    w.set_orb_path(
        app_ui::home::orb_frame(
            app_ui::model::CircleView {
                radius: 0.5,
                wave: 0.0,
            },
            0.0,
            false,
        )
        .into(),
    );
    match a.screen.as_str() {
        "onboarding" => {
            w.set_onboarding_open(true);
            let st = w.global::<OnboardingState>();
            st.set_step(a.step);
            let names = app_ui::settings::speech_languages("").into_iter().skip(1);
            st.set_languages(list(names.map(|l| l.1.into()).collect()));
            st.set_language(0);
            st.set_language_note(
                app_ui::i18n::trf(
                    "The free speech models are downloaded in the background: {} MB.",
                    &[&121],
                )
                .into(),
            );
            st.set_voice_note(
                app_ui::i18n::trf("Downloading the speech models: {}", &[&"42%"]).into(),
            );
            // host path: language, settings, role, basics, AI, test; client: …, link, done
            let (at, of, role) = match a.step {
                0 | 1 | 7 => (0, 0, ""),
                2 => (4, 5, "client"),
                5 => (5, 5, "client"),
                6 => (4, 6, "host"),
                3 => (5, 6, "host"),
                _ => (6, 6, "host"),
            };
            st.set_step_at(at);
            st.set_step_count(of);
            st.set_role(role.into());
            if a.step == 4 {
                st.set_test_state(1);
                st.set_test_text("OK".into());
            }
            if a.step == 3 && a.offline {
                st.set_error(
                    "The service answered 401: the API key is wrong or has expired.".into(),
                );
            }
        }
        s => match s.parse::<i32>() {
            Ok(i @ 0..=5) => w.set_screen(a.from.unwrap_or(i)),
            _ => bail!("--screen: 0..5 or onboarding"),
        },
    }
    if a.plugin_detail && a.screen == "2" {
        let fact = |label: &str, value: &str| PluginFact {
            label: label.into(),
            value: value.into(),
        };
        let (name, about) = app_ui::store::plugin_copy("notes", "", "");
        w.set_plugin_detail(PluginRowData {
            id: "notes".into(),
            group: "everyday".into(),
            name: name.into(),
            version: "0.2.2".into(),
            state: app_ui::plugins::state_line("running").into(),
            description: about.into(),
            ..Default::default()
        });
        w.set_plugin_detail_actions(list(vec![
            fact("note_search", "Find notes by tag or date."),
            fact("note_create", "Save a note, with tags if you name them."),
            fact("note_delete", ""),
        ]));
        w.set_plugin_detail_permissions(list(
            ["storage", "event_publish"]
                .map(|p| app_ui::store::permission_label(p).into())
                .to_vec(),
        ));
        w.set_plugin_detail_scope("local".into());
        let usage = ["Resident memory (MiB): 18.4".to_string()];
        let facts = app_ui::plugins::usage_facts(&usage);
        w.set_plugin_facts(list(facts.iter().map(|(l, v)| fact(l, v)).collect()));
        w.set_plugin_logs_text("12:03:12  Registered notes\n12:05:01  Notes index loaded".into());
        w.set_plugin_logs_open(true);
    }
    if a.plugin_form {
        sample_plugin_form(&w);
        if let Some(file) = &a.services {
            sample_services(&w, file)?;
        }
    }
    if a.plugin_detail && a.screen == "3" {
        let store = w.global::<StoreState>();
        let (name, summary) = app_ui::store::plugin_copy("weather", "", "");
        store.set_detail(StoreItemData {
            slug: "weather".into(),
            group: "everyday".into(),
            name: name.into(),
            summary: summary.into(),
            description: "Current weather and daily forecast from Open-Meteo — no API key.".into(),
            category: app_ui::store::category_label("integration").into(),
            version: "0.1.2".into(),
            action: app_ui::i18n::tr("Install").into(),
            action_kind: "install".into(),
            ..Default::default()
        });
        store.set_permissions(list(
            ["network", "ipc_send"]
                .map(|p| app_ui::store::permission_label(p).into())
                .to_vec(),
        ));
    }
    if let Some(q) = &a.query {
        w.set_plugin_query(q.into());
    }
    if let Some(g) = a.group {
        w.set_settings_group(g);
    }
    w.global::<Device>().set_menu_open(a.menu);
    w.global::<Device>().set_connected(!a.offline);
    w.global::<Device>().set_host(!a.client);
    sample_voice(&w, &a.hotkey, a.servers);
    sample_access(&w);
    sample_agents(&w);
    sample_memory(&w);
    sample_rules(&w);
    sample_spending(&w);
    w.global::<SettingsState>().set_agents_here(true);
    let st = w.global::<SettingsState>();
    st.set_reflex_files(a.reflex.as_str().into());
    st.set_reflex_percent(42);
    st.set_reflex_done(235);
    st.set_reflex_total(559);
    if a.no_agents {
        let st = w.global::<SettingsState>();
        st.set_agents(list(vec![]));
        st.set_agents_listen(false);
        st.set_agents_note("".into());
    }
    if let Some(stage) = &a.account {
        w.set_settings_group(5);
        sample_account(&w, stage, a.error.as_deref(), a.hosted.as_deref())?;
    }
    if let Some(state) = &a.update {
        w.set_settings_group(0);
        let st = w.global::<SettingsState>();
        st.set_update_state(state.as_str().into());
        st.set_update_version("0.4.0".into());
        st.set_update_percent(42);
        st.set_update_error("cannot reach dl.vynkor.win".into());
    }
    if a.look_changes {
        w.set_snack_text("Look changed: Bigger text and the dock at the bottom".into());
        w.set_snack_undo(true);
        w.set_snack_shown(true);
        let rows: Vec<LookChange> = [
            ("3", "Bigger text and the dock at the bottom", "just now"),
            ("2", "Dark colors", "12 min ago"),
            ("1", "Blue accent", "2 d ago"),
        ]
        .into_iter()
        .map(|(id, summary, when)| LookChange {
            id: id.into(),
            summary: summary.into(),
            when: when.into(),
        })
        .collect();
        w.global::<SettingsState>()
            .set_look_changes(ModelRc::new(VecModel::from(rows)));
    }
    let shelf = (a.store_view == 3).then(|| sample_shelf(&w));
    for v in views.iter().chain(&shelf) {
        let t = chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 12, 9, 18, 40, 0).unwrap();
        v.tick(t, &app_ui::blocks_view::AppBits::default());
    }
    mw.dispatch_event(WindowEvent::ScaleFactorChanged {
        scale_factor: a.scale,
    });
    let (pw, ph) = (
        (a.width as f32 * a.scale) as u32,
        (a.height as f32 * a.scale) as u32,
    );
    mw.set_size(slint::PhysicalSize::new(pw, ph));
    w.show()?;
    let mut buf = vec![Rgb8Pixel::default(); (pw * ph) as usize];
    let stride = pw as usize;
    match (a.from, a.at) {
        (None, Some(at)) => advance(&mw, &mut buf, stride, at),
        _ => advance(&mw, &mut buf, stride, 3000),
    }
    if a.arrange {
        w.global::<HomeGrid>().invoke_start();
    }
    let on_home: Vec<SharedString> = w.get_today_cards().iter().collect();
    // the cards say what they need once they are drawn
    for _ in 0..5 {
        home.poll(&w, &on_home);
        advance(&mw, &mut buf, stride, 400);
    }
    if let Some(n) = a.monkey {
        if a.real {
            // for good: the timer outlives this function's borrows otherwise
            let (a, home, views): (&'static Args, &'static _, &'static _) = (
                Box::leak(Box::new(a)),
                Box::leak(Box::new(home)),
                Box::leak(Box::new(views)),
            );
            let step = monkey(w.clone_strong(), a, home, views.as_ref(), |_| ());
            let timer = slint::Timer::default();
            let every = std::time::Duration::from_millis(12);
            timer.start(slint::TimerMode::Repeated, every, step);
            slint::run_event_loop()?;
            return Ok(());
        }
        let mut step = monkey(w.clone_strong(), &a, &home, views.as_ref(), |ms| {
            advance(&mw, &mut buf, stride, ms)
        });
        (0..n).for_each(|_| step());
        return Ok(());
    }
    for c in &a.click {
        let (x, y) = c
            .split_once(',')
            .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)))
            .context("--click x,y")?;
        let position = slint::LogicalPosition::new(x, y);
        let button = slint::platform::PointerEventButton::Left;
        mw.dispatch_event(WindowEvent::PointerMoved { position });
        mw.dispatch_event(WindowEvent::PointerPressed { position, button });
        mw.dispatch_event(WindowEvent::PointerReleased { position, button });
        advance(&mw, &mut buf, stride, 3000);
    }
    if a.from.is_some() {
        if let Ok(i) = a.screen.parse::<i32>() {
            w.set_screen(i);
        }
        advance(&mw, &mut buf, stride, a.at.unwrap_or(3000));
    }
    // a second pass lets layouts that depend on measured text settle
    for _ in 0..2 {
        mw.request_redraw();
        mw.draw_if_needed(|r| {
            r.render(&mut buf, pw as usize);
        });
    }
    let file =
        std::fs::File::create(&a.out).with_context(|| format!("create {}", a.out.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), pw, ph);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header()?;
    let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    wr.write_image_data(&bytes)?;
    Ok(())
}

#[test]
fn the_window_answers_clicks_and_keys() -> Result<()> {
    let software = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(software.clone())))
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    let window = AppWindow::new()?;
    appearance(&window, None, false)?;
    sample_store(&window, false, 0);
    window.set_screen(3);

    let clicked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = clicked.clone();
    window.global::<StoreState>().on_pick_group(move |group| {
        received.borrow_mut().push(group);
    });

    let (width, height) = (880, 690);
    software.set_size(slint::PhysicalSize::new(width, height));
    window.show()?;
    let mut frame = vec![Rgb8Pixel::default(); width as usize * height as usize];
    advance(&software, &mut frame, width as usize, 400);

    // One press and release on the Everyday chip, both within one frame.
    let position = slint::LogicalPosition::new(240.0, 242.0);
    let button = slint::platform::PointerEventButton::Left;
    software.dispatch_event(WindowEvent::PointerMoved { position });
    software.dispatch_event(WindowEvent::PointerPressed { position, button });
    software.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(clicked.borrow().as_slice(), ["everyday"]);

    // A request arriving over Store blocks the underlying controls, then
    // routes each decision to the originating channel and specific step.
    let decisions = Rc::new(std::cell::RefCell::new(Vec::new()));
    let chat = decisions.clone();
    window.on_chat_resume(move |id, yes, all| chat.borrow_mut().push(("chat", id, yes, all)));
    let voice = decisions.clone();
    window.on_voice_decision(move |id, yes, all| voice.borrow_mut().push(("voice", id, yes, all)));
    window.set_approval_goal("g#3".into());
    window.set_approval_tool("note_create".into());
    window.set_voice_goal("v#2".into());
    window.set_voice_tool("task_done".into());
    advance(&software, &mut frame, width as usize, 500);
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        software.dispatch_event(WindowEvent::PointerMoved { position });
        software.dispatch_event(WindowEvent::PointerPressed { position, button });
        software.dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    click(240., 242.);
    assert_eq!(clicked.borrow().len(), 1);
    click(670., 395.);
    assert_eq!(&*decisions.borrow(), &[("chat", "g#3".into(), true, false)]);
    window.set_approval_goal("".into());
    click(670., 395.);
    assert_eq!(decisions.borrow().len(), 1);
    advance(&software, &mut frame, width as usize, 500);
    // Deny stands between «For this request» and «Allow once»
    click(570., 395.);
    assert_eq!(
        decisions.borrow().last(),
        Some(&("voice", "v#2".into(), false, false))
    );
    // the same action again and again: one yes for the whole request
    window.set_approval_goal("g#5".into());
    advance(&software, &mut frame, width as usize, 500);
    click(485., 395.);
    assert_eq!(
        decisions.borrow().last(),
        Some(&("chat", "g#5".into(), true, true))
    );
    window.set_approval_goal("".into());
    window.set_voice_goal("".into());

    // Keys work in the window whatever the layout: Ctrl+б is Ctrl+, on a Russian one.
    use slint::platform::Key;
    let settings = window.global::<SettingsState>();
    settings.on_key_name(|t| app_ui::keys::key_name(&t).unwrap_or_default().into());
    let press = |text: SharedString| {
        software.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        software.dispatch_event(WindowEvent::KeyReleased { text });
    };
    let ctrl = |text: &str| {
        let down: SharedString = Key::Control.into();
        software.dispatch_event(WindowEvent::KeyPressed { text: down.clone() });
        press(text.into());
        software.dispatch_event(WindowEvent::KeyReleased { text: down });
    };
    ctrl("б");
    assert_eq!(window.get_screen(), 5);
    ctrl("2");
    assert_eq!(window.get_screen(), 1);
    // not while a request waits for its answer
    window.set_approval_goal("g#4".into());
    ctrl(",");
    assert_eq!(window.get_screen(), 1);
    window.set_approval_goal("".into());

    // Esc closes the menu of the device card.
    window.global::<Device>().set_menu_open(true);
    advance(&software, &mut frame, width as usize, 300);
    press(Key::Escape.into());
    assert!(!window.global::<Device>().get_menu_open());

    // The shortcut field listens after a click, takes the keys the window would use, and
    // stops once a press made a shortcut.
    let heard = Rc::new(std::cell::RefCell::new(Vec::new()));
    let keys = heard.clone();
    settings.on_hotkey_press(move |text, ctrl, _, _, _| {
        let name = app_ui::keys::key_name(&text).unwrap_or_default();
        let done = ctrl && !name.is_empty();
        if done {
            keys.borrow_mut().push(name);
        }
        done
    });
    // the space bar on Home is the talk key; typing it elsewhere is just a space
    let talk = Rc::new(std::cell::RefCell::new(Vec::new()));
    let said = talk.clone();
    window.on_talk(move |down| said.borrow_mut().push(down));
    let text: SharedString = " ".into();
    let space =
        |event: fn(SharedString) -> WindowEvent| software.dispatch_event(event(text.clone()));
    window.set_screen(1);
    advance(&software, &mut frame, width as usize, 600);
    space(|text| WindowEvent::KeyPressed { text });
    space(|text| WindowEvent::KeyReleased { text });
    assert!(talk.borrow().is_empty());
    ctrl("1");
    advance(&software, &mut frame, width as usize, 600);
    space(|text| WindowEvent::KeyPressed { text });
    space(|text| WindowEvent::KeyPressRepeated { text });
    assert_eq!(talk.borrow().as_slice(), [true]);
    space(|text| WindowEvent::KeyReleased { text });
    assert_eq!(talk.borrow().as_slice(), [true, false]);
    // Escape hushes the answer, and is nobody's business otherwise
    let hushed = Rc::new(std::cell::Cell::new(0));
    let count = hushed.clone();
    window.on_voice_cancel(move || count.set(count.get() + 1));
    let escape = || {
        let text: SharedString = slint::platform::Key::Escape.into();
        software.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        software.dispatch_event(WindowEvent::KeyReleased { text });
    };
    escape();
    assert_eq!(hushed.get(), 0);
    window.set_speaking(true);
    escape();
    assert_eq!(hushed.get(), 1);
    window.set_speaking(false);
    // held while the window loses the keyboard: the recording ends too
    space(|text| WindowEvent::KeyPressed { text });
    software.dispatch_event(WindowEvent::WindowActiveChanged(false));
    advance(&software, &mut frame, width as usize, 100);
    assert_eq!(talk.borrow().as_slice(), [true, false, true, false]);
    software.dispatch_event(WindowEvent::WindowActiveChanged(true));

    a_phone_gets_a_name(&software, &window, &mut frame, width as usize);
    move_things(&software, &window, &mut frame, width as usize)?;
    devices_answer(&software, &window, &mut frame, width as usize);

    sample_voice(&window, "active", false);
    window.set_screen(5);
    window.set_settings_group(4);
    advance(&software, &mut frame, width as usize, 600);
    ctrl("2");
    assert_eq!(window.get_screen(), 1, "nobody listens yet");
    window.set_screen(5);
    advance(&software, &mut frame, width as usize, 600);
    let field = find_field(&software, &window, &mut frame, width as usize);
    assert!(field, "a click on the keys starts listening");
    ctrl("2");
    assert_eq!(heard.borrow().as_slice(), ["2"]);
    assert_eq!(window.get_screen(), 5, "the field kept the key to itself");
    agents_are_made(&software, &window, &mut frame, width as usize);
    Ok(())
}

/// the buttons of a device work while the app keeps refreshing the list
#[cfg(test)]
fn devices_answer(
    software: &MinimalSoftwareWindow,
    window: &AppWindow,
    frame: &mut [Rgb8Pixel],
    stride: usize,
) {
    let st = window.global::<DevicesState>();
    let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = asked.clone();
    st.on_revoke(move |id| log.borrow_mut().push(format!("revoke {id}")));
    let log = asked.clone();
    st.on_remove(move |id| log.borrow_mut().push(format!("remove {id}")));
    let log = asked.clone();
    st.on_save_perms(move |id, _, _, _, _, _, _, _| log.borrow_mut().push(format!("save {id}")));
    st.set_is_host(true);
    window.set_screen(4);
    let mut row = app_ui::devices::DeviceRow {
        id: "phone".into(),
        name: "Phone".into(),
        status: "active".into(),
        grants: vec![],
        online: Some(true),
        last_seen: 100,
        created: 0,
        os: String::new(),
        os_version: String::new(),
        model: String::new(),
        zone: String::new(),
    };
    // as in the app: the list is shown again on every tick
    let mut tick = |row: &app_ui::devices::DeviceRow, ms: u64| {
        for _ in 0..ms / 16 {
            app_ui::devices_glue::show_rows(window, std::slice::from_ref(row), 100);
            advance(software, frame, stride, 16);
        }
    };
    let button = slint::platform::PointerEventButton::Left;
    let mut click = |row: &app_ui::devices::DeviceRow, (x, y): (f32, f32)| {
        let position = slint::LogicalPosition::new(x, y);
        software.dispatch_event(WindowEvent::PointerMoved { position });
        software.dispatch_event(WindowEvent::PointerPressed { position, button });
        tick(row, 96);
        software.dispatch_event(WindowEvent::PointerReleased { position, button });
        tick(row, 480);
    };
    // empty corner of the sheet, to let the screen settle
    click(&row, (870., 20.));
    click(&row, (375., 328.));
    click(&row, (613., 386.));
    assert_eq!(asked.borrow().as_slice(), ["revoke phone"]);
    click(&row, (470., 328.));
    click(&row, (613., 386.));
    assert_eq!(asked.borrow().len(), 2);
    click(&row, (266., 328.));
    // the row changes under the open dialog: it stays
    row.online = Some(false);
    click(&row, (641., 492.));
    assert_eq!(
        asked.borrow().as_slice(),
        ["revoke phone", "remove phone", "save phone"]
    );
}

/// a name typed for a new phone arrives, also when the dialog is opened again. Slint took
/// the text of this field for a constant and the window fell over on typing
#[cfg(test)]
fn a_phone_gets_a_name(
    software: &MinimalSoftwareWindow,
    window: &AppWindow,
    frame: &mut [Rgb8Pixel],
    stride: usize,
) {
    let st = window.global::<DevicesState>();
    let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = asked.clone();
    st.on_pair_create(move |name, _, relay| log.borrow_mut().push((name.to_string(), relay)));
    st.set_is_host(true);
    // the kernel listens only to this computer: the way over the internet is taken by itself
    st.set_lan(false);
    window.set_screen(4);
    let button = slint::platform::PointerEventButton::Left;
    let press = |text: SharedString| {
        software.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        software.dispatch_event(WindowEvent::KeyReleased { text });
    };
    for (stage, name) in [(1, "phone"), (0, "tablet")] {
        st.set_pair_stage(0);
        st.set_pair_open(true);
        advance(software, frame, stride, 480);
        let before = asked.borrow().len();
        // down the dialog until the field takes what is typed
        for y in (200..420).step_by(12) {
            let position = slint::LogicalPosition::new(400.0, y as f32);
            software.dispatch_event(WindowEvent::PointerMoved { position });
            software.dispatch_event(WindowEvent::PointerPressed { position, button });
            software.dispatch_event(WindowEvent::PointerReleased { position, button });
            name.chars().for_each(|c| press(SharedString::from(c)));
            advance(software, frame, stride, 32);
            press(slint::platform::Key::Return.into());
            if asked.borrow().len() > before {
                break;
            }
        }
        assert_eq!(asked.borrow().last(), Some(&(name.to_string(), true)));
        st.set_pair_stage(stage);
        advance(software, frame, stride, 96);
        st.set_pair_open(false);
        advance(software, frame, stride, 96);
    }
    st.set_lan(true);
}

/// the first agent takes one button: its name is there already. Another one is typed in, and
/// its Save always answers: it says that a name is missing, and saves once there is one
#[cfg(test)]
fn agents_are_made(
    software: &MinimalSoftwareWindow,
    window: &AppWindow,
    frame: &mut [Rgb8Pixel],
    stride: usize,
) {
    let st = window.global::<SettingsState>();
    let asked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = asked.clone();
    st.on_agents_start(move |name| {
        log.borrow_mut()
            .push(("first".to_string(), name.to_string()));
        SharedString::default()
    });
    let log = asked.clone();
    st.on_agent_save(move |id, name, heard, _| {
        log.borrow_mut().push((id.to_string(), name.to_string()));
        app_ui::settings::agent_problem(&name, &heard)
            .unwrap_or_default()
            .into()
    });
    let log = asked.clone();
    st.on_set_agents_listen(move |on| {
        log.borrow_mut()
            .push(("listen".to_string(), on.to_string()));
    });
    let button = slint::platform::PointerEventButton::Left;
    let mut click = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        software.dispatch_event(WindowEvent::PointerMoved { position });
        software.dispatch_event(WindowEvent::PointerPressed { position, button });
        advance(software, frame, stride, 96);
        software.dispatch_event(WindowEvent::PointerReleased { position, button });
        advance(software, frame, stride, 480);
    };
    let said = |who: &str, what: &str| {
        let last = asked.borrow().last().cloned();
        assert_eq!(last, Some((who.to_string(), what.to_string())));
    };
    st.set_agents(list(vec![]));
    st.set_agents_listen(false);
    st.set_agents_note("".into());
    st.set_agents_here(true);
    window.set_screen(5);
    window.set_settings_group(0);
    click(870., 20.); // an empty corner, to let the page settle
    window.set_settings_group(7);
    click(870., 20.);
    click(410., 365.); // Turn on
    said("first", "Jarvis");

    // Home turns the microphone on and off
    st.set_agents(list(vec![AgentRow {
        id: "a".into(),
        name: "Jarvis".into(),
        ..Default::default()
    }]));
    window.set_screen(0);
    click(870., 20.);
    click(368., 570.); // By name
    said("listen", "true");
    st.set_agents_listen(true);
    click(246., 570.); // On press
    said("listen", "false");

    window.set_screen(5);
    click(870., 20.);
    let to_the_end = || {
        let position = slint::LogicalPosition::new(600., 400.);
        software.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: -5000.,
        });
    };
    to_the_end();
    click(870., 20.);
    click(420., 580.); // Add another agent
    to_the_end();
    click(870., 20.);
    click(410., 540.); // Save
    said("", "");
    // the card is still there, its Save is lower by the line that says what is wrong
    click(700., 281.);
    for c in "Friday".chars() {
        let text = SharedString::from(c);
        software.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        software.dispatch_event(WindowEvent::KeyReleased { text });
    }
    click(410., 580.);
    said("", "Friday");
}

#[cfg(test)]
fn window_cards(window: &AppWindow) -> Vec<SharedString> {
    window.get_today_cards().iter().collect()
}

/// the home screen is taken apart with the mouse: moved, refused, resized, kept, given up
#[cfg(test)]
fn move_things(
    software: &MinimalSoftwareWindow,
    window: &AppWindow,
    frame: &mut [Rgb8Pixel],
    stride: usize,
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let files =
        theme::look_change::Files::new(dir.path().join("look.json"), dir.path().join("theme.json"));
    let home = app_ui::home_glue::HomeGlue::new(window, files.clone());
    let cards = strings(&["suggest", "last_chat"]);
    window.global::<Look>().set_cards(cards.clone());
    window.set_today_cards(cards);
    window.set_screen(0);
    advance(software, frame, stride, 600);
    let grid = window.global::<HomeGrid>();
    let mut settle = || {
        home.poll(window, &window_cards(window));
        advance(software, frame, stride, 400);
    };
    let place = |name: &str| {
        let it = grid.get_items().iter().find(|i| i.name == name);
        it.map(|i| (i.x, i.y, i.w, i.h)).unwrap_or_default()
    };
    // window pixels of a cell while things are moved; the sheet starts after the rail
    let size = software.size();
    let sheet = 88.0;
    let cw = (size.width as f32 - sheet - 12.0 - 56.0 + 12.0) / 12.0;
    let ch = (size.height as f32 - 24.0 - 56.0 + 12.0) / 12.0;
    let at =
        |x: f32, y: f32| slint::LogicalPosition::new(sheet + 28.0 + x * cw, 12.0 + 4.0 + y * ch);
    let button = slint::platform::PointerEventButton::Left;
    let go = |to: slint::LogicalPosition| {
        software.dispatch_event(WindowEvent::PointerMoved { position: to });
    };
    let hold = |from: slint::LogicalPosition| {
        go(from);
        software.dispatch_event(WindowEvent::PointerPressed {
            position: from,
            button,
        });
    };
    let release = |position: slint::LogicalPosition| {
        software.dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let drag = |from: slint::LogicalPosition, to: slint::LogicalPosition| {
        hold(from);
        for k in 1..=4 {
            let t = k as f32 / 4.0;
            let (dx, dy) = ((to.x - from.x) * t, (to.y - from.y) * t);
            go(slint::LogicalPosition::new(from.x + dx, from.y + dy));
        }
        release(to);
    };

    grid.invoke_start();
    settle();
    let (x, y, w, h) = place("last_chat");
    assert_eq!((x, w), (7, 5));
    let (fx, fy) = (x as f32, y as f32);
    drag(at(fx + 1.5, fy + 0.5), at(fx + 1.5, 10.5));
    settle();
    let low = (7, 12 - h, 5, h);
    assert_eq!(place("last_chat"), low, "it stands where it was put");

    // held over the voice button, which steps aside and comes back when it moves on
    let orb = place("orb");
    let from = at(8.5, low.1 as f32 + 0.5);
    hold(from);
    let over = at(orb.0 as f32 + 2.5, orb.1 as f32 + 1.5);
    for _ in 0..2 {
        go(over);
        settle();
        assert_ne!(place("orb"), orb, "the voice button steps aside");
        let ((x, y, w, h), (ox, oy, ow, oh)) = (place("last_chat"), place("orb"));
        assert!(x >= ox + ow || ox >= x + w || y >= oy + oh || oy >= y + h);
        go(from);
        settle();
        assert_eq!((place("orb"), place("last_chat")), (orb, low), "and back");
    }
    release(from);
    settle();
    assert_eq!((place("orb"), place("last_chat")), (orb, low));

    // every side and corner of the voice button can be pulled
    let (ox, oy, ow, oh) = orb;
    let (l, t) = (ox as f32, oy as f32);
    let (r, b) = (l + ow as f32, t + oh as f32);
    let (gx, gy) = (12.0 / cw, 12.0 / ch);
    let inside = 4.0;
    let (dx, dy) = (inside / cw, inside / ch);
    let (mx, my) = ((l + r) / 2.0, (t + b) / 2.0);
    let sides = [
        ((l + dx, my), (1.0, 0.0), (ox + 1, oy, ow - 1, oh)),
        ((r - gx - dx, my), (-1.0, 0.0), (ox, oy, ow - 1, oh)),
        ((mx, t + dy), (0.0, 1.0), (ox, oy + 1, ow, oh - 1)),
        ((mx, b - gy - dy), (0.0, -1.0), (ox, oy, ow, oh - 1)),
        (
            (l + dx, t + dy),
            (1.0, 1.0),
            (ox + 1, oy + 1, ow - 1, oh - 1),
        ),
        (
            (r - gx - dx, t + dy),
            (-1.0, 1.0),
            (ox, oy + 1, ow - 1, oh - 1),
        ),
        (
            (l + dx, b - gy - dy),
            (1.0, -1.0),
            (ox + 1, oy, ow - 1, oh - 1),
        ),
        (
            (r - gx - dx, b - gy - dy),
            (-1.0, -1.0),
            (ox, oy, ow - 1, oh - 1),
        ),
    ];
    for ((x, y), (by_x, by_y), wanted) in sides {
        let from = at(x, y);
        hold(from);
        go(at(x + by_x, y + by_y));
        home.poll(window, &window_cards(window));
        assert_eq!(place("orb"), wanted, "pulled at {x}, {y}");
        go(from);
        release(from);
        settle();
        assert_eq!(place("orb"), orb, "and pulled back");
    }
    drag(
        at(r - gx - dx, b - gy - dy),
        at(r - gx - dx - 2.0, b - gy - dy - 2.0),
    );
    settle();
    assert_eq!(place("orb"), (ox, oy, ow - 2, oh - 2));
    assert!(!files.look.exists(), "nothing is written before «Done»");
    grid.invoke_done();
    settle();
    let saved = std::fs::read_to_string(&files.look)?;
    let look = theme::Look::resolve(Some(
        &theme::parse_look(&saved).map_err(anyhow::Error::msg)?,
    ));
    assert_eq!(look.home_layout, theme::HomeLayout::Free);
    assert_eq!(i32::from(look.places["orb"].w), ow - 2);
    // given up: as it was
    let before = place("orb");
    grid.invoke_start();
    settle();
    drag(
        at(ox as f32 + 1.5, oy as f32 + 1.5),
        at(ox as f32 + 2.5, oy as f32 + 2.5),
    );
    settle();
    assert_ne!(place("orb"), before);
    let text: SharedString = slint::platform::Key::Escape.into();
    software.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    software.dispatch_event(WindowEvent::KeyReleased { text });
    settle();
    assert!(!grid.get_editing());
    assert_eq!(place("orb"), before);
    assert_eq!(std::fs::read_to_string(&files.look)?, saved);
    window.global::<Look>().set_home_layout("split".into());
    Ok(())
}

/// what a person in a hurry does: the last lines before a crash say what it was
/// Returns one step; `frame` lets the window draw between two events
fn monkey<'a>(
    w: AppWindow,
    a: &'a Args,
    home: &'a app_ui::home_glue::HomeGlue,
    views: Option<&'a app_ui::blocks_view::BlockViews>,
    mut frame: impl FnMut(u64) + 'a,
) -> impl FnMut() + 'a {
    let mut state = a.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut rnd = move |max: u32| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as u32 % max.max(1)
    };
    let st = w.global::<DevicesState>();
    let weak = w.as_weak();
    st.on_pair_open_clicked(move || {
        let w = weak.unwrap();
        w.global::<DevicesState>().set_pair_stage(0);
        w.global::<DevicesState>().set_pair_open(true);
    });
    let weak = w.as_weak();
    st.on_pair_create(move |_, _, _| weak.unwrap().global::<DevicesState>().set_pair_stage(1));
    let weak = w.as_weak();
    st.on_pair_close(move || {
        let w = weak.unwrap();
        w.global::<DevicesState>().set_pair_open(false);
        w.global::<DevicesState>().set_pair_stage(0);
    });
    let button = slint::platform::PointerEventButton::Left;
    let mut i = 0;
    move || {
        i += 1;
        let mw = w.window();
        let st = w.global::<DevicesState>();
        let at = |x: u32, y: u32| slint::LogicalPosition::new(x as f32, y as f32);
        let position = at(rnd(a.width), rnd(a.height));
        let what = rnd(a.monkey_kinds);
        println!(
            "{i}: {what} at {},{} on {}",
            position.x,
            position.y,
            w.get_screen()
        );
        match what {
            0..=10 => {
                mw.dispatch_event(WindowEvent::PointerMoved { position });
                mw.dispatch_event(WindowEvent::PointerPressed { position, button });
                frame(32);
                mw.dispatch_event(WindowEvent::PointerReleased { position, button });
            }
            11..=13 => {
                let to = at(rnd(a.width), rnd(a.height));
                mw.dispatch_event(WindowEvent::PointerMoved { position });
                mw.dispatch_event(WindowEvent::PointerPressed { position, button });
                frame(32);
                mw.dispatch_event(WindowEvent::PointerMoved { position: to });
                frame(32);
                mw.dispatch_event(WindowEvent::PointerReleased {
                    position: to,
                    button,
                });
            }
            14 | 15 => mw.dispatch_event(WindowEvent::PointerScrolled {
                position,
                delta_x: 0.0,
                delta_y: rnd(400) as f32 - 200.0,
            }),
            16 => st.set_countdown(format!("0:{:02}", rnd(60)).into()),
            17 => w.set_screen(rnd(6) as i32),
            20..=23 => {
                use slint::platform::Key;
                let keys: [SharedString; 8] = [
                    "a".into(),
                    " ".into(),
                    Key::Tab.into(),
                    Key::Backtab.into(),
                    Key::Escape.into(),
                    Key::Return.into(),
                    Key::DownArrow.into(),
                    Key::Backspace.into(),
                ];
                let text = keys[rnd(8) as usize].clone();
                mw.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                mw.dispatch_event(WindowEvent::KeyReleased { text });
            }
            24 => {
                let scale_factor = [1.0, 1.25][rnd(2) as usize];
                mw.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
                mw.set_size(slint::PhysicalSize::new(a.width, a.height));
            }
            25 => mw.dispatch_event(WindowEvent::WindowActiveChanged(rnd(2) == 0)),
            26 => {
                use app_ui::i18n::Lang;
                let lang = [Lang::En, Lang::Ru][rnd(2) as usize];
                app_ui::i18n::set(lang);
                app_ui::i18n::apply(lang);
            }
            32..36 => {
                use i_slint_core::{items::ColorScheme, lengths::LogicalLength};
                let ctx = i_slint_core::window::WindowInner::from_pub(mw).context();
                match what {
                    32 => ctx
                        .set_color_scheme([ColorScheme::Dark, ColorScheme::Light][rnd(2) as usize]),
                    33 => ctx.set_accent_color(slint::Color::from_rgb_u8(rnd(256) as u8, 90, 90)),
                    34 => ctx.set_platform_default_font_size(Some(LogicalLength::new(
                        12.0 + rnd(6) as f32,
                    ))),
                    _ => ctx.set_motion_preference(
                        [
                            i_slint_core::context::MotionPreference::Reduced,
                            i_slint_core::context::MotionPreference::NoPreference,
                        ][rnd(2) as usize],
                    ),
                }
            }
            28 | 29 => {
                let t = chrono::Local::now() + chrono::Duration::minutes(i64::from(rnd(3000)));
                let bits = app_ui::blocks_view::AppBits {
                    status: format!("{}", rnd(9)),
                    ..Default::default()
                };
                views.inspect(|v| v.tick(t, &bits));
            }
            30 => {
                let pics = std::env::temp_dir().join("vynkor-ui-shot");
                let n = rnd(a.blocks.len() as u32) as usize;
                let Some(id) = a.blocks.get(n).map(|b| block_id(b)) else {
                    return;
                };
                let empty = serde_json::json!({});
                let values = sample_values(id, &pics);
                let fail = ["", "no answer"][rnd(2) as usize];
                views.inspect(|v| {
                    v.set_values(id, if rnd(3) == 0 { &empty } else { &values }, fail, false)
                });
            }
            31 => {
                let all: Vec<SharedString> = w.global::<Look>().get_cards().iter().collect();
                let some: Vec<&str> = all
                    .iter()
                    .map(|s| s.as_str())
                    .filter(|_| rnd(4) > 0)
                    .collect();
                w.set_today_cards(strings(&some));
            }
            27 => {
                let _ = appearance(&w, a.look.as_ref(), rnd(2) == 0);
            }
            18 => {
                w.set_screen(4);
                st.set_pair_stage(rnd(3) as i32);
                st.set_pair_open(rnd(2) == 0);
            }
            _ => {
                let (cut_x, cut_y) = (rnd(a.width / 3), rnd(a.height / 3));
                mw.set_size(slint::PhysicalSize::new(a.width - cut_x, a.height - cut_y));
            }
        }
        let cards: Vec<SharedString> = w.get_today_cards().iter().collect();
        home.poll(&w, &cards);
        frame(48);
    }
}

/// clicks over the right half of the first card until the shortcut field listens
#[cfg(test)]
fn find_field(
    software: &MinimalSoftwareWindow,
    window: &AppWindow,
    frame: &mut [Rgb8Pixel],
    stride: usize,
) -> bool {
    let listens = Rc::new(std::cell::Cell::new(false));
    let on = listens.clone();
    window
        .global::<SettingsState>()
        .on_hotkey_listen(move || on.set(true));
    let button = slint::platform::PointerEventButton::Left;
    for y in (100..300).step_by(20) {
        let position = slint::LogicalPosition::new(770., y as f32);
        software.dispatch_event(WindowEvent::PointerMoved { position });
        software.dispatch_event(WindowEvent::PointerPressed { position, button });
        software.dispatch_event(WindowEvent::PointerReleased { position, button });
        advance(software, frame, stride, 50);
        if listens.get() {
            return true;
        }
    }
    false
}
