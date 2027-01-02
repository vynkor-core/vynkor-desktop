//! what the settings screen and the setup wizard ask of the app: read and
//! change `desktop.local.yaml`, join a host, set up the AI, restart.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use ipc_local::Response;
use serde_json::{json, Value};
use tokio::sync::{watch, Notify};

use crate::config::{self, LoadedConfig};
use crate::local_settings::{self, LocalSettings};
use crate::store::{Installed, Store};
use crate::ui_events::SetupState;

pub struct Setup {
    main: PathBuf,
    state: watch::Sender<SetupState>,
    restart: Arc<Notify>,
    /// where the app keeps what it fetches (`<kernel data_dir>/desktop`)
    data_dir: PathBuf,
    /// held across load, change and save of the local file
    write: std::sync::Mutex<()>,
    /// one store install or removal at a time (they share staging dirs)
    store: tokio::sync::Mutex<()>,
    /// the running kernel's plugin reload; None = a restart is needed
    plugins_reload: Option<Arc<Notify>>,
    /// stops and starts a plugin whose program was replaced
    plugins: Option<Arc<dyn crate::plugins_api::PluginsBackend>>,
    /// the kernel reads plugins.d through the main config file; without one
    /// there is nothing to reload from
    main_exists: bool,
    /// the Vynkor account (sign-in, balance, Vynkor AI)
    account: Arc<crate::account::Account>,
    choices: crate::choices::Lists,
    /// when a plugin was last told to start anew with another service
    choice_changed: std::sync::Mutex<Option<Instant>>,
    updater: Option<Arc<crate::updates::Updater>>,
    /// the running shortcut: where a new key goes and how it is doing
    hotkey: Option<(
        watch::Sender<String>,
        watch::Receiver<platform::HotkeyStatus>,
    )>,
    /// the running voice: it takes a change at once
    voice: Option<watch::Sender<Option<config::VoiceInput>>>,
    /// the names the microphone waits for, and how the waiting goes
    assistants: Option<(
        watch::Sender<crate::assistants::AssistantsConfig>,
        watch::Receiver<crate::ears::EarsState>,
    )>,
    /// the actions the link does without asking
    always: crate::access::Always,
    /// what the running app started with, to tell whether a restart would change anything
    started: Started,
    /// saved since the start and read only at the next one (a pairing, the AI's key)
    restart_owed: std::sync::atomic::AtomicBool,
}

struct Started {
    role: config::AppRole,
    voice: config::VoiceConfig,
}

fn state_of(cfg: &LoadedConfig) -> SetupState {
    SetupState {
        first_run: config::first_run(cfg),
        onboarding: config::onboarding_step(cfg),
        local_error: cfg.local_error.clone(),
    }
}

fn err(message: impl Into<String>) -> Response {
    Response::Error {
        message: message.into(),
    }
}

/// a plugin stops and starts with its new settings for about this long; until then
/// the old one answers, with the old settings
const PLUGIN_RESTART: std::time::Duration = std::time::Duration::from_secs(8);
/// half a second each
const REFLEX_START_TRIES: u32 = 30;

impl Setup {
    pub fn new(cfg: &LoadedConfig) -> Setup {
        Setup {
            main: cfg.path.clone(),
            state: watch::channel(state_of(cfg)).0,
            restart: Arc::new(Notify::new()),
            data_dir: cfg.kernel.data_dir.join("desktop"),
            write: std::sync::Mutex::new(()),
            store: tokio::sync::Mutex::new(()),
            plugins_reload: None,
            plugins: None,
            main_exists: cfg.main_exists,
            account: Arc::new(crate::account::Account::new(
                &cfg.kernel.data_dir.join("desktop"),
            )),
            choices: crate::choices::Lists::new(&cfg.kernel.data_dir.join("desktop")),
            choice_changed: Default::default(),
            updater: None,
            hotkey: None,
            voice: None,
            assistants: None,
            always: Default::default(),
            started: Started {
                role: cfg.desktop.role,
                voice: cfg.desktop.voice.clone(),
            },
            restart_owed: Default::default(),
        }
    }

    /// what the `Update*` requests act on; without it they fail
    pub fn with_updater(mut self, updater: Arc<crate::updates::Updater>) -> Self {
        self.updater = Some(updater);
        self
    }

    /// a new key is bound at once instead of after a restart
    pub fn with_hotkey(
        mut self,
        trigger: watch::Sender<String>,
        status: watch::Receiver<platform::HotkeyStatus>,
    ) -> Self {
        self.hotkey = Some((trigger, status));
        self
    }

    /// voice settings apply at once instead of after a restart
    pub fn with_voice(mut self, voice: watch::Sender<Option<config::VoiceInput>>) -> Self {
        self.voice = Some(voice);
        self
    }

    /// a new name is waited for at once
    pub fn with_assistants(
        mut self,
        assistants: watch::Sender<crate::assistants::AssistantsConfig>,
        state: watch::Receiver<crate::ears::EarsState>,
    ) -> Self {
        self.assistants = Some((assistants, state));
        self
    }

    /// store changes start and stop plugins in this kernel without a restart
    pub fn with_plugins_reload(mut self, reload: Arc<Notify>) -> Self {
        self.plugins_reload = Some(reload);
        self
    }

    /// an updated plugin starts anew without a restart of the app
    pub fn with_plugins(mut self, plugins: Arc<dyn crate::plugins_api::PluginsBackend>) -> Self {
        self.plugins = Some(plugins);
        self
    }

    /// the set the agent link reads, kept in line with the choices
    pub fn with_always(mut self, always: crate::access::Always) -> Self {
        self.always = always;
        self
    }

    fn access(&self, req: &ipc_local::Request) -> Result<Response, String> {
        use ipc_local::Request;
        let _w = self.writing();
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        let modes = match req {
            Request::AccessSet { modes } => Some(Some(
                serde_json::from_value(modes.clone()).map_err(|e| format!("modes: {e}"))?,
            )),
            Request::AccessReset => Some(None),
            _ => None,
        };
        if let Some(modes) = modes {
            crate::access::change(&cfg, modes)?;
            if crate::access::sync(&cfg, &self.always)? && !self.reload_plugins() {
                self.owe_restart();
            }
        }
        crate::access::view(&cfg).map(|data| Response::Access { data })
    }

    /// an action nobody may allow beforehand
    pub fn is_critical(&self, tool: &str) -> bool {
        self.current()
            .is_ok_and(|cfg| crate::access::is_critical(&cfg, tool))
    }

    /// a plugin came or went: the assistant gets or loses its actions
    fn sync_access(&self) {
        let _w = self.writing();
        let done = self
            .current()
            .map_err(|e| format!("{e:#}"))
            .and_then(|cfg| crate::access::sync(&cfg, &self.always));
        if let Err(e) = done {
            tracing::warn!(error = %e, "the assistant's permissions were not updated");
        }
    }

    /// ask the kernel to pick up plugins.d; false = only a restart will
    fn reload_plugins(&self) -> bool {
        match (&self.plugins_reload, self.main_exists) {
            (Some(n), true) => {
                n.notify_one();
                true
            }
            _ => false,
        }
    }

    /// client setup: trade the pairing link for a bridge and save it with
    /// `role: client`. Nothing is saved unless the host accepted the link
    pub async fn join(&self, link: &str, name: &str) -> Response {
        // an invalid local file is never written over, and the ticket is not spent
        if let Err(e) = self.saved() {
            return err(e);
        }
        // a client kernel refuses to start without a plugin to mirror to the
        // host: this computer's own, or the built-in status when it has none.
        // A Mac switching away from host mode should advertise only its
        // built-in status capability, never mirror its local host plugins.
        #[cfg(target_os = "macos")]
        let local = vec![crate::device::ID.to_string()];
        #[cfg(not(target_os = "macos"))]
        let local: Vec<String> = match self.current() {
            Ok(c) if c.kernel.plugins.is_empty() => vec![crate::device::ID.to_string()],
            Ok(c) => c.kernel.plugins.iter().map(|p| p.id.clone()).collect(),
            Err(e) => return err(format!("{e:#}")),
        };
        match crate::join::join(link, name, &self.data_dir).await {
            Ok(joined) => {
                let mut bridge = joined.bridge.clone();
                if let Some(m) = bridge.as_mapping_mut() {
                    m.insert(
                        "mirror".into(),
                        serde_yaml::Value::Sequence(local.into_iter().map(Into::into).collect()),
                    );
                }
                let _w = self.writing();
                let mut next = match self.saved() {
                    Ok(n) => n,
                    Err(e) => return err(e),
                };
                next.role = Some(config::AppRole::Client);
                next.bridge = Some(bridge);
                next.device_id = Some(joined.device_id.clone());
                next.onboarding = Some("done".into());
                // the certificate must exist when the settings name it, and not
                // outlive settings that were never saved
                if let Err(e) = joined.write_ca() {
                    return err(e.to_string());
                }
                let resp = self.commit(next, true);
                if matches!(resp, Response::Error { .. }) {
                    joined.remove_ca();
                } else {
                    self.owe_restart();
                }
                resp
            }
            Err(e) => err(e.to_string()),
        }
    }

    /// checks the choice and points the plugins at it; the next step is the
    /// test, after the restart that makes the kernel read the new plugin config
    pub(crate) async fn ai_apply(&self, choice: &Value) -> Response {
        let choice: crate::ai_setup::AiChoice = match serde_json::from_value(choice.clone()) {
            Ok(c) => c,
            Err(e) => return err(format!("invalid choice: {e}")),
        };
        self.ai_apply_choice(&choice, Some("test")).await
    }

    /// `next_step`: the wizard step saved with it; None leaves the step as it is
    async fn ai_apply_choice(
        &self,
        choice: &crate::ai_setup::AiChoice,
        next_step: Option<&str>,
    ) -> Response {
        if let Err(e) = self.saved() {
            return err(e);
        }
        let cfg = match self.current() {
            Ok(c) => c,
            Err(e) => return err(format!("{e:#}")),
        };
        let mut resp = None;
        let applied = crate::ai_setup::apply_then(&cfg, choice, || {
            let _w = self.writing();
            let mut next = self.saved()?;
            if let Some(step) = next_step {
                next.onboarding = Some(step.into());
            }
            match self.commit(next, true) {
                Response::Error { message } => Err(message),
                ok => {
                    resp = Some(ok);
                    Ok(())
                }
            }
        })
        .await;
        match applied {
            Ok(()) => {
                self.owe_restart();
                resp.unwrap_or_else(|| err("not applied"))
            }
            Err(e) => err(e),
        }
    }

    /// the account requests; the token stays in here
    async fn account(&self, req: &ipc_local::Request) -> Response {
        use ipc_local::Request;
        let a = &self.account;
        let shown = |r: Result<Value, String>| match r {
            Ok(data) => Response::Account { data },
            Err(e) => err(e),
        };
        match req {
            Request::AccountGet => shown(Ok(a.view().await)),
            Request::AccountSignIn => shown(a.sign_in().await),
            Request::AccountCancel => shown(Ok(a.cancel())),
            Request::AccountSignOut => shown(Ok(a.sign_out().await)),
            Request::CloudDevices => match a.cloud().await {
                Ok(data) => Response::Cloud { data },
                Err(e) => err(e),
            },
            Request::AccountUsage { days, tz } => shown(a.usage(*days, *tz).await),
            Request::AccountOpen { section } => match a.open_site(section) {
                Ok(()) => Response::Ok {
                    message: "opened".into(),
                },
                Err(e) => err(e),
            },
            Request::AccountUseAi { wizard } => match a.ai_choice() {
                Some(choice) => {
                    self.ai_apply_choice(&choice, wizard.then_some("test"))
                        .await
                }
                None => err("Sign in to your Vynkor account first"),
            },
            _ => err("not an account request"),
        }
    }

    /// what the window learns through `Event::State`
    pub fn state_watch(&self) -> watch::Receiver<SetupState> {
        self.state.subscribe()
    }

    /// notified when the user asked for a restart
    pub fn restart_signal(&self) -> Arc<Notify> {
        self.restart.clone()
    }

    pub async fn handle(
        &self,
        req: &ipc_local::Request,
        voice: &crate::voice::VoiceHandle,
    ) -> Response {
        use ipc_local::Request;
        match req {
            Request::AiProbe { kind, base_url } => {
                if kind != "ollama" {
                    return err(format!("unknown provider kind `{kind}`"));
                }
                match crate::ai_setup::ollama_models(base_url).await {
                    Ok(models) => Response::Models { models },
                    Err(e) => err(e),
                }
            }
            Request::AiApply { choice } => self.ai_apply(choice).await,
            Request::AiTest => ai_test(voice).await,
            Request::AccessGet | Request::AccessSet { .. } | Request::AccessReset => {
                self.access(req).unwrap_or_else(err)
            }
            Request::ChoicesGet { .. }
            | Request::ChoicesSet { .. }
            | Request::ChoicesForget { .. }
            | Request::ChoicesOpen { .. } => self.choices(req).await.unwrap_or_else(err),
            Request::ChoicesCheck { id } => self.choices_check(id, voice).await,
            Request::PluginSettingsGet { id } => self.plugin_settings(id),
            Request::PluginSettingsSet { id, values } => self.plugin_settings_set(id, values),
            Request::SettingsGet => self.with_live_reflex(self.settings_get(), voice).await,
            Request::SettingsSet { patch } => self.settings_set(patch),
            Request::Restart => self.request_restart(),
            Request::Join { link, name } => self.join(link, name).await,
            Request::StoreList { refresh } => self.store_list(*refresh).await,
            Request::StoreInstall { slug, accept } => self.store_install(slug, accept).await,
            Request::StoreRemove { slug } => self.store_remove(slug).await,
            Request::StoreBase => self.store_base().await,
            Request::ReflexFetch => self.reflex_fetch(voice).await,
            Request::AccountGet
            | Request::AccountSignIn
            | Request::AccountCancel
            | Request::AccountSignOut
            | Request::AccountOpen { .. }
            | Request::AccountUsage { .. }
            | Request::CloudDevices
            | Request::AccountUseAi { .. } => self.account(req).await,
            Request::UpdateGet
            | Request::UpdateCheck
            | Request::UpdateInstall
            | Request::UpdateAuto { .. } => match &self.updater {
                Some(u) => u.handle(req).await,
                None => err("updates are not available"),
            },
            _ => err("not implemented"),
        }
    }

    fn store(&self) -> Result<Store, String> {
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        Store::from_config(&cfg)
    }

    fn store_available_here(&self) -> Result<(), String> {
        if cfg!(target_os = "macos")
            && self.current().map_err(|e| format!("{e:#}"))?.desktop.role == config::AppRole::Client
        {
            return Err(
                "Manage plugins on your host. The macOS Store installs local host packages.".into(),
            );
        }
        Ok(())
    }

    pub async fn store_list(&self, refresh: bool) -> Response {
        if let Err(error) = self.store_available_here() {
            return err(error);
        }
        let store = match self.store() {
            Ok(s) => s,
            Err(e) => return err(e),
        };
        match store.catalog(refresh).await {
            Ok(items) => Response::Store {
                items: items
                    .into_iter()
                    .filter_map(|i| serde_json::to_value(i).ok())
                    .collect(),
            },
            Err(e) => err(e),
        }
    }

    pub async fn store_install(&self, slug: &str, accept: &[String]) -> Response {
        if let Err(error) = self.store_available_here() {
            return err(error);
        }
        let store = match self.store() {
            Ok(s) => s,
            Err(e) => return err(e),
        };
        let _one = self.store.lock().await;
        match store.install(slug, accept).await {
            Ok(Installed::NeedsConsent { slug, permissions }) => {
                Response::Consent { slug, permissions }
            }
            Ok(Installed::Current { slug, version }) => Response::Ok {
                message: format!("nothing to do: {slug} {version} is installed"),
            },
            Ok(Installed::Done {
                slug,
                version,
                kept_dropin,
                missing,
                helpful,
            }) => {
                self.sync_access();
                let mut live = self.reload_plugins();
                if let (true, true, Some(plugins)) = (live, kept_dropin, &self.plugins) {
                    let new = crate::plugins_api::run_new_version(&**plugins, &slug).await;
                    if let Err(e) = new {
                        tracing::warn!(slug, error = %e, "the new version did not start");
                        live = false;
                    }
                }
                let mut message = if live {
                    format!("installed {slug} {version}, starting it")
                } else {
                    format!("installed {slug} {version}; restart Vynkor to run it")
                };
                if kept_dropin {
                    message.push_str(&format!(" (your plugins.d/{slug}.yaml was kept as it is)"));
                }
                if !missing.is_empty() {
                    message.push_str(&format!(". It also needs: {}", missing.join(", ")));
                }
                if !helpful.is_empty() {
                    message.push_str(&format!(". It does more with: {}", helpful.join(", ")));
                }
                Response::Ok { message }
            }
            Err(e) => err(e),
        }
    }

    fn wiring(&self, id: &str) -> Result<crate::choices::Wiring, String> {
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        crate::plugin_settings::wiring(&cfg, id)
    }

    async fn choices(&self, req: &ipc_local::Request) -> Result<Response, String> {
        use ipc_local::Request;
        let (Request::ChoicesGet { id }
        | Request::ChoicesSet { id, .. }
        | Request::ChoicesForget { id, .. }
        | Request::ChoicesOpen { id, .. }) = req
        else {
            return Err("not a request about choices".into());
        };
        let wiring = self.wiring(id)?;
        let list = self.choices.get(id, &wiring.list).await;
        let _w = self.writing();
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        let changed = match req {
            Request::ChoicesSet { choice, value, .. } => {
                crate::choices::choose(&cfg, id, &wiring, choice, value)?
            }
            Request::ChoicesForget { choice, .. } => {
                crate::choices::forget(&cfg, id, &wiring, choice)?
            }
            Request::ChoicesOpen { choice, .. } => {
                if let Some(i) = list.items.iter().find(|i| i.id == *choice) {
                    crate::account::open_in_browser(&i.link);
                }
                false
            }
            _ => false,
        };
        if changed {
            self.plugin_changed();
        }
        Ok(Response::Choices {
            data: crate::choices::view(&cfg, id, &wiring, &list),
        })
    }

    /// true: it starts anew by itself
    fn plugin_changed(&self) -> bool {
        let reloads = self.reload_plugins();
        if reloads {
            let mut at = self
                .choice_changed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *at = Some(Instant::now());
        } else {
            self.owe_restart();
        }
        reloads
    }

    async fn choices_check(&self, id: &str, voice: &crate::voice::VoiceHandle) -> Response {
        let check = match self.wiring(id) {
            Ok(w) => w.check,
            Err(e) => return err(e),
        };
        let Some(check) = check else {
            return err("this plugin has nothing to check");
        };
        let changed = *self
            .choice_changed
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(at) = changed {
            tokio::time::sleep_until((at + PLUGIN_RESTART).into()).await;
        }
        let call = voice.link().call_action(&check.action, check.params);
        match tokio::time::timeout(std::time::Duration::from_secs(40), call).await {
            Ok(Ok(_)) => Response::Ok {
                message: "it works".into(),
            },
            Ok(Err(e)) => err(e),
            Err(_) => err("no answer in time"),
        }
    }

    fn plugin_settings(&self, id: &str) -> Response {
        self.current()
            .map_err(|e| format!("{e:#}"))
            .and_then(|cfg| crate::plugin_settings::get(&cfg, id))
            .map_or_else(err, |data| Response::PluginSettings { data })
    }

    fn plugin_settings_set(&self, id: &str, values: &serde_json::Value) -> Response {
        let _w = self.writing();
        let changed = self
            .current()
            .map_err(|e| format!("{e:#}"))
            .and_then(|cfg| {
                let changed = crate::plugin_settings::set(&cfg, id, values)?;
                let wiring = crate::plugin_settings::wiring(&cfg, id)?;
                Ok(crate::choices::open_host(&cfg, id, &wiring)? || changed)
            });
        match changed {
            Ok(changed) => Response::Ok {
                // the reload restarts a plugin whose definition changed
                message: if !changed || self.plugin_changed() {
                    "saved".into()
                } else {
                    "restart required".into()
                },
            },
            Err(e) => err(e),
        }
    }

    /// where the changes of the assistant are written down
    fn settings_log(&self) -> PathBuf {
        self.data_dir.join("settings-history.json")
    }

    /// the settings of `plugin` for the assistant, or the plugins that have any
    pub(crate) fn settings_view(&self, plugin: &str) -> Result<serde_json::Value, String> {
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        if !plugin.is_empty() {
            let mut out = crate::plugin_settings::for_assistant(&cfg, plugin)?;
            let recent: Vec<_> = crate::settings_actions::history(&self.settings_log())
                .into_iter()
                .filter(|e| e.plugin == plugin)
                .rev()
                .take(3)
                .collect();
            if !recent.is_empty() {
                out["recent_changes"] = serde_json::json!(recent);
            }
            return Ok(out);
        }
        let open = |id: &str| {
            crate::plugin_settings::for_assistant(&cfg, id)
                .is_ok_and(|v| v["settings"].as_array().is_some_and(|s| !s.is_empty()))
        };
        let ids: Vec<&str> = cfg
            .kernel
            .plugins
            .iter()
            .map(|p| p.id.as_str())
            .filter(|id| open(id))
            .collect();
        Ok(serde_json::json!({ "plugins": ids }))
    }

    /// the person said yes to these changes; the entry is for «Undo»
    pub(crate) fn settings_change(
        &self,
        plugin: &str,
        changes: Vec<crate::plugin_settings::Change>,
        back: bool,
    ) -> Result<(crate::settings_actions::Entry, bool), String> {
        let _w = self.writing();
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        crate::plugin_settings::change(&cfg, plugin, &changes, back)?;
        let now = self.plugin_changed();
        let entry = crate::settings_actions::remember(&self.settings_log(), plugin, changes);
        Ok((entry, now))
    }

    /// «Undo» in the window: every setting of change `id` goes back, unless somebody
    /// changed one of them since
    pub fn settings_undo(&self, id: u64) -> Result<crate::settings_actions::Entry, String> {
        let entry = crate::settings_actions::history(&self.settings_log())
            .into_iter()
            .find(|e| e.id == id)
            .ok_or("this change is not in the history any more")?;
        let back = entry
            .changes
            .iter()
            .map(|c| crate::plugin_settings::Change {
                key: c.key.clone(),
                from: c.to.clone(),
                to: c.from.clone(),
            })
            .collect();
        self.settings_change(&entry.plugin, back, true)
            .map(|(e, _)| e)
    }

    /// the person said yes: automations may react to `event` from now on
    pub(crate) fn event_allow(&self, event: &str) -> Result<serde_json::Value, String> {
        let _w = self.writing();
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        let changed = crate::plugin_settings::allow_event(&cfg, event)?;
        let mut out = serde_json::json!({"event_type": event, "allowed": true});
        if changed {
            out["note"] = if self.plugin_changed() {
                "automations starts anew with it, a few seconds".into()
            } else {
                "it counts after Vynkor is restarted".into()
            };
        }
        if let Some(id) = crate::plugin_settings::missing_source(&cfg, event) {
            out["warning"] =
                format!("no plugin `{id}` on this computer: unless a connected device sends it, the event never comes").into();
        }
        Ok(out)
    }

    /// The person said yes to rule `id` as it is now (`key`): it may use `needs`. `rules`:
    /// every rule there is, with its key. True when the plugin starts anew for it
    pub(crate) fn rule_approve(
        &self,
        id: &str,
        key: &str,
        needs: &[String],
        rules: &[(String, String)],
    ) -> Result<bool, String> {
        self.approvals(rules, |list| {
            crate::rule_approvals::add(list, id, key, needs)
        })
    }

    pub(crate) fn rule_disapprove(
        &self,
        id: &str,
        rules: &[(String, String)],
    ) -> Result<bool, String> {
        self.approvals(rules, |list| {
            list.retain(|a| a.id != id);
            Ok(())
        })
    }

    fn approvals(
        &self,
        rules: &[(String, String)],
        f: impl FnOnce(&mut Vec<crate::rule_approvals::Approval>) -> Result<(), String>,
    ) -> Result<bool, String> {
        let _w = self.writing();
        let cfg = self.current().map_err(|e| format!("{e:#}"))?;
        if !crate::rule_approvals::change(&cfg, rules, f)? {
            return Ok(false);
        }
        if self.plugin_changed() {
            Ok(true)
        } else {
            Err("saved; it counts after Vynkor is restarted".into())
        }
    }

    /// the events the automations of this computer react to; None: they run on another one
    pub(crate) fn automation_events(&self) -> Option<Vec<String>> {
        let cfg = self.current().ok()?;
        if cfg.desktop.role == config::AppRole::Client {
            return None;
        }
        crate::plugin_settings::automation_events(&cfg)
    }

    pub async fn store_remove(&self, slug: &str) -> Response {
        if let Err(error) = self.store_available_here() {
            return err(error);
        }
        let store = match self.store() {
            Ok(s) => s,
            Err(e) => return err(e),
        };
        let _one = self.store.lock().await;
        match store.remove(slug) {
            Ok(()) => Response::Ok {
                message: if self.reload_plugins() {
                    format!("removed {slug}, it stops now")
                } else {
                    format!("removed {slug}; restart Vynkor to stop it")
                },
            },
            Err(e) => err(e),
        }
    }

    /// the base set, each plugin's own permissions accepted: the user asked
    /// for the basics and the store lists what each one is
    pub async fn store_base(&self) -> Response {
        if let Err(error) = self.store_available_here() {
            return err(error);
        }
        let store = match self.store() {
            Ok(s) => s,
            Err(e) => return err(e),
        };
        let _one = self.store.lock().await;
        let (missing, absent) = match store.missing_base().await {
            Ok(v) => v,
            Err(e) => return err(e),
        };
        if cfg!(target_os = "macos") && !absent.is_empty() {
            let arch = std::env::consts::ARCH;
            return err(format!(
                "The macOS Store ({arch}) is missing required plugins: {}",
                absent.join(", ")
            ));
        }
        let mut done = Vec::new();
        let mut failed = Vec::new();
        for slug in &missing {
            let mut accept = Vec::new();
            // the first try learns the permissions, the second accepts them
            for _ in 0..2 {
                match store.install(slug, &accept).await {
                    Ok(Installed::NeedsConsent { permissions, .. }) => accept = permissions,
                    Ok(Installed::Done { .. } | Installed::Current { .. }) => {
                        done.push(slug.clone());
                        break;
                    }
                    Err(e) => {
                        failed.push(format!("{slug}: {e}"));
                        break;
                    }
                }
            }
        }
        if !done.is_empty() {
            self.sync_access();
        }
        let mut message = if done.is_empty() {
            "nothing to install".to_string()
        } else if self.reload_plugins() {
            format!("installed {}, starting them", done.join(", "))
        } else {
            format!("installed {}; restart Vynkor to run them", done.join(", "))
        };
        if !absent.is_empty() {
            message.push_str(&format!(". Not in the store yet: {}", absent.join(", ")));
        }
        if failed.is_empty() {
            Response::Ok { message }
        } else {
            err(format!("{message}. Failed: {}", failed.join("; ")))
        }
    }

    pub fn request_restart(&self) -> Response {
        self.restart.notify_one();
        Response::Ok {
            message: "restarting".into(),
        }
    }

    fn owe_restart(&self) {
        self.restart_owed
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// whether a restart would change anything now. A setting put back to what is
    /// running needs none
    fn restart_needed(&self, cfg: &LoadedConfig) -> bool {
        self.restart_owed.load(std::sync::atomic::Ordering::Relaxed)
            || cfg.desktop.role != self.started.role
            || (self.voice.is_none() && cfg.desktop.voice != self.started.voice)
    }

    fn current(&self) -> anyhow::Result<LoadedConfig> {
        config::load(&self.main)
    }

    /// the new state after a save, for the window
    fn publish(&self, cfg: &LoadedConfig) {
        self.state.send_replace(state_of(cfg));
        if let Some((tx, _)) = &self.assistants {
            tx.send_if_modified(|cur| {
                let new = *cur != cfg.desktop.assistants;
                cur.clone_from(&cfg.desktop.assistants);
                new
            });
        }
        if let Some(tx) = &self.voice {
            let next = config::voice_input(cfg);
            tx.send_if_modified(|cur| {
                let same = match (&*cur, &next) {
                    (Some(a), Some(b)) => a.same(b),
                    (None, None) => true,
                    _ => false,
                };
                *cur = next;
                !same
            });
        }
    }

    /// how Reflex is doing right now, if it is there and answers
    async fn with_live_reflex(
        &self,
        mut resp: Response,
        voice: &crate::voice::VoiceHandle,
    ) -> Response {
        if let Response::Settings { data } = &mut resp {
            if data["reflex"].is_object() && voice.link().is_connected() {
                let ask = voice.link().call_action("reflex_status", json!({}));
                let wait = std::time::Duration::from_millis(700);
                if let Ok(Ok(live)) = tokio::time::timeout(wait, ask).await {
                    data["reflex"]["live"] = serde_json::from_slice(&live).unwrap_or_default();
                }
            }
        }
        resp
    }

    /// the plugin from the Store, then its model: the plugin downloads that itself
    async fn reflex_fetch(&self, voice: &crate::voice::VoiceHandle) -> Response {
        let here = match self.current() {
            Ok(cfg) => crate::reflex::installed(&cfg),
            Err(e) => return err(format!("{e:#}")),
        };
        if !here {
            let installed = self.store_install(crate::reflex::PLUGIN, &[]).await;
            if !matches!(installed, Response::Ok { .. }) {
                return installed;
            }
        }
        // one that was installed just now needs a moment to start
        let mut last = "it does not answer".to_string();
        for _ in 0..REFLEX_START_TRIES {
            match voice.link().call_action("reflex_fetch", json!({})).await {
                Ok(_) => {
                    return Response::Ok {
                        message: "downloading".into(),
                    }
                }
                Err(e) => last = e,
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        err(format!("Reflex did not start: {last}"))
    }

    /// plugin settings, not the app's own: they go to `plugins.d`
    fn reflex_set(&self, patch: &Value) -> Response {
        let change = match serde_json::from_value(patch.clone()) {
            Ok(c) => c,
            Err(e) => return err(format!("invalid settings: {e}")),
        };
        let _w = self.writing();
        let done = self
            .current()
            .map_err(|e| format!("{e:#}"))
            .and_then(|cfg| crate::reflex::change(&cfg, &change));
        match done {
            Ok(()) if self.reload_plugins() => Response::Ok {
                message: "applied".into(),
            },
            Ok(()) => {
                self.owe_restart();
                Response::Ok {
                    message: "restart required".into(),
                }
            }
            Err(e) => err(e),
        }
    }

    pub fn settings_get(&self) -> Response {
        match self.current() {
            Ok(cfg) => {
                let mut data = settings_json(&cfg);
                data["restart_needed"] = self.restart_needed(&cfg).into();
                if let Some((_, status)) = &self.hotkey {
                    let s = status.borrow();
                    data["hotkey_status"] = json!({
                        "state": s.state.as_str(),
                        "keys": s.keys,
                        "detail": s.detail,
                    });
                }
                if let Some((_, state)) = &self.assistants {
                    data["assistants"]["state"] = state.borrow().json();
                }
                Response::Settings { data }
            }
            Err(e) => err(format!("{e:#}")),
        }
    }

    /// merges `patch` (any of `role`, `hotkey`, `voice`, `assistants`, `onboarding`) into
    /// the local file. Nothing is written unless the result loads
    pub fn settings_set(&self, patch: &Value) -> Response {
        const KEYS: [&str; 5] = ["role", "hotkey", "voice", "assistants", "onboarding"];
        let Some(obj) = patch.as_object() else {
            return err("the patch must be an object");
        };
        if let (Some(r), 1) = (obj.get("reflex"), obj.len()) {
            return self.reflex_set(r);
        }
        if let Some(k) = obj.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return err(format!("`{k}` cannot be changed here"));
        }
        let mut over: LocalSettings = match serde_json::from_value(patch.clone()) {
            Ok(o) => o,
            Err(e) => return err(format!("invalid settings: {e}")),
        };
        let _w = self.writing();
        let mut next = match self.saved() {
            Ok(n) => n,
            Err(e) => return err(e),
        };
        if over.role.is_some() {
            next.role = over.role.take();
        }
        let mut trigger = None;
        if let Some(mut h) = over.hotkey.take() {
            // empty turns the shortcut off
            if let Some(t) = h.trigger.as_mut().filter(|t| !t.is_empty()) {
                match platform::trigger::Trigger::parse(t) {
                    Ok(parsed) => *t = parsed.to_string(),
                    Err(e) => return err(e),
                }
            }
            trigger = Some(h.trigger().to_string());
            next.hotkey = Some(h);
        }
        if let Some(a) = over.assistants.take() {
            next.assistants = match a.checked() {
                Ok(a) => Some(a),
                Err(e) => return err(e),
            };
        }
        if over.onboarding.is_some() {
            next.onboarding = over.onboarding.take();
        }
        if let Some(v) = over.voice.take() {
            let mut merged = next.voice.take().unwrap_or(serde_yaml::Value::Null);
            if merged.is_null() {
                merged = serde_yaml::Value::Mapping(Default::default());
            }
            local_settings::merge(&mut merged, &v);
            next.voice = Some(merged);
        }
        let restart = obj.contains_key("role")
            || (obj.contains_key("voice") && self.voice.is_none())
            || (trigger.is_some() && self.hotkey.is_none());
        let saved = self.commit(next, restart);
        if let (Response::Ok { .. }, Some((tx, _)), Some(t)) = (&saved, &self.hotkey, trigger) {
            tx.send_if_modified(|cur| {
                let new = *cur != t;
                *cur = t;
                new
            });
        }
        saved
    }

    /// the write lock; a poisoned one is still a lock
    fn writing(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// the local settings as saved, or empty
    /// (an error when the file is there but invalid: it is never written over)
    pub(crate) fn saved(&self) -> Result<LocalSettings, String> {
        match local_settings::load(&local_settings::local_path(&self.main)) {
            local_settings::Local::Absent => Ok(LocalSettings::default()),
            local_settings::Local::Valid(s) => Ok(s),
            local_settings::Local::Invalid(e) => Err(local_settings::invalid_message(&e)),
        }
    }

    /// saves `next` after checking the result still loads; the `Ok` text says
    /// whether the running app needs a restart
    pub(crate) fn commit(&self, next: LocalSettings, restart: bool) -> Response {
        if let Err(e) = local_settings::validate(&next) {
            return err(format!("invalid settings: {e}"));
        }
        match config::load_with_local(&self.main, Some(next.clone())) {
            Ok(cfg) if cfg.local.is_some() => {
                let path = local_settings::local_path(&self.main);
                if let Err(e) = local_settings::save(&path, &next) {
                    return err(format!("cannot save {}: {e}", path.display()));
                }
                self.publish(&cfg);
                Response::Ok {
                    message: if restart {
                        "restart required"
                    } else {
                        "applied"
                    }
                    .into(),
                }
            }
            Ok(_) => err("those settings do not fit this configuration"),
            Err(e) => err(format!("{e:#}")),
        }
    }

    #[cfg(test)]
    pub(crate) fn main_path(&self) -> &std::path::Path {
        &self.main
    }
}

/// one question through the whole chain (agent, ai plugin, provider)
async fn ai_test(voice: &crate::voice::VoiceHandle) -> Response {
    use voice::AgentReply;
    let ask = voice.say("Reply with OK".into(), false);
    match tokio::time::timeout(std::time::Duration::from_secs(60), ask).await {
        Err(_) => err("the agent did not answer within 60 seconds"),
        Ok(AgentReply::Answer(text)) => Response::Ok { message: text },
        Ok(AgentReply::Failed(why)) => err(why),
        Ok(_) => err("the agent asked for confirmation instead of answering"),
    }
}

pub fn kernel_version() -> String {
    use clap::CommandFactory;
    vynkor::cli::Cli::command()
        .get_version()
        .unwrap_or("unknown")
        .to_string()
}

/// the free models by language: `{"ru": {"stt": 57, "tts": 64}}`, megabytes still to
/// download; `tts` is null where there is no voice
fn speech_models(cfg: &LoadedConfig) -> Value {
    use voice::models::{have, stt_for, tts_for, ModelSpec, OFFERED};
    let root = crate::voice::models_root(&cfg.kernel);
    let left = |m: &ModelSpec| if have(m, &root) { 0 } else { m.mb };
    OFFERED
        .into_iter()
        .chain(["", cfg.desktop.voice.stt.language.as_str()])
        .map(|l| {
            let models = json!({"stt": left(stt_for(l)), "tts": tts_for(l).map(left)});
            (l.to_string(), models)
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// no secrets: keys are never in the config
pub fn settings_json(cfg: &LoadedConfig) -> Value {
    let v = &cfg.desktop.voice;
    json!({
        "role": match cfg.desktop.role {
            config::AppRole::Host => "host",
            config::AppRole::Client => "client",
        },
        "hotkey": cfg.desktop.hotkey.trigger(),
        "voice": {
            "stt_provider": match v.stt.provider {
                config::VoiceProvider::Sherpa => "sherpa",
                config::VoiceProvider::Openai => "openai",
            },
            "tts_provider": match v.tts.provider {
                config::VoiceProvider::Sherpa => "sherpa",
                config::VoiceProvider::Openai => "openai",
            },
            "stt_builtin": v.stt.model_dir.is_none(),
            "stt_server": v.stt.base_url.as_deref().unwrap_or_default(),
            "stt_key": v.stt.key_secret.is_some(),
            "tts_server": v.tts.base_url.as_deref().unwrap_or_default(),
            "tts_ready": v.tts.provider == config::VoiceProvider::Sherpa
                || v.tts.server().is_some(),
            "language": v.stt.language,
            "vad": v.vad,
            "auto_stop": v.auto_stop,
            "conversation": v.conversation,
            "models": speech_models(cfg),
        },
        "assistants": {
            "listen": cfg.desktop.assistants.listen,
            "list": cfg.desktop.assistants.list,
        },
        "reflex": crate::reflex::view(cfg),
        "onboarding": config::onboarding_step(cfg),
        "first_run": config::first_run(cfg),
        "versions": {
            "app": env!("CARGO_PKG_VERSION"),
            "kernel": kernel_version(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(main: Option<&str>, local: Option<&str>) -> (tempfile::TempDir, Setup) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.yaml");
        if let Some(m) = main {
            std::fs::write(&p, m).unwrap();
        }
        if let Some(l) = local {
            std::fs::write(local_settings::local_path(&p), l).unwrap();
        }
        let s = Setup::new(&config::load(&p).unwrap());
        (d, s)
    }

    fn ok(r: Response) -> String {
        match r {
            Response::Ok { message } => message,
            other => panic!("not ok: {other:?}"),
        }
    }

    #[tokio::test]
    async fn vynkor_ai_needs_a_sign_in_and_the_step_stays() {
        let data = tempfile::tempdir().unwrap();
        let config = json!({ "data_dir": data.path() }).to_string();
        let (_d, s) = setup(Some(&config), Some("onboarding: ai\n"));
        let r = s
            .account(&ipc_local::Request::AccountUseAi { wizard: true })
            .await;
        let Response::Error { message } = r else {
            panic!("{r:?}")
        };
        assert!(message.contains("Sign in"), "{message}");
        assert_eq!(s.saved().unwrap().onboarding.as_deref(), Some("ai"));
        let Response::Account { data } = s.account(&ipc_local::Request::AccountGet).await else {
            panic!()
        };
        assert_eq!(data["signed_in"], false);
    }

    #[test]
    fn settings_get_has_no_secrets_and_the_versions() {
        let (_d, s) = setup(None, Some("role: client\nbridge: {host_url: 'https://h:1', token: SECRETTOKEN, secret: SECRETSEC}\n"));
        let Response::Settings { data } = s.settings_get() else {
            panic!()
        };
        assert_eq!(data["role"], "client");
        assert_eq!(data["voice"]["language"], "ru");
        assert!(data["versions"]["app"].is_string());
        let text = data.to_string();
        assert!(!text.contains("SECRET"), "{text}");
    }

    #[test]
    fn settings_set_role_needs_restart_and_persists() {
        let (_d, s) = setup(Some("port: 9999\n"), None);
        let m = ok(s.settings_set(&json!({"role": "client"})));
        assert_eq!(m, "restart required");
        let Response::Settings { data } = s.settings_get() else {
            panic!()
        };
        assert_eq!(data["role"], "client");
        // the main file is untouched
        let main = std::fs::read_to_string(s.main_path()).unwrap();
        assert_eq!(main, "port: 9999\n");
    }

    #[test]
    fn a_new_name_is_waited_for_at_once() {
        let (_d, s) = setup(None, None);
        let (tx, rx) = watch::channel(Default::default());
        let (_ears, state) = watch::channel(crate::ears::EarsState::Waiting);
        let s = s.with_assistants(tx, state);
        let set = |name: &str| {
            s.settings_set(&json!({"assistants": {
                "listen": true, "list": [{"id": "a", "name": name}],
            }}))
        };
        assert_eq!(ok(set("Джарвис")), "applied");
        assert!(rx.borrow().listen);
        assert_eq!(rx.borrow().list[0].name, "Джарвис");
        // too short to be told from other words
        assert!(matches!(set("Ян"), Response::Error { .. }));
        assert_eq!(rx.borrow().list[0].name, "Джарвис");
        let Response::Settings { data } = s.settings_get() else {
            panic!("no settings");
        };
        assert_eq!(data["assistants"]["state"]["state"], "waiting");
        assert_eq!(data["assistants"]["list"][0]["name"], "Джарвис");
    }

    #[test]
    fn settings_set_merges_voice_and_keeps_the_hotkey() {
        let (_d, s) = setup(None, Some("voice:\n  vad: false\n"));
        ok(s.settings_set(&json!({"voice": {"stt": {"language": "en"}}})));
        ok(s.settings_set(&json!({"hotkey": {"trigger": "CTRL+F9"}})));
        let Response::Settings { data } = s.settings_get() else {
            panic!()
        };
        assert_eq!(data["voice"]["language"], "en");
        assert_eq!(data["voice"]["vad"], false);
        assert_eq!(data["hotkey"], "CTRL+F9");
    }

    #[test]
    fn a_new_shortcut_applies_at_once_and_a_bad_one_changes_nothing() {
        let (_d, s) = setup(None, None);
        let (tx, rx) = watch::channel("SUPER+ALT+space".to_string());
        let status = platform::HotkeyStatus {
            state: platform::HotkeyState::Taken,
            keys: String::new(),
            detail: "App menu".into(),
        };
        let s = s.with_hotkey(tx, watch::channel(status).1);
        let set = |t: &str| s.settings_set(&json!({"hotkey": {"trigger": t}}));
        assert_eq!(ok(set("shift + ctrl+V")), "applied");
        assert_eq!(*rx.borrow(), "CTRL+SHIFT+v");
        for bad in ["v", "CTRL+", "CTRL+bogus"] {
            assert!(matches!(set(bad), Response::Error { .. }), "{bad}");
        }
        assert_eq!(*rx.borrow(), "CTRL+SHIFT+v");
        let Response::Settings { data } = s.settings_get() else {
            panic!()
        };
        assert_eq!(data["hotkey"], "CTRL+SHIFT+v");
        assert_eq!(data["hotkey_status"]["state"], "taken");
        assert_eq!(data["hotkey_status"]["detail"], "App menu");
        // off
        assert_eq!(ok(set("")), "applied");
        assert_eq!(*rx.borrow(), "");
    }

    #[test]
    fn a_setting_put_back_needs_no_restart() {
        let (_d, s) = setup(None, None);
        let needed = |s: &Setup| {
            let Response::Settings { data } = s.settings_get() else {
                panic!()
            };
            data["restart_needed"].as_bool().unwrap()
        };
        let stt = |p: &str| json!({"voice": {"stt": {"provider": p}}});
        assert!(!needed(&s));
        ok(s.settings_set(&stt("openai")));
        assert!(needed(&s));
        ok(s.settings_set(&stt("sherpa")));
        assert!(!needed(&s));
        ok(s.settings_set(&json!({"role": "client"})));
        assert!(needed(&s));
        ok(s.settings_set(&json!({"role": "host"})));
        assert!(!needed(&s));
        // the running voice takes the change itself
        let (tx, mut rx) = watch::channel(None);
        let s = s.with_voice(tx);
        rx.mark_unchanged();
        assert_eq!(ok(s.settings_set(&stt("openai"))), "applied");
        assert!(!needed(&s));
        assert!(rx.has_changed().unwrap());
        rx.mark_unchanged();
        ok(s.settings_set(&json!({"hotkey": {"trigger": "F9"}})));
        assert!(
            !rx.has_changed().unwrap(),
            "nothing about the voice changed"
        );
    }

    #[test]
    fn the_voice_waits_for_the_language() {
        let (_d, s) = setup(None, None);
        let (tx, rx) = watch::channel(None);
        let s = s.with_voice(tx);
        ok(s.settings_set(&json!({"hotkey": {"trigger": "F9"}})));
        assert!(rx.borrow().is_none());
        ok(s.settings_set(&json!({"voice": {"stt": {"language": "uz"}}, "onboarding": "prefs"})));
        assert_eq!(rx.borrow().as_ref().unwrap().voice.stt.language, "uz");
        let Response::Settings { data } = s.settings_get() else {
            panic!()
        };
        let models = &data["voice"]["models"];
        assert!(models["uz"]["stt"].as_u64().unwrap() > 0);
        assert!(models["uz"]["tts"].is_null());
        assert!(models["ru"]["tts"].is_number());
    }

    #[test]
    fn settings_tell_when_speech_has_no_server() {
        let (_d, s) = setup(None, None);
        let voice = |patch: Value| {
            ok(s.settings_set(&json!({"voice": {"tts": patch}})));
            let Response::Settings { data } = s.settings_get() else {
                panic!()
            };
            data["voice"].clone()
        };
        assert_eq!(voice(json!({"provider": "openai"}))["tts_ready"], false);
        let v = voice(json!({"base_url": "http://127.0.0.1:8000/v1"}));
        assert_eq!(v["tts_ready"], true);
        assert_eq!(v["tts_server"], "http://127.0.0.1:8000/v1");
        assert_eq!(voice(json!({"base_url": ""}))["tts_ready"], false);
        assert_eq!(voice(json!({"provider": "sherpa"}))["tts_ready"], true);
    }

    #[test]
    fn onboarding_step_applies_without_restart_and_is_published() {
        let (_d, s) = setup(None, None);
        let rx = s.state_watch();
        assert_eq!(rx.borrow().onboarding, "language");
        assert!(rx.borrow().first_run);
        ok(s.settings_set(&json!({"role": "host"})));
        let m = ok(s.settings_set(&json!({"onboarding": "ai"})));
        assert_eq!(m, "applied");
        assert_eq!(rx.borrow().onboarding, "ai");
        assert!(!rx.borrow().first_run);
        ok(s.settings_set(&json!({"onboarding": "done"})));
        assert_eq!(rx.borrow().onboarding, "done");
    }

    #[test]
    fn settings_set_refuses_bad_patches_and_writes_nothing() {
        let (_d, s) = setup(None, None);
        for bad in [
            json!({"role": "robot"}),
            json!({"onboarding": "nope"}),
            json!({"bridge": {"host_url": "x"}}),
            json!({"voice": {"stt": {"provider": "whisper"}}}),
            json!("not an object"),
        ] {
            assert!(
                matches!(s.settings_set(&bad), Response::Error { .. }),
                "{bad}"
            );
        }
        assert!(!local_settings::local_path(s.main_path()).exists());
    }

    #[test]
    fn invalid_local_file_is_not_overwritten() {
        let bad = "rol: client\n";
        let (_d, s) = setup(Some("port: 9999\n"), Some(bad));
        let path = local_settings::local_path(s.main_path());
        for r in [
            s.settings_set(&json!({"role": "client"})),
            s.settings_set(&json!({"onboarding": "done"})),
        ] {
            let Response::Error { message } = r else {
                panic!("wrote over an invalid file")
            };
            assert!(
                message.contains("desktop.local.yaml is invalid"),
                "{message}"
            );
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), bad);
    }

    #[test]
    fn invalid_local_file_is_reported() {
        let (_d, s) = setup(Some("port: 9999\n"), Some("rol: client\n"));
        let rx = s.state_watch();
        let err = rx.borrow().local_error.clone().expect("reported");
        assert!(err.contains("desktop.local.yaml is invalid"), "{err}");
        assert!(err.contains("fix or delete it"), "{err}");
        // the window sees it in the diagnosis, even when the link is fine
        let state = crate::status::diagnose(
            config::AppRole::Host,
            &vynkor::bridge::BridgeStatus::Disabled,
            "",
            &crate::status::LocalFacts {
                tailscale_up: false,
            },
        );
        let ev = crate::ui_events::state_event(
            &state,
            &crate::voice::VoiceStatus::Unavailable("x".into()),
            "",
            &rx.borrow(),
        );
        let ipc_local::Event::State { diagnosis, .. } = ev else {
            panic!()
        };
        assert!(
            diagnosis.contains("desktop.local.yaml is invalid"),
            "{diagnosis}"
        );
    }

    #[test]
    fn concurrent_settings_set_keeps_both_fields() {
        for _ in 0..40 {
            let (_d, s) = setup(Some("port: 9999\n"), None);
            std::thread::scope(|sc| {
                sc.spawn(|| ok(s.settings_set(&json!({"role": "client"}))));
                sc.spawn(|| ok(s.settings_set(&json!({"hotkey": {"trigger": "CTRL+F9"}}))));
            });
            let Response::Settings { data } = s.settings_get() else {
                panic!()
            };
            assert_eq!(data["role"], "client");
            assert_eq!(data["hotkey"], "CTRL+F9");
        }
    }
}
