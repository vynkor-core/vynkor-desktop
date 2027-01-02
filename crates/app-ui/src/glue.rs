//! Settings and the setup wizard on the Slint side: callbacks in, models in
//! the middle, properties out. The decisions are in `settings` and `onboarding`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use app_ui::access::AccessModel;
use app_ui::account::{self as account_view, AccountModel, AccountOp, AccountView, UsageView};
use app_ui::automations::AutomationsModel;
use app_ui::keys::{self, Held, Pressed};
use app_ui::link;
use app_ui::memory::MemoryModel;
use app_ui::onboarding::{self, AiForm, OnboardingModel, Preset, Role};
use app_ui::settings::{self, Op, SettingsModel, ThemeView};
use app_ui::spending::SpendingModel;
use ipc_local::{Event, Request, Response};
use serde_json::json;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{
    AccessGroup, AccessLog, AccessRow, AccountState, AgentRow, AppWindow, Device, MemoryRow,
    OnboardingState, RuleRow, SettingsState, SpendingLine, UsageBarData, UsageRowData, UsageTotal,
};

/// settings are re-read this often while the screen is open
const REFRESH: Duration = Duration::from_secs(5);
const REFRESH_KEYS: Duration = Duration::from_secs(1);
/// the name of the recognition server's key in the secrets vault
const STT_KEY: &str = "voice_stt_key";
/// the app's own update is asked about this often, and on the About page
const UPDATE_REFRESH: Duration = Duration::from_secs(20);
const UPDATE_REFRESH_OPEN: Duration = Duration::from_secs(1);
/// the account is asked this often while waiting for the browser sign-in
const LINKING_REFRESH: Duration = Duration::from_secs(2);
/// and this often otherwise while Settings or the wizard is open (it asks the server)
const ACCOUNT_REFRESH: Duration = Duration::from_secs(30);
const ACCESS_REFRESH: Duration = Duration::from_secs(10);
const SPENDING_REFRESH: Duration = Duration::from_secs(30);

pub struct SetupGlue {
    settings: RefCell<SettingsModel>,
    onb: RefCell<OnboardingModel>,
    theme: RefCell<ThemeView>,
    seed_error: RefCell<String>,
    /// why the last keys pressed cannot be a shortcut
    hotkey_refused: RefCell<String>,
    /// the saved shortcut and the language as the lists on screen were made for
    hotkey_shown: RefCell<Option<String>>,
    languages: RefCell<(Vec<String>, app_ui::i18n::Lang)>,
    /// the wizard: the language picked, a code of [`settings::speech_languages`]
    wizard_language: RefCell<String>,
    theme_path: PathBuf,
    handle: tokio::runtime::Handle,
    socket: PathBuf,
    tx: mpsc::Sender<(Op, Response)>,
    rx: mpsc::Receiver<(Op, Response)>,
    last_fetch: Cell<Option<Instant>>,
    update_fetch: Cell<Option<Instant>>,
    swatches_set: Cell<bool>,
    account: RefCell<AccountModel>,
    /// what the card shows now; the models are only replaced when it changes
    account_shown: RefCell<Option<AccountView>>,
    account_rendered: Cell<Option<(i64, app_ui::i18n::Lang)>>,
    account_fetch: Cell<Option<Instant>>,
    usage_fetch: Cell<Option<Instant>>,
    usage_shown: RefCell<Option<UsageView>>,
    access: RefCell<AccessModel>,
    rules: RefCell<AutomationsModel>,
    rules_shown: RefCell<Option<(app_ui::i18n::Lang, Vec<app_ui::automations::Rule>)>>,
    rules_fetch: Cell<Option<Instant>>,
    memory: RefCell<MemoryModel>,
    memory_shown: RefCell<Option<(app_ui::i18n::Lang, Vec<app_ui::memory::Fact>)>>,
    memory_fetch: Cell<Option<Instant>>,
    spending: RefCell<SpendingModel>,
    spending_shown: RefCell<Option<app_ui::spending::Shown>>,
    spending_fetch: Cell<Option<Instant>>,
    access_shown: RefCell<Option<(app_ui::i18n::Lang, Vec<app_ui::access::Group>)>>,
    access_fetch: Cell<Option<Instant>>,
    agents_shown: RefCell<Option<Vec<settings::Agent>>>,
}

fn preset(i: i32) -> Preset {
    match i {
        0 => Preset::OpenAi,
        1 => Preset::OpenRouter,
        _ => Preset::Custom,
    }
}

/// saves the window's language and switches to it
fn set_ui_language(w: &AppWindow, choice: &str) {
    let path = app_ui::i18n::pref_path();
    if let Err(e) = app_ui::i18n::write_pref(&path, choice) {
        tracing::warn!(%e, "language not saved");
    }
    let pref = app_ui::i18n::read_pref(&path);
    app_ui::i18n::apply(app_ui::i18n::resolve(&pref, |k| std::env::var(k).ok()));
    w.global::<SettingsState>().set_ui_language(pref.into());
}

fn rule_row(r: &app_ui::automations::Rule) -> RuleRow {
    RuleRow {
        id: r.id.as_str().into(),
        name: r.name.as_str().into(),
        on: r.on,
        when: r.when.as_str().into(),
        does: r.does.as_str().into(),
        state: r.state.as_str().into(),
        alert: r.alert,
        event: r.event.as_str().into(),
        approval_key: r.approval_key.as_str().into(),
        details: r.details.as_str().into(),
        allowed: r.allowed.as_str().into(),
        open: r.open,
        fires: r.fires.join("\n").into(),
    }
}

impl SetupGlue {
    pub fn new(
        window: &AppWindow,
        handle: tokio::runtime::Handle,
        socket: PathBuf,
    ) -> Rc<SetupGlue> {
        let (tx, rx) = mpsc::channel();
        let theme_path = theme::config_theme_path();
        let glue = Rc::new(SetupGlue {
            settings: RefCell::default(),
            onb: RefCell::default(),
            theme: RefCell::new(settings::read_theme(&theme_path)),
            seed_error: RefCell::default(),
            hotkey_refused: RefCell::default(),
            hotkey_shown: RefCell::new(None),
            languages: RefCell::new((Vec::new(), app_ui::i18n::current())),
            wizard_language: RefCell::new(settings::system_language(|k| std::env::var(k).ok())),
            theme_path,
            handle,
            socket,
            tx,
            rx,
            last_fetch: Cell::new(None),
            update_fetch: Cell::new(None),
            swatches_set: Cell::new(false),
            account: RefCell::default(),
            account_shown: RefCell::new(None),
            account_rendered: Cell::new(None),
            account_fetch: Cell::new(None),
            usage_fetch: Cell::new(None),
            usage_shown: RefCell::new(None),
            access: RefCell::default(),
            rules: RefCell::default(),
            rules_shown: RefCell::new(None),
            rules_fetch: Cell::new(None),
            memory: RefCell::default(),
            memory_shown: RefCell::new(None),
            memory_fetch: Cell::new(None),
            spending: RefCell::default(),
            spending_shown: RefCell::new(None),
            spending_fetch: Cell::new(None),
            access_shown: RefCell::new(None),
            access_fetch: Cell::new(None),
            agents_shown: RefCell::new(None),
        });
        glue.wire_settings(window);
        glue.wire_onboarding(window);
        glue.wire_account(window);
        glue.wire_access(window);
        glue.wire_memory(window);
        glue.wire_rules(window);
        glue.wire_spending(window);
        glue.wire_agents(window);
        glue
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

    fn fetch(&self) {
        self.last_fetch.set(Some(Instant::now()));
        self.send(Op::SettingsGet, Request::SettingsGet);
    }

    fn set(self: &Rc<Self>, patch: serde_json::Value) {
        self.send(Op::SettingsSet, settings::SettingsModel::set_request(patch));
    }

    /// None: the default keys, empty: no shortcut
    fn set_hotkey(self: &Rc<Self>, trigger: Option<&str>) {
        self.hotkey_refused.borrow_mut().clear();
        self.set(json!({"hotkey": {"trigger": trigger}}));
    }

    fn write_theme(&self, seed: Option<&str>, mode: Option<&str>) {
        match settings::write_theme(&self.theme_path, seed, mode) {
            Ok(()) => self.seed_error.borrow_mut().clear(),
            Err(e) => *self.seed_error.borrow_mut() = e.to_string(),
        }
        *self.theme.borrow_mut() = settings::read_theme(&self.theme_path);
    }

    fn wire_settings(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<SettingsState>();
        let weak = window.as_weak();
        st.on_set_ui_language(move |l| {
            if let Some(w) = weak.upgrade() {
                set_ui_language(&w, &l);
            }
        });
        let g = self.clone();
        st.on_set_role(move |r| g.set(json!({ "role": r.as_str() })));
        let g = self.clone();
        st.on_hotkey_listen(move || g.hotkey_refused.borrow_mut().clear());
        let g = self.clone();
        st.on_hotkey_press(move |text, control, alt, shift, meta| {
            // Slint swaps these two on a Mac, so that ⌘ is `control` everywhere
            let (ctrl, sup) = if cfg!(target_os = "macos") {
                (meta, control)
            } else {
                (control, meta)
            };
            let held = Held {
                ctrl,
                alt,
                shift,
                sup,
            };
            match keys::pressed(&text, held) {
                Pressed::More => false,
                Pressed::Refused(why) => {
                    *g.hotkey_refused.borrow_mut() = why;
                    false
                }
                Pressed::Done(trigger) => {
                    g.set_hotkey(Some(&trigger));
                    true
                }
            }
        });
        let g = self.clone();
        st.on_hotkey_clear(move || g.set_hotkey(Some("")));
        let g = self.clone();
        st.on_hotkey_default(move || g.set_hotkey(None));
        st.on_key_name(|t| keys::key_name(&t).unwrap_or_default().into());
        let g = self.clone();
        st.on_set_stt_provider(move |p| g.set(json!({"voice": {"stt": {"provider": p.as_str()}}})));
        let g = self.clone();
        st.on_set_tts_provider(move |p| g.set(json!({"voice": {"tts": {"provider": p.as_str()}}})));
        let g = self.clone();
        st.on_set_tts_server(move |u| g.set(json!({"voice": {"tts": {"base_url": u.trim()}}})));
        let g = self.clone();
        st.on_set_stt_server(move |u| g.set(json!({"voice": {"stt": {"base_url": u.trim()}}})));
        let g = self.clone();
        st.on_set_stt_key(move |key| {
            let key = key.trim();
            if !key.is_empty() {
                g.send(
                    Op::SttKey,
                    Request::SecretSet {
                        name: STT_KEY.into(),
                        value: key.into(),
                    },
                );
            }
        });
        let g = self.clone();
        st.on_set_language(move |i| {
            if let Some(code) = g.languages.borrow().0.get(i as usize) {
                g.set(json!({"voice": {"stt": {"language": code}}}));
            }
        });
        let g = self.clone();
        st.on_set_auto_stop(move |on| g.set(json!({"voice": {"auto_stop": on}})));
        let g = self.clone();
        st.on_set_conversation(move |on| g.set(json!({"voice": {"conversation": on}})));
        let g = self.clone();
        st.on_apply_seed(move |s| match settings::validate_seed(&s) {
            Ok(seed) => g.write_theme(Some(&seed), None),
            Err(e) => *g.seed_error.borrow_mut() = e,
        });
        let g = self.clone();
        st.on_set_mode(move |m| g.write_theme(None, Some(m.as_str())));
        let g = self.clone();
        st.on_restart(move || g.send(Op::Restart, Request::Restart));
        let g = self.clone();
        st.on_update_check(move || g.send(Op::Update, Request::UpdateCheck));
        let g = self.clone();
        st.on_update_install(move || g.send(Op::Update, Request::UpdateInstall));
        let g = self.clone();
        st.on_update_set_auto(move |on| g.send(Op::Update, Request::UpdateAuto { on }));
        // the look: written to look.json, which the window follows
        let look = theme::config_look_path;
        st.on_look_set(move |k, v| {
            if let Err(e) = theme::look_edit::set(&look(), &k, &v) {
                tracing::warn!(%e, "look not changed");
            }
        });
        st.on_look_preset(move |p| {
            if let Err(e) = theme::look_edit::preset(&look(), &p) {
                tracing::warn!(%e, "look preset not applied");
            }
        });
        let g = self.clone();
        st.on_look_reset(move || {
            if let Err(e) = theme::look_edit::reset(&look()) {
                tracing::warn!(%e, "look not reset");
            }
            *g.seed_error.borrow_mut() = match settings::reset_theme(&g.theme_path) {
                Ok(()) => String::new(),
                Err(e) => e.to_string(),
            };
            *g.theme.borrow_mut() = settings::read_theme(&g.theme_path);
        });
    }

    fn wire_onboarding(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<OnboardingState>();
        st.on_preset_url(|i| preset(i).base_url().into());
        st.on_preset_model(|i| preset(i).default_model().into());
        let names = settings::speech_languages("").into_iter().skip(1);
        let names: Vec<SharedString> = names.map(|l| l.1.into()).collect();
        st.set_languages(ModelRc::new(VecModel::from(names)));
        let (g, weak) = (self.clone(), window.as_weak());
        st.on_pick_language(move |i| {
            let Some((code, _)) = settings::speech_languages("")
                .into_iter()
                .nth(i as usize + 1)
            else {
                return;
            };
            // the window speaks two of them; for the others it stays as it is
            if let (Some(w), "ru" | "en") = (weak.upgrade(), code.as_str()) {
                set_ui_language(&w, &code);
            }
            *g.wizard_language.borrow_mut() = code;
        });
        let g = self.clone();
        st.on_language_done(move || {
            let req = g
                .onb
                .borrow_mut()
                .choose_language(&g.wizard_language.borrow());
            g.send(Op::ChooseLanguage, req);
        });
        let g = self.clone();
        st.on_prefs_done(move || {
            let req = g.onb.borrow_mut().prefs_done();
            g.send(Op::PrefsDone, req);
        });
        let g = self.clone();
        st.on_later(move || g.onb.borrow_mut().later());
        let g = self.clone();
        st.on_back(move || g.onb.borrow_mut().back());
        let g = self.clone();
        st.on_choose_role(move |r| {
            let Some(role) = Role::parse(r.as_str()) else {
                return;
            };
            let req = g.onb.borrow_mut().choose_role(role);
            g.send(Op::ChooseRole(r.to_string()), req);
        });
        let g = self.clone();
        st.on_join(move |link| {
            g.onb.borrow_mut().start();
            // the link is a secret: it goes to the app and nowhere else
            g.send(
                Op::Join,
                Request::Join {
                    link: link.trim().to_string(),
                    name: "this computer".into(),
                },
            );
        });
        let g = self.clone();
        st.on_probe_ollama(move |url| {
            g.send(
                Op::ProbeOllama,
                Request::AiProbe {
                    kind: "ollama".into(),
                    base_url: url.trim().to_string(),
                },
            );
        });
        let g = self.clone();
        st.on_apply_ai(move |local, p, url, key, model| {
            let form = AiForm {
                local,
                preset: preset(p),
                base_url: url.to_string(),
                model: model.to_string(),
                key: key.to_string(),
            };
            match onboarding::ai_request(&form) {
                Ok(req) => {
                    g.onb.borrow_mut().start();
                    g.send(Op::ApplyAi, req);
                }
                Err(e) => g.onb.borrow_mut().error = e,
            }
        });
        let g = self.clone();
        st.on_install_basics(move || {
            let req = g.onb.borrow_mut().install_basics();
            g.send(Op::Basics, req);
        });
        let g = self.clone();
        st.on_skip_basics(move || {
            let (op, req) = g.onb.borrow_mut().skip_basics();
            g.send(op, req);
        });
        let g = self.clone();
        st.on_skip_ai(move || {
            let req = g.onb.borrow_mut().skip_ai();
            g.send(Op::Finish, req);
        });
        let g = self.clone();
        st.on_test_ai(move || {
            {
                let mut m = g.onb.borrow_mut();
                m.test_result = None;
                m.start();
            }
            g.send(Op::TestAi, Request::AiTest);
        });
        let g = self.clone();
        st.on_finish(move || {
            let req = g.onb.borrow_mut().finish();
            g.send(Op::Finish, req);
        });
        let g = self.clone();
        st.on_restart(move || g.send(Op::Restart, Request::Restart));
    }

    fn wire_access(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<SettingsState>();
        let g = self.clone();
        st.on_access_toggle(move |id| g.access.borrow_mut().toggle(&id));
        let g = self.clone();
        st.on_access_set(move |name, mode| {
            let modes = g.access.borrow().modes(None, &name, mode);
            if let Some(modes) = modes {
                g.send(Op::Access, Request::AccessSet { modes });
            }
        });
        let g = self.clone();
        st.on_access_set_group(move |id, mode| {
            let modes = g.access.borrow().modes(Some(&id), "", mode);
            if let Some(modes) = modes {
                g.send(Op::Access, Request::AccessSet { modes });
            }
        });
        let g = self.clone();
        st.on_access_reset(move || g.send(Op::Access, Request::AccessReset));
    }

    fn wire_memory(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<SettingsState>();
        let owner = |name, about, remember| Request::OwnerSet {
            name,
            about,
            remember,
        };
        let g = self.clone();
        st.on_owner_name_save(move |t| g.send(Op::Memory, owner(Some(t.into()), None, None)));
        let g = self.clone();
        st.on_owner_about_save(move |t| g.send(Op::Memory, owner(None, Some(t.into()), None)));
        let g = self.clone();
        st.on_set_memory_learn(move |on| g.send(Op::Memory, owner(None, None, Some(on))));
        let g = self.clone();
        st.on_memory_add(move |t| g.send(Op::Memory, Request::MemoryAdd { text: t.into() }));
        let g = self.clone();
        st.on_memory_edit(move |id, text| {
            g.send(
                Op::Memory,
                Request::MemoryEdit {
                    id: id.into(),
                    text: text.into(),
                },
            )
        });
        let g = self.clone();
        st.on_memory_remove(move |id| g.send(Op::Memory, Request::MemoryRemove { id: id.into() }));
        let g = self.clone();
        st.on_memory_clear(move || g.send(Op::Memory, Request::MemoryClear));
        let g = self.clone();
        st.on_memory_search(move |q| g.memory.borrow_mut().query = q.into());
    }

    fn wire_rules(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<SettingsState>();
        let g = self.clone();
        st.on_rule_enable(move |id, enabled| {
            g.send(
                Op::Automations,
                Request::AutomationEnable {
                    id: id.into(),
                    enabled,
                },
            )
        });
        let g = self.clone();
        st.on_rule_remove(move |id| {
            g.send(Op::Automations, Request::AutomationRemove { id: id.into() })
        });
        let g = self.clone();
        st.on_rule_allow(move |event| {
            g.send(
                Op::Automations,
                Request::AutomationEventAllow {
                    event: event.into(),
                },
            )
        });
        let g = self.clone();
        st.on_rule_approve(move |id, key| {
            g.send(
                Op::Automations,
                Request::AutomationApprove {
                    id: id.into(),
                    key: key.into(),
                },
            )
        });
        let g = self.clone();
        st.on_rule_disapprove(move |id| {
            g.send(
                Op::Automations,
                Request::AutomationDisapprove { id: id.into() },
            )
        });
        let g = self.clone();
        st.on_rule_press(move |id| {
            let opened = g.rules.borrow_mut().press(&id);
            if let Some(id) = opened {
                g.send(Op::Automations, Request::AutomationHistory { id });
            }
        });
    }

    fn render_rules(&self, w: &AppWindow) {
        let st = w.global::<SettingsState>();
        let m = self.rules.borrow();
        st.set_rules_loaded(m.loaded());
        st.set_rules_missing(m.missing);
        st.set_rules_error(m.error.as_str().into());
        let next = (
            app_ui::i18n::current(),
            m.rules(chrono::Utc::now().timestamp_millis()),
        );
        if self.rules_shown.borrow().as_ref() == Some(&next) {
            return;
        }
        let rows: Vec<RuleRow> = next.1.iter().map(rule_row).collect();
        st.set_rules(ModelRc::new(VecModel::from(rows)));
        *self.rules_shown.borrow_mut() = Some(next);
    }

    fn wire_spending(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<SettingsState>();
        let g = self.clone();
        st.on_spending_pick(move |i| g.spending.borrow_mut().period = i.max(0) as usize);
    }

    fn render_spending(&self, w: &AppWindow) {
        let st = w.global::<SettingsState>();
        let m = self.spending.borrow();
        st.set_spending_error(m.error.as_str().into());
        st.set_spending_period(m.period as i32);
        let next = m.shown();
        st.set_spending_loaded(next.is_some());
        if *self.spending_shown.borrow() == next {
            return;
        }
        if let Some(s) = &next {
            let lines = |l: &[app_ui::spending::Line]| {
                let l: Vec<SpendingLine> = l
                    .iter()
                    .map(|l| SpendingLine {
                        label: l.label.as_str().into(),
                        value: l.value.as_str().into(),
                        part: l.part,
                    })
                    .collect();
                ModelRc::new(VecModel::from(l))
            };
            let totals: Vec<SharedString> = s.totals.iter().map(SharedString::from).collect();
            st.set_spending_totals(ModelRc::new(VecModel::from(totals)));
            st.set_spending_summary(s.summary.as_str().into());
            st.set_spending_unpriced(s.unpriced as i32);
            st.set_spending_purposes(lines(&s.purposes));
            st.set_spending_goals(lines(&s.goals));
        }
        *self.spending_shown.borrow_mut() = next;
    }

    fn render_memory(&self, w: &AppWindow) {
        let st = w.global::<SettingsState>();
        let m = self.memory.borrow();
        st.set_memory_loaded(m.loaded());
        st.set_memory_error(m.error.as_str().into());
        st.set_memory_total(m.total() as i32);
        st.set_memory_learn(m.remember());
        // an unchanged text must not disturb what is being typed
        if st.get_owner_name().as_str() != m.name() {
            st.set_owner_name(m.name().into());
        }
        if st.get_owner_about().as_str() != m.about() {
            st.set_owner_about(m.about().into());
        }
        let next = (
            app_ui::i18n::current(),
            m.facts(chrono::Utc::now().timestamp_millis()),
        );
        if self.memory_shown.borrow().as_ref() == Some(&next) {
            return;
        }
        let rows: Vec<MemoryRow> = next
            .1
            .iter()
            .map(|f| MemoryRow {
                id: f.id.as_str().into(),
                text: f.text.as_str().into(),
                from: f.from.as_str().into(),
                chat: f.chat.as_str().into(),
            })
            .collect();
        st.set_memory_facts(ModelRc::new(VecModel::from(rows)));
        *self.memory_shown.borrow_mut() = Some(next);
    }

    fn wire_agents(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<SettingsState>();
        let g = self.clone();
        st.on_set_agents_listen(move |on| {
            let patch = g.settings.borrow().listen_for_names(on);
            g.set(patch);
        });
        let g = self.clone();
        st.on_agents_start(move |name| {
            if let Some(problem) = settings::agent_problem(&name, "") {
                return problem.into();
            }
            let id = format!("a{}", chrono::Utc::now().timestamp_millis());
            let patch = g.settings.borrow().first_agent(&id, &name);
            g.set(patch);
            SharedString::default()
        });
        let g = self.clone();
        st.on_agent_save(move |id, name, heard, character| {
            if let Some(problem) = settings::agent_problem(&name, &heard) {
                return problem.into();
            }
            let id = if id.is_empty() {
                format!("a{}", chrono::Utc::now().timestamp_millis())
            } else {
                id.to_string()
            };
            let patch = g
                .settings
                .borrow()
                .save_agent(&id, &name, &heard, &character);
            g.set(patch);
            SharedString::default()
        });
        let g = self.clone();
        st.on_agent_remove(move |id| {
            let patch = g.settings.borrow().remove_agent(&id);
            g.set(patch);
        });
        let g = self.clone();
        st.on_set_reflex_mode(move |m| {
            let mode = ["off", "shadow", "on"][m.clamp(0, 2) as usize];
            g.set(json!({"reflex": {"mode": mode}}));
        });
        let g = self.clone();
        st.on_reflex_fetch(move || {
            let req = g.settings.borrow_mut().reflex_fetch();
            g.send(Op::ReflexFetch, req);
        });
        let g = self.clone();
        st.on_set_reflex_sure(move |s| {
            // an f32 of 0.9 is 0.8999999 as an f64
            let sure = (f64::from(s) * 100.0).round() / 100.0;
            g.set(json!({"reflex": {"sure": sure}}));
        });
        let g = self.clone();
        st.on_set_reflex_idle(move |m| g.set(json!({"reflex": {"idle_min": m}})));
    }

    fn render_agents(&self, st: &SettingsState, s: &SettingsModel) {
        st.set_agents_listen(s.flag(&["assistants", "listen"]));
        st.set_agents_here(s.role() == "host");
        st.set_agents_first_name(s.first_name().into());
        let note = s.names_note();
        st.set_agents_note(note.text.into());
        st.set_agents_alert(note.alert);
        st.set_agents_need_plugin(note.need_plugin);
        // a new model drops what is being typed, so only when it differs
        let agents = s.agents();
        if self.agents_shown.borrow().as_ref() != Some(&agents) {
            let rows: Vec<AgentRow> = agents
                .iter()
                .map(|a| AgentRow {
                    id: a.id.as_str().into(),
                    name: a.name.as_str().into(),
                    heard: a.heard.as_str().into(),
                    character: a.character.as_str().into(),
                })
                .collect();
            st.set_agents(ModelRc::new(VecModel::from(rows)));
            *self.agents_shown.borrow_mut() = Some(agents);
        }
    }

    fn render_reflex(&self, st: &SettingsState, s: &SettingsModel) {
        let reflex = s.reflex();
        st.set_reflex_here(s.role() == "host");
        let files = s.reflex_files();
        st.set_reflex_files(files.state.into());
        st.set_reflex_percent(files.percent);
        st.set_reflex_done(files.done);
        st.set_reflex_total(files.total);
        st.set_reflex_files_error(files.error.into());
        if let Some(r) = reflex {
            st.set_reflex_mode(r.mode);
            st.set_reflex_sure(r.sure as f32);
            st.set_reflex_idle(r.idle);
            st.set_reflex_status(r.status.into());
            st.set_reflex_counts(r.counts.into());
            st.set_reflex_error(r.error.into());
        }
    }

    fn render_access(&self, w: &AppWindow) {
        let st = w.global::<SettingsState>();
        let m = self.access.borrow();
        st.set_access_here(m.here());
        st.set_access_loaded(m.loaded());
        let next = (app_ui::i18n::current(), m.groups());
        if self.access_shown.borrow().as_ref() == Some(&next) {
            return;
        }
        let groups: Vec<AccessGroup> = next
            .1
            .iter()
            .map(|g| AccessGroup {
                id: g.id.as_str().into(),
                name: g.name.as_str().into(),
                summary: g.summary.as_str().into(),
                open: g.open,
                mode: g.mode,
                rows: ModelRc::new(VecModel::from(
                    g.rows
                        .iter()
                        .map(|r| AccessRow {
                            name: r.name.as_str().into(),
                            label: r.label.as_str().into(),
                            mode: r.mode,
                            critical: r.critical,
                        })
                        .collect::<Vec<_>>(),
                )),
            })
            .collect();
        st.set_access_groups(ModelRc::new(VecModel::from(groups)));
        *self.access_shown.borrow_mut() = Some(next);
    }

    fn show_access_log(&self, w: &AppWindow, resp: &Response) {
        let st = w.global::<SettingsState>();
        let Response::History { data, .. } = resp else {
            st.set_access_log_note(app_ui::i18n::tr("Approval history unavailable").into());
            return;
        };
        let now = chrono::Local::now().timestamp();
        let rows: Vec<AccessLog> = data["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                let (what, how, bad) = app_ui::access::log_row(r, now);
                AccessLog {
                    what: what.into(),
                    how: how.into(),
                    bad,
                }
            })
            .collect();
        st.set_access_log_note(if rows.is_empty() {
            app_ui::i18n::tr("The assistant has not asked for anything lately.").into()
        } else {
            SharedString::default()
        });
        st.set_access_log(ModelRc::new(VecModel::from(rows)));
    }

    fn account_send(&self, op: AccountOp, req: Request) {
        let req = self.account.borrow_mut().request(req);
        self.send(Op::Account(op), req);
    }

    fn account_fetch(&self) {
        self.account_fetch.set(Some(Instant::now()));
        self.send(Op::Account(AccountOp::Show), Request::AccountGet);
    }

    fn wire_account(self: &Rc<Self>, window: &AppWindow) {
        let st = window.global::<AccountState>();
        let g = self.clone();
        st.on_connect_hosted(move |link| {
            let mut account = g.account.borrow_mut();
            if account.connecting || link.trim().is_empty() {
                return;
            }
            account.connecting = true;
            account.connection_error.clear();
            g.send(
                Op::Account(AccountOp::Connect),
                Request::Join {
                    link: link.trim().into(),
                    name: "this computer".into(),
                },
            );
        });
        let g = self.clone();
        st.on_sign_in(move || g.account_send(AccountOp::Show, Request::AccountSignIn));
        let g = self.clone();
        st.on_cancel(move || g.account_send(AccountOp::Show, Request::AccountCancel));
        let g = self.clone();
        st.on_sign_out(move || g.account_send(AccountOp::Show, Request::AccountSignOut));
        let g = self.clone();
        st.on_open_site(move |section| {
            g.account_send(
                AccountOp::Open,
                Request::AccountOpen {
                    section: section.to_string(),
                },
            )
        });
        let g = self.clone();
        st.on_use_ai(move || {
            // in the wizard this is its AI step: the same answer handling as a
            // cloud key (restart, then the test)
            if g.onb.borrow().open {
                g.onb.borrow_mut().start();
                g.send(Op::ApplyAi, Request::AccountUseAi { wizard: true });
            } else {
                g.account_send(AccountOp::UseAi, Request::AccountUseAi { wizard: false });
            }
        });
    }

    pub fn apply_event(&self, ev: &Event) {
        self.settings.borrow_mut().apply_event(ev);
        self.onb.borrow_mut().apply_event(ev);
    }

    /// the name the microphone waits for now
    pub fn waits_for(&self) -> Option<String> {
        self.settings.borrow().waits_for()
    }

    /// answers in, properties out; `screen` is the one on show
    pub fn poll(self: &Rc<Self>, w: &AppWindow, screen: i32) {
        while let Ok((op, resp)) = self.rx.try_recv() {
            if let Op::Account(a) = op {
                self.account.borrow_mut().apply(a, &resp);
                self.account_rendered.set(None);
                if a == AccountOp::UseAi && matches!(resp, Response::Ok { .. }) {
                    // the AI plugin reads its key when the kernel starts: the banner
                    self.fetch();
                }
                continue;
            }
            if op == Op::Automations {
                self.rules.borrow_mut().apply(&resp);
                continue;
            }
            if op == Op::Memory {
                self.memory.borrow_mut().apply(&resp);
                continue;
            }
            if op == Op::Spending {
                self.spending.borrow_mut().apply(&resp);
                continue;
            }
            if op == Op::AccessLog {
                self.show_access_log(w, &resp);
                continue;
            }
            if let (Op::Access, Response::Access { data }) = (&op, &resp) {
                self.access.borrow_mut().apply(data.clone());
            }
            self.settings.borrow_mut().apply_response(&op, &resp);
            let follow = self.onb.borrow_mut().apply_response(&op, &resp);
            if let Some((next, req)) = follow {
                self.send(next, req);
            }
            if op == Op::SttKey && matches!(resp, Response::Ok { .. }) {
                self.set(json!({"voice": {"stt": {"key_secret": STT_KEY}}}));
            }
            if matches!(op, Op::SettingsSet | Op::ReflexFetch)
                && matches!(resp, Response::Ok { .. })
            {
                self.fetch();
            }
        }
        let every = if screen == 5 && w.get_settings_group() == 0 {
            UPDATE_REFRESH_OPEN
        } else {
            UPDATE_REFRESH
        };
        if self.update_fetch.get().is_none_or(|t| t.elapsed() >= every) {
            self.update_fetch.set(Some(Instant::now()));
            self.send(Op::Update, Request::UpdateGet);
        }
        let menu = w.global::<Device>().get_menu_open();
        let wizard = self.onb.borrow().open;
        // a new shortcut shows how it went right away
        let every = if wizard || (screen == 5 && [4, 7, 8].contains(&w.get_settings_group())) {
            REFRESH_KEYS
        } else {
            REFRESH
        };
        let due = self.last_fetch.get().is_none_or(|t| t.elapsed() >= every);
        // Home shows whether the microphone waits for a name
        if (screen == 0 || screen == 5 || menu || wizard) && due {
            *self.theme.borrow_mut() = settings::read_theme(&self.theme_path);
            self.fetch();
        }
        let every = if self.account.borrow().linking() {
            LINKING_REFRESH
        } else {
            ACCOUNT_REFRESH
        };
        let account_due = self
            .account_fetch
            .get()
            .is_none_or(|t| t.elapsed() >= every);
        let wizard_ai = wizard
            && matches!(
                self.onb.borrow().step,
                onboarding::Step::Pick | onboarding::Step::Ai
            );
        if (screen == 4 || screen == 5 || menu || wizard_ai || self.account.borrow().linking())
            && account_due
            && !self.account.borrow().busy
        {
            self.account_fetch();
        }
        // the usage asks the server more: only on Settings, once signed in
        let signed_in = self.account.borrow().stage() == account_view::Stage::In;
        let usage_due = self
            .usage_fetch
            .get()
            .is_none_or(|t| t.elapsed() >= ACCOUNT_REFRESH);
        if screen == 5 && signed_in && usage_due {
            self.usage_fetch.set(Some(Instant::now()));
            self.send(Op::Account(AccountOp::Usage), account_view::usage_request());
        }
        if !signed_in {
            self.usage_fetch.set(None);
        }
        if screen == 5 && w.get_settings_group() == 6 {
            let due = self
                .access_fetch
                .get()
                .is_none_or(|t| t.elapsed() >= ACCESS_REFRESH);
            if due {
                self.access_fetch.set(Some(Instant::now()));
                self.send(Op::Access, Request::AccessGet);
                self.send(Op::AccessLog, Request::ApprovalHistory);
            }
            self.render_access(w);
        } else {
            self.access_fetch.set(None);
        }
        if screen == 5 && w.get_settings_group() == 13 {
            let due = self
                .rules_fetch
                .get()
                .is_none_or(|t| t.elapsed() >= ACCESS_REFRESH);
            if due {
                self.rules_fetch.set(Some(Instant::now()));
                let open = self.rules.borrow().opened().map(str::to_string);
                self.send(
                    Op::Automations,
                    match open {
                        Some(id) => Request::AutomationHistory { id },
                        None => Request::AutomationsGet,
                    },
                );
            }
            self.render_rules(w);
        } else {
            self.rules_fetch.set(None);
        }
        if screen == 5 && w.get_settings_group() == 10 {
            let due = self
                .memory_fetch
                .get()
                .is_none_or(|t| t.elapsed() >= ACCESS_REFRESH);
            if due {
                self.memory_fetch.set(Some(Instant::now()));
                self.send(Op::Memory, Request::MemoryGet);
            }
            self.render_memory(w);
        } else {
            self.memory_fetch.set(None);
        }
        if screen == 5 && w.get_settings_group() == 12 {
            let due = self
                .spending_fetch
                .get()
                .is_none_or(|t| t.elapsed() >= SPENDING_REFRESH);
            if due {
                self.spending_fetch.set(Some(Instant::now()));
                self.send(Op::Spending, Request::SpendingGet);
            }
            self.render_spending(w);
        } else {
            self.spending_fetch.set(None);
        }
        self.render(w);
        self.render_account(w);
    }

    fn render_voice(&self, st: &SettingsState, s: &SettingsModel) {
        let strings = |v: Vec<String>| {
            let v: Vec<SharedString> = v.into_iter().map(SharedString::from).collect();
            ModelRc::new(VecModel::from(v))
        };
        let mac = cfg!(target_os = "macos");
        let trigger = s.text(&["hotkey"]);
        let lang = app_ui::i18n::current();
        let shown = format!("{lang:?} {trigger}");
        if self.hotkey_shown.borrow().as_ref() != Some(&shown) {
            st.set_hotkey_caps(strings(keys::caps(&trigger, mac)));
            *self.hotkey_shown.borrow_mut() = Some(shown);
        }
        let status = |k| s.text(&["hotkey_status", k]);
        let line = keys::status_line(&status("state"), &status("keys"), &status("detail"), mac);
        st.set_hotkey_status(line.text.into());
        st.set_hotkey_alert(line.alert);
        st.set_hotkey_command(line.command.into());
        st.set_hotkey_refused(self.hotkey_refused.borrow().as_str().into());

        st.set_auto_stop(s.flag(&["voice", "auto_stop"]));
        st.set_conversation(s.flag(&["voice", "conversation"]));
        st.set_stt_builtin(s.flag(&["voice", "stt_builtin"]));
        st.set_stt_server(s.text(&["voice", "stt_server"]).into());
        st.set_stt_key(s.flag(&["voice", "stt_key"]));
        let saved = s.text(&["voice", "language"]);
        let all = settings::speech_languages(&saved);
        let codes: Vec<String> = all.iter().map(|l| l.0.clone()).collect();
        let at = codes.iter().position(|c| *c == saved);
        let next = (codes, lang);
        if *self.languages.borrow() != next {
            st.set_language_names(strings(all.into_iter().map(|l| l.1).collect()));
            *self.languages.borrow_mut() = next;
        }
        st.set_language_index(at.map_or(-1, |i| i as i32));
        let (note, alert) = s.voice_note();
        st.set_voice_note(note.into());
        st.set_voice_alert(alert);
        st.set_ui_russian(lang == app_ui::i18n::Lang::Ru);
    }

    fn render(&self, w: &AppWindow) {
        let s = self.settings.borrow();
        let t = self.theme.borrow();
        let st = w.global::<SettingsState>();
        st.set_role(s.role().into());
        st.set_restart_banner(s.restart_banner());
        let o = self.onb.borrow();
        let settings = w.get_screen() == 5;
        if settings || o.open {
            self.render_voice(&st, &s);
        }
        if settings || w.get_screen() == 0 {
            self.render_agents(&st, &s);
        }
        if settings {
            self.render_reflex(&st, &s);
        }
        st.set_stt_provider(s.text(&["voice", "stt_provider"]).into());
        st.set_tts_provider(s.text(&["voice", "tts_provider"]).into());
        st.set_tts_server(s.text(&["voice", "tts_server"]).into());
        st.set_tts_ready(s.flag(&["voice", "tts_ready"]));
        st.set_error(s.error.as_str().into());
        st.set_seed(t.seed.as_str().into());
        st.set_seed_error(self.seed_error.borrow().as_str().into());
        st.set_theme_mode(t.mode.as_str().into());
        st.set_app_version(s.text(&["versions", "app"]).into());
        st.set_kernel_version(s.text(&["versions", "kernel"]).into());
        let u = s.update();
        if u.is_object() {
            let text = |k: &str| SharedString::from(u[k].as_str().unwrap_or_default());
            st.set_update_state(text("state"));
            st.set_update_version(text("version"));
            st.set_update_error(text("error"));
            st.set_update_percent(u["percent"].as_i64().unwrap_or_default() as i32);
            st.set_update_auto(u["auto"].as_bool().unwrap_or(true));
            st.set_update_can_install(u["can_install"].as_bool().unwrap_or(true));
        }
        if !self.swatches_set.replace(true) {
            let rows = app_ui::ui::swatches();
            st.set_swatches(ModelRc::new(VecModel::from(rows)));
        }

        w.set_onboarding_open(o.open);
        if !o.open {
            return;
        }
        let st = w.global::<OnboardingState>();
        st.set_step(o.step.index());
        let (at, of) = o.progress();
        // the length of the path is not known until the role is chosen
        let progress = if o.role.is_some() {
            app_ui::i18n::trf("Step {} of {}", &[&at, &of])
        } else {
            String::new()
        };
        st.set_progress(progress.into());
        st.set_step_at(if o.role.is_some() { at as i32 } else { 0 });
        st.set_step_count(if o.role.is_some() { of as i32 } else { 0 });
        st.set_role(o.role.map_or("", Role::as_str).into());
        st.set_busy(o.busy);
        st.set_error(o.error.as_str().into());
        use slint::Model;
        if st
            .get_models()
            .iter()
            .ne(o.models.iter().map(String::as_str))
        {
            st.set_models(ModelRc::new(VecModel::from(
                o.models
                    .iter()
                    .map(|m| SharedString::from(m.as_str()))
                    .collect::<Vec<_>>(),
            )));
        }
        st.set_ollama_note(o.ollama_note.as_str().into());
        let (state, text) = match &o.test_result {
            None => (0, String::new()),
            Some(Ok(t)) => (1, t.trim().to_string()),
            Some(Err(e)) => (2, e.clone()),
        };
        st.set_test_state(state);
        st.set_test_text(text.into());
        st.set_restart_needed(o.restart_needed);
        st.set_basics_note(o.basics_note.as_str().into());
        let picked = self.wizard_language.borrow();
        let at = settings::speech_languages("")
            .iter()
            .skip(1)
            .position(|l| l.0 == *picked);
        st.set_language(at.map_or(-1, |i| i as i32));
        st.set_language_note(s.language_note(&picked).into());
        let (note, alert) = s.voice_progress().unwrap_or_default();
        st.set_voice_note(note.into());
        st.set_voice_alert(alert);
    }

    fn render_usage(&self, st: &AccountState, u: Option<UsageView>) {
        if *self.usage_shown.borrow() == u {
            return;
        }
        st.set_usage_shown(u.is_some());
        let v = u.clone().unwrap_or_default();
        st.set_usage_empty(v.empty);
        let bars: Vec<UsageBarData> = v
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
        let totals: Vec<UsageTotal> = v
            .totals
            .iter()
            .map(|(value, label)| UsageTotal {
                value: value.as_str().into(),
                label: label.as_str().into(),
            })
            .collect();
        st.set_usage_totals(ModelRc::new(VecModel::from(totals)));
        let rows: Vec<UsageRowData> = v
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
        *self.usage_shown.borrow_mut() = u;
    }

    fn render_account(&self, w: &AppWindow) {
        let m = self.account.borrow();
        let st = w.global::<AccountState>();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);

        st.set_connecting(m.connecting);
        st.set_connection_error(m.connection_error.as_str().into());
        st.set_connected(m.connected);
        st.set_busy(m.busy);
        st.set_error(m.error.as_str().into());
        st.set_notice(m.notice.as_str().into());
        // The request flags above are immediate. Reformat the account and chart
        // on replies, language switches and time changes, not on every frame.
        let key = (now, app_ui::i18n::current());
        if self.account_rendered.replace(Some(key)) == Some(key) {
            return;
        }
        self.render_usage(&st, m.usage(now));
        let v = m.view();
        if self.account_shown.borrow().as_ref() == Some(&v) {
            return;
        }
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
        *self.account_shown.borrow_mut() = Some(v);
    }
}
