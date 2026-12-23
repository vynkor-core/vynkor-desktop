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
    /// show the window as disconnected
    #[arg(long)]
    offline: bool,
    /// show a sample plugin detail on screen 2 or 3
    #[arg(long)]
    plugin_detail: bool,
    #[arg(long)]
    approval: bool,
    /// show empty lists (no devices yet)
    #[arg(long)]
    empty: bool,
    /// devices: this device is a client of another host
    #[arg(long)]
    client: bool,
    /// devices: how Vynkor Relay is doing (off, connecting, online, failed)
    #[arg(long, default_value = "online")]
    relay: String,
    /// devices: open the pairing dialog at this stage (0 form, 1 code, 2 expired)
    #[arg(long)]
    pair: Option<i32>,
    /// onboarding: the step to show (0 welcome, 1 role, 2 link, 3 AI, 4 test, 5 done, 6 basics)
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

fn sample_store(w: &AppWindow) {
    let st = w.global::<StoreState>();
    let items = [
        (
            "calendar",
            "Calendar",
            "Events, repeats and reminders from your calendars",
            "Installed 0.2.1",
            "Remove",
            "",
        ),
        (
            "email",
            "Mail",
            "Reads, sorts and drafts your email",
            "",
            "Install",
            "",
        ),
        (
            "notes",
            "Notes",
            "Quick voice notes, searchable later",
            "Installed 0.1.4",
            "Update",
            "",
        ),
        (
            "home",
            "Smart home",
            "Lights, plugs and sensors over Wi-Fi",
            "",
            "Install",
            "beta",
        ),
        (
            "translate",
            "Translator",
            "Text and speech translation on the fly",
            "",
            "Install",
            "",
        ),
        (
            "telegram",
            "Telegram bot",
            "The assistant in your Telegram",
            "",
            "Install",
            "",
        ),
    ];
    let items: Vec<StoreItemData> = items
        .iter()
        .map(|(slug, name, desc, state, action, status)| StoreItemData {
            slug: (*slug).into(),
            name: app_ui::store::plugin_copy(slug, name, desc).0.into(),
            category_id: match *slug {
                "weather" => "utility",
                "notes" => "productivity",
                "home" => "iot",
                "telegram" => "integration",
                _ => "utility",
            }
            .into(),
            summary: app_ui::store::plugin_copy(slug, name, desc).1.into(),
            version: "0.1.0".into(),
            state: state
                .replacen("Installed", &app_ui::i18n::tr("Installed"), 1)
                .into(),
            action: app_ui::i18n::tr(action).into(),
            action_kind: action.to_lowercase().into(),
            status: (*status).into(),
            ..Default::default()
        })
        .collect();
    st.set_items(ModelRc::new(VecModel::from(items)));
    st.set_categories(ModelRc::new(VecModel::from(
        [
            ("productivity", 9),
            ("iot", 7),
            ("integration", 5),
            ("media", 4),
            ("system", 2),
        ]
        .into_iter()
        .map(|(key, count)| StoreCategory {
            key: key.into(),
            label: app_ui::store::category_label(key).into(),
            count,
        })
        .collect::<Vec<_>>(),
    )));
    st.set_phase(1);
    st.set_total(27);
}

fn sample_plugins(w: &AppWindow) {
    let row = |id: &str, state: &str, kind: i32| PluginRowData {
        id: id.into(),
        name: app_ui::store::plugin_copy(id, id, "").0.into(),
        version: "0.1.2".into(),
        state: app_ui::plugins::chip_label(state).as_str().into(),
        kind,
        ..Default::default()
    };
    let rows = vec![
        row("agent", "running", 0),
        row("ai", "running", 0),
        row("database", "running", 0),
        row("weather", "lazy", 2),
        row("email", "failed: exit 1", 3),
        row("notes", "stopped", 1),
    ];
    let sections = vec![PluginSectionData {
        scope: "local".into(),
        title: app_ui::i18n::tr("This computer").into(),
        status: 1,
        message: "".into(),
        rows: ModelRc::new(VecModel::from(rows)),
    }];
    w.set_plugin_sections(ModelRc::new(VecModel::from(sections)));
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
        rows: ModelRc::default(),
    };
    let sections = w.get_plugin_sections();
    let mut v: Vec<PluginSectionData> = sections.iter().collect();
    v.push(host);
    w.set_plugin_sections(ModelRc::new(VecModel::from(v)));
}

fn sample_devices(w: &AppWindow, a: &Args) {
    let st = w.global::<DevicesState>();
    let perms = |v: [bool; 5]| ModelRc::new(VecModel::from(v.to_vec()));
    let rows = if a.empty {
        vec![]
    } else {
        vec![
            DeviceItem {
                id: "dev_7f3a91".into(),
                name: "Pixel 8".into(),
                status: "active".into(),
                preset: "owner".into(),
                grants: strings(&["view", "logs", "control", "devices"]),
                perms: perms([true, true, true, false, true]),
            },
            DeviceItem {
                id: "dev_02c4e8".into(),
                name: "Kitchen tablet".into(),
                status: "active".into(),
                preset: "user".into(),
                grants: strings(&["view", "logs", "control"]),
                perms: perms([true, true, true, false, false]),
            },
            DeviceItem {
                id: "dev_b1d077".into(),
                name: "Old phone".into(),
                status: "revoked".into(),
                preset: "guest".into(),
                grants: strings(&[]),
                perms: perms([false; 5]),
            },
        ]
    };
    st.set_rows(ModelRc::new(VecModel::from(rows)));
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
    sample_store(w);
    sample_plugins(w);
    w.global::<SettingsState>()
        .set_swatches(ModelRc::new(VecModel::from(swatches())));
    w.set_status("Tap the circle to talk".into());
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
    w.set_approval_note("Last 12 tasks on this host".into());
    w.set_approval_rows(ModelRc::new(VecModel::from(vec![
        "Awaiting approval · 14:32\nSend a message".into(),
        "Declined · 12:05\nDelete a note".into(),
        "Allowed · 09:10\nCreate a reminder".into(),
    ])));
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

/// made-up answers for a preset, as the core would send them
fn sample_values(name: &str, pics: &std::path::Path) -> serde_json::Value {
    use serde_json::json;
    match name {
        "briefing" => json!({
            "weather-summary": "Partly cloudy, 8 °C",
            "events": [{"title":"Class","at":"09:00"},{"title":"Call with Ira","at":"16:30"}],
            "tasks": [{"title":"Pick up a parcel"},{"title":"Send notes"}]
        }),
        "weather" => json!({"temp": 3.6, "feels": 0.4, "wind": 14}),
        "plans" => json!({"next": "Call with Ira", "next-in": "in 25 min", "events": [
            {"title": "Call with Ira about the trip", "at": "10:00"},
            {"title": "Dentist", "at": "14:30"},
            {"title": "Pick up the bike", "at": "18:00"}]}),
        "now-playing" => json!({"song": "Clair de Lune", "artist": "Claude Debussy",
            "state": "Playing", "cover": pics.join("cover.svg")}),
        "tasks" => json!({"total": 3, "tasks": [
            {"title": "Buy a gift for Ira", "due": "in 2 h"},
            {"title": "Pay for the internet", "due": "in 1 day"},
            {"title": "Book a table for Friday", "due": ""}]}),
        "battery" => json!({"percent": 72, "state": "discharging"}),
        "news" => json!({"articles": [
            {"title": "Night trains return to the Alps this winter", "when": "2 h ago"},
            {"title": "A new map of the ocean floor, in 3D", "when": "5 h ago"}]}),
        _ => json!({}),
    }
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
        let p = blocks::preset(name).with_context(|| format!("no preset {name}"))?;
        let spec = if p.needs_image {
            blocks::presets::spec_with_image(p, "photo.svg")
        } else {
            p.spec.to_string()
        };
        Ok(blocks::Block {
            id: name.into(),
            spec: blocks::parse_spec(&spec).map_err(anyhow::Error::msg)?,
            slint: p.slint.into(),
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
        v.set_values(n, &sample_values(n, &pics), "", false);
    }
    let rows: Vec<BlockSlot> = names
        .iter()
        .map(|id| match v.slot(id) {
            Some(s) => BlockSlot {
                id: s.id.into(),
                title: s.title.into(),
                broken: s.broken.into(),
                can_restore: true,
                factory: s.factory,
                card: s.card.into(),
            },
            None => BlockSlot::default(),
        })
        .collect();
    w.global::<Blocks>()
        .set_slots(ModelRc::new(VecModel::from(rows)));
    let presets: Vec<BlockPreset> = blocks::PRESETS
        .iter()
        .filter(|p| !p.needs_image)
        .map(|p| BlockPreset {
            name: p.name.into(),
            title: p.parsed_spec().title.into(),
            about: p.about.into(),
        })
        .collect();
    w.global::<Blocks>()
        .set_presets(ModelRc::new(VecModel::from(presets)));
    Ok(v)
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
    slint::platform::set_platform(Box::new(Offscreen(mw.clone())))
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let lang = app_ui::i18n::resolve(&a.lang, |_| None);
    app_ui::i18n::set(lang);
    let w = AppWindow::new()?;
    app_ui::i18n::apply(lang);
    wire_humanize(&w);
    appearance(&w, a.look.as_ref(), a.dark)?;
    sample(&w, a.thinking);
    if a.approval {
        w.set_approval_goal("sample#1".into());
        w.set_approval_tool(app_ui::chats::approval_label("note_create").into());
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
            "Tap the circle to talk"
        })
        .into(),
    );
    w.set_greeting(app_ui::home::greeting(19).into());
    w.set_device_name("laptop".into());
    let look = w.global::<Look>();
    let order: Vec<String> = look.get_cards().iter().map(|s| s.to_string()).collect();
    let mut cards = app_ui::home::today_cards(&order, !a.offline, true, true);
    if !a.blocks.is_empty() {
        cards = a.blocks.iter().map(|b| format!("block:{b}")).collect();
    }
    let cards: Vec<&str> = cards.iter().map(String::as_str).collect();
    w.set_today_cards(strings(&cards));
    let views = if a.blocks.is_empty() {
        None
    } else {
        Some(sample_blocks(&w, &a.blocks, a.card.as_deref())?)
    };
    w.set_last_chat_title("Weekend plan".into());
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
            // host path: welcome, role, basics, AI, test; client: welcome, role, link, done
            let (at, of, role) = match a.step {
                0 => (0, 0, ""),
                1 => (0, 0, ""),
                2 => (3, 4, "client"),
                5 => (4, 4, "client"),
                6 => (3, 5, "host"),
                3 => (4, 5, "host"),
                _ => (5, 5, "host"),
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
        w.set_plugin_detail(PluginRowData {
            id: "notes".into(),
            name: "Notes".into(),
            version: "0.2.2".into(),
            state: "Running".into(),
            description: "Save, search and organize notes for the assistant.".into(),
            permissions: "Keep its own data\nSend events to other plugins".into(),
            actions: "Find notes by tag or date.\nSave and update a note.".into(),
            ..Default::default()
        });
        w.set_plugin_detail_scope("local".into());
        w.set_plugin_metrics("Resident memory (MiB): 18.4\nWatchdog restarts: 0".into());
        w.set_plugin_logs_text("12:03:12  Registered notes\n12:05:01  Notes index loaded".into());
        w.set_plugin_logs_open(true);
    }
    if a.plugin_detail && a.screen == "3" {
        let store = w.global::<StoreState>();
        store.set_detail(StoreItemData {
            slug: "weather".into(),
            name: "Weather".into(),
            summary: "Weather now and for the week, no key needed".into(),
            description: "Get the current weather and forecast for any city with Open-Meteo."
                .into(),
            category: "Utilities".into(),
            version: "0.1.2".into(),
            category_id: "utility".into(),
            action: app_ui::i18n::tr("Install").into(),
            action_kind: "install".into(),
            ..Default::default()
        });
        store.set_versions(strings(&["0.1.2", "0.1.1", "0.1.0"]));
        store.set_tags(strings(&["Forecast", "Temperature", "Location"]));
        store.set_permissions(strings(&["Call other plugins"]));
    }
    if let Some(stage) = &a.account {
        w.set_settings_group(3);
        sample_account(&w, stage, a.error.as_deref(), a.hosted.as_deref())?;
    }
    if let Some(state) = &a.update {
        w.set_settings_group(4);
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
    if let Some(v) = &views {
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
fn store_category_responds_to_one_fast_click_when_tabs_overflow() -> Result<()> {
    let software = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(software.clone())))
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    let window = AppWindow::new()?;
    appearance(&window, None, false)?;
    sample_store(&window);
    window.set_screen(3);

    let clicked = Rc::new(std::cell::RefCell::new(Vec::new()));
    let received = clicked.clone();
    window
        .global::<StoreState>()
        .on_pick_category(move |category| {
            received.borrow_mut().push(category);
        });

    let (width, height) = (880, 690);
    software.set_size(slint::PhysicalSize::new(width, height));
    window.show()?;
    let mut frame = vec![Rgb8Pixel::default(); width as usize * height as usize];
    advance(&software, &mut frame, width as usize, 400);

    // One press and release on the Productivity tab, both within one frame.
    let position = slint::LogicalPosition::new(270.0, 202.0);
    let button = slint::platform::PointerEventButton::Left;
    software.dispatch_event(WindowEvent::PointerMoved { position });
    software.dispatch_event(WindowEvent::PointerPressed { position, button });
    software.dispatch_event(WindowEvent::PointerReleased { position, button });
    assert_eq!(clicked.borrow().as_slice(), ["productivity"]);

    // A request arriving over Store blocks the underlying controls, then
    // routes each decision to the originating channel and specific step.
    let decisions = Rc::new(std::cell::RefCell::new(Vec::new()));
    let chat = decisions.clone();
    window.on_chat_resume(move |id, allow| chat.borrow_mut().push(("chat", id, allow)));
    let voice = decisions.clone();
    window.on_voice_decision(move |id, allow| voice.borrow_mut().push(("voice", id, allow)));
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
    click(270., 202.);
    assert_eq!(clicked.borrow().len(), 1);
    click(585., 395.);
    assert_eq!(&*decisions.borrow(), &[("chat", "g#3".into(), true)]);
    window.set_approval_goal("".into());
    click(585., 395.);
    assert_eq!(decisions.borrow().len(), 1);
    advance(&software, &mut frame, width as usize, 500);
    click(465., 395.);
    assert_eq!(
        decisions.borrow().last(),
        Some(&("voice", "v#2".into(), false))
    );
    Ok(())
}
