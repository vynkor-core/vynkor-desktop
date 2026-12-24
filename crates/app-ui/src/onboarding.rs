//! the first-run wizard, as plain data: no Slint in here.
//!
//! The language (its speech models start downloading behind the next steps), a few
//! settings, whether Vynkor runs here or elsewhere; then for a host the base plugins from
//! the store, the AI (a Vynkor account, an own key or local Ollama) and a test, for a client
//! the pairing link. Every step that changes something is saved by app-core (`onboarding`
//! in its local settings), so closing the window half way resumes at the same step.

use ipc_local::{Event, Request, Response};
use serde_json::json;

use crate::i18n::tr;
use crate::settings::Op;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Language,
    Pick,
    Pair,
    Ai,
    Test,
    Done,
    /// host: install the base plugins from the store (last so the Slint
    /// indices of the older steps stay)
    Basics,
    /// theme, sounds, the shortcut
    Prefs,
}

impl Step {
    /// the number the Slint side switches on
    pub fn index(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Host,
    Client,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Host => "host",
            Role::Client => "client",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "host" => Some(Role::Host),
            "client" => Some(Role::Client),
            _ => None,
        }
    }
}

/// the steps a person walks through
pub fn order(role: Option<Role>) -> Vec<Step> {
    use Step::*;
    match role {
        Some(Role::Host) => vec![Language, Prefs, Pick, Basics, Ai, Test],
        Some(Role::Client) => vec![Language, Prefs, Pick, Pair, Done],
        None => vec![Language, Prefs, Pick],
    }
}

/// where a saved step puts the wizard; `None`: nothing left to do
pub fn resume(saved: &str) -> Option<Step> {
    match saved {
        "done" => None,
        "pair" => Some(Step::Pair),
        "basics" => Some(Step::Basics),
        "ai" => Some(Step::Ai),
        "test" => Some(Step::Test),
        "role" => Some(Step::Pick),
        "prefs" => Some(Step::Prefs),
        _ => Some(Step::Language),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    OpenAi,
    OpenRouter,
    Custom,
}

impl Preset {
    pub fn base_url(self) -> &'static str {
        match self {
            Preset::OpenAi => "https://api.openai.com/v1",
            Preset::OpenRouter => "https://openrouter.ai/api/v1",
            Preset::Custom => "",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Preset::OpenAi => "gpt-4o-mini",
            Preset::OpenRouter => "openai/gpt-4o-mini",
            Preset::Custom => "",
        }
    }
}

fn save_step(step: &str) -> Request {
    Request::SettingsSet {
        patch: json!({ "onboarding": step }),
    }
}

pub const OLLAMA_URL: &str = "http://127.0.0.1:11434";

#[derive(Debug, Clone)]
pub struct AiForm {
    /// Ollama instead of a cloud service
    pub local: bool,
    pub preset: Preset,
    pub base_url: String,
    pub model: String,
    /// secret
    pub key: String,
}

/// the request for the AI step, or what is missing
pub fn ai_request(f: &AiForm) -> Result<Request, String> {
    let (url, model) = (f.base_url.trim(), f.model.trim());
    if f.local {
        if url.is_empty() {
            return Err(tr("Enter the Ollama URL"));
        }
        if model.is_empty() {
            return Err(tr("Choose a model"));
        }
        return Ok(Request::AiApply {
            choice: json!({"kind": "ollama", "base_url": url, "model": model}),
        });
    }
    if f.key.trim().is_empty() {
        return Err(tr("Enter your API key"));
    }
    if url.is_empty() {
        return Err(tr("Enter the service URL"));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(tr("The URL must start with http:// or https://"));
    }
    if model.is_empty() {
        return Err(tr("Enter a model name"));
    }
    Ok(Request::AiApply {
        choice: json!({"kind": "cloud", "base_url": url, "key": f.key.trim(), "model": model}),
    })
}

#[derive(Debug)]
pub struct OnboardingModel {
    pub open: bool,
    pub step: Step,
    pub role: Option<Role>,
    pub busy: bool,
    pub error: String,
    /// the models Ollama offers
    pub models: Vec<String>,
    /// why there are none
    pub ollama_note: String,
    /// the test step: `None` running or not started
    pub test_result: Option<Result<String, String>>,
    /// something saved needs the app restarted (client: after joining)
    pub restart_needed: bool,
    /// what the base install said
    pub basics_note: String,
    basics_tried: bool,
    last_saved: String,
    dismissed: bool,
}

impl Default for OnboardingModel {
    fn default() -> Self {
        OnboardingModel {
            open: false,
            step: Step::Language,
            role: None,
            busy: false,
            error: String::new(),
            models: vec![],
            ollama_note: String::new(),
            test_result: None,
            restart_needed: false,
            basics_note: String::new(),
            basics_tried: false,
            last_saved: String::new(),
            dismissed: false,
        }
    }
}

impl OnboardingModel {
    pub fn apply_event(&mut self, ev: &Event) {
        let Event::State {
            role,
            first_run,
            onboarding,
            ..
        } = ev
        else {
            return;
        };
        // an older app sends no step
        if onboarding.is_empty() {
            return;
        }
        // on a first run the role is only a default until the person chose it
        if self.role.is_none() && !*first_run {
            self.role = Role::parse(role);
        }
        if *onboarding == self.last_saved {
            return;
        }
        self.last_saved.clone_from(onboarding);
        self.dismissed = false;
        match resume(onboarding) {
            None => self.open = false,
            Some(step) => {
                self.step = step;
                self.open = true;
                self.busy = false;
            }
        }
    }

    /// (position, total) for "Step 2 of 4"
    pub fn progress(&self) -> (usize, usize) {
        let steps = order(self.role);
        let at = steps.iter().position(|s| *s == self.step).unwrap_or(0);
        (at + 1, steps.len())
    }

    /// speech in this language: its models start downloading now
    pub fn choose_language(&mut self, code: &str) -> Request {
        self.start();
        Request::SettingsSet {
            patch: json!({"voice": {"stt": {"language": code}}, "onboarding": "prefs"}),
        }
    }

    pub fn prefs_done(&mut self) -> Request {
        self.start();
        save_step("role")
    }

    /// one screen back; nothing saved changes
    pub fn back(&mut self) {
        self.error.clear();
        self.step = match self.step {
            Step::Pair | Step::Basics => Step::Pick,
            Step::Ai if self.role == Some(Role::Host) => Step::Basics,
            Step::Ai => Step::Pick,
            Step::Test => Step::Ai,
            Step::Pick => Step::Prefs,
            Step::Prefs | Step::Language => Step::Language,
            Step::Done => Step::Done,
        };
    }

    /// closes the wizard for now; the saved step stays, so the next start resumes
    pub fn later(&mut self) {
        self.open = false;
        self.dismissed = true;
    }

    pub fn choose_role(&mut self, role: Role) -> Request {
        self.start();
        let next = match role {
            Role::Host => "basics",
            Role::Client => "pair",
        };
        Request::SettingsSet {
            patch: json!({"role": role.as_str(), "onboarding": next}),
        }
    }

    /// the host asks for the base plugins
    pub fn install_basics(&mut self) -> Request {
        self.start();
        self.basics_tried = true;
        Request::StoreBase
    }

    /// on to the AI; after an install that failed half way the app restarts
    /// too, so what did get installed runs
    pub fn skip_basics(&mut self) -> (Op, Request) {
        self.start();
        (Op::BasicsSaved(self.basics_tried), save_step("ai"))
    }

    /// the host skips the AI for now
    pub fn skip_ai(&mut self) -> Request {
        self.finish()
    }

    /// the last step: nothing more to ask
    pub fn finish(&mut self) -> Request {
        self.start();
        Request::SettingsSet {
            patch: json!({"onboarding": "done"}),
        }
    }

    pub fn start(&mut self) {
        self.busy = true;
        self.error.clear();
    }

    /// the answer to a request; may ask for another one
    pub fn apply_response(&mut self, op: &Op, resp: &Response) -> Option<(Op, Request)> {
        match (op, resp) {
            (Op::ProbeOllama, Response::Models { models }) => {
                self.models.clone_from(models);
                self.ollama_note = if models.is_empty() {
                    tr("Ollama has no models yet: pull one with `ollama pull`")
                } else {
                    String::new()
                };
            }
            (Op::ProbeOllama, Response::Error { message }) => {
                self.models.clear();
                self.ollama_note.clone_from(message);
            }
            (Op::TestAi, Response::Ok { message }) => {
                self.busy = false;
                self.test_result = Some(Ok(message.clone()));
            }
            (Op::TestAi, Response::Error { message }) => {
                self.busy = false;
                self.test_result = Some(Err(message.clone()));
            }
            (Op::ChooseLanguage, Response::Ok { .. }) => {
                self.busy = false;
                self.step = Step::Prefs;
            }
            (Op::PrefsDone, Response::Ok { .. }) => {
                self.busy = false;
                self.step = Step::Pick;
            }
            (Op::ChooseRole(r), Response::Ok { .. }) => {
                self.busy = false;
                self.role = Role::parse(r);
                self.step = match self.role {
                    Some(Role::Client) => Step::Pair,
                    _ => Step::Basics,
                };
            }
            (Op::Basics, Response::Ok { message }) => {
                // the kernel starts new plugins itself; app-core says "restart"
                // only when it cannot (no config file to reload from)
                self.basics_note.clone_from(message);
                let restart = message.contains("restart");
                return Some((Op::BasicsSaved(restart), save_step("ai")));
            }
            (Op::Basics, Response::Error { message }) => {
                // some may have been installed before the failure
                self.basics_tried = message.contains("restart");
                self.busy = false;
                self.error.clone_from(message);
            }
            (Op::BasicsSaved(true), Response::Ok { .. }) => {
                return Some((Op::Restart, Request::Restart));
            }
            (Op::BasicsSaved(false), Response::Ok { .. }) => {
                self.busy = false;
                self.step = Step::Ai;
            }
            (Op::Join, Response::Ok { .. }) => {
                self.busy = false;
                self.restart_needed = true;
                self.step = Step::Done;
            }
            (Op::ApplyAi, Response::Ok { .. }) => {
                // the plugins read their config when the kernel starts: restart
                // now; the saved step is the test, which the new window shows
                self.busy = true;
                return Some((Op::Restart, Request::Restart));
            }
            (Op::Restart, Response::Ok { .. }) => self.busy = true,
            (Op::Finish, Response::Ok { .. }) => {
                self.busy = false;
                self.open = false;
            }
            (_, Response::Error { message }) => {
                self.busy = false;
                self.error.clone_from(message);
            }
            _ => self.busy = false,
        }
        None
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;

    fn state(role: &str, first_run: bool, onboarding: &str) -> Event {
        Event::State {
            role: role.into(),
            health: "ok".into(),
            title: String::new(),
            body: String::new(),
            listening: false,
            voice: String::new(),
            last_reply: String::new(),
            host: String::new(),
            diagnosis: String::new(),
            first_run,
            onboarding: onboarding.into(),
        }
    }

    fn ok(m: &str) -> Response {
        Response::Ok { message: m.into() }
    }

    fn err(m: &str) -> Response {
        Response::Error { message: m.into() }
    }

    #[test]
    fn step_order_for_host_and_client() {
        use Step::*;
        assert_eq!(
            order(Some(Role::Host)),
            vec![Language, Prefs, Pick, Basics, Ai, Test]
        );
        assert_eq!(
            order(Some(Role::Client)),
            vec![Language, Prefs, Pick, Pair, Done]
        );
        assert_eq!(order(None), vec![Language, Prefs, Pick]);
    }

    #[test]
    fn resume_from_saved_step() {
        use Step::*;
        for (saved, step) in [
            ("language", Some(Language)),
            ("prefs", Some(Prefs)),
            ("role", Some(Pick)),
            ("pair", Some(Pair)),
            ("basics", Some(Basics)),
            ("ai", Some(Ai)),
            ("test", Some(Test)),
            ("done", None),
            ("garbage", Some(Language)),
        ] {
            assert_eq!(resume(saved), step, "{saved}");
        }

        // a window opened half way through lands on the AI step, not at the start
        let mut m = OnboardingModel::default();
        m.apply_event(&state("host", false, "ai"));
        assert!(m.open);
        assert_eq!(m.step, Step::Ai);
        assert_eq!(m.role, Some(Role::Host));
        assert_eq!(m.progress(), (5, 6));
        // a later state with the same step does not drag the person back
        m.step = Step::Ai;
        m.apply_event(&state("host", false, "ai"));
        assert_eq!(m.step, Step::Ai);
        // an install that is set up never shows it
        let mut m = OnboardingModel::default();
        m.apply_event(&state("host", false, "done"));
        assert!(!m.open);
        // older app: no step at all
        m.apply_event(&state("host", false, ""));
        assert!(!m.open);
    }

    #[test]
    fn first_run_asks_the_language_then_the_settings_then_the_role() {
        let mut m = OnboardingModel::default();
        m.apply_event(&state("host", true, "language"));
        assert!(m.open && m.step == Step::Language);
        assert_eq!(m.role, None);
        assert_eq!(m.progress(), (1, 3));
        assert_eq!(
            m.choose_language("uz"),
            Request::SettingsSet {
                patch: json!({"voice": {"stt": {"language": "uz"}}, "onboarding": "prefs"})
            }
        );
        // the saved state may come before the answer
        m.apply_event(&state("host", true, "prefs"));
        m.apply_response(&Op::ChooseLanguage, &ok("applied"));
        assert_eq!((m.step, m.busy), (Step::Prefs, false));
        // back for another language: the same step is saved again, which is no news
        m.back();
        assert_eq!(m.step, Step::Language);
        m.choose_language("ru");
        m.apply_event(&state("host", true, "prefs"));
        assert_eq!(m.step, Step::Language);
        m.apply_response(&Op::ChooseLanguage, &ok("applied"));
        assert_eq!(m.step, Step::Prefs);
        m.prefs_done();
        m.apply_response(&Op::PrefsDone, &ok("applied"));
        m.apply_event(&state("host", true, "role"));
        assert_eq!((m.step, m.role), (Step::Pick, None));
    }

    #[test]
    fn choosing_a_role_saves_it_with_the_next_step() {
        let mut m = OnboardingModel::default();
        let r = m.choose_role(Role::Host);
        assert_eq!(
            r,
            Request::SettingsSet {
                patch: json!({"role": "host", "onboarding": "basics"})
            }
        );
        assert!(m.busy);
        assert_eq!(
            m.apply_response(&Op::ChooseRole("host".into()), &ok("restart required")),
            None
        );
        assert_eq!(
            (m.step, m.role, m.busy),
            (Step::Basics, Some(Role::Host), false)
        );

        let mut m = OnboardingModel::default();
        let r = m.choose_role(Role::Client);
        assert_eq!(
            r,
            Request::SettingsSet {
                patch: json!({"role": "client", "onboarding": "pair"})
            }
        );
        m.apply_response(&Op::ChooseRole("client".into()), &ok("restart required"));
        assert_eq!(m.step, Step::Pair);
        // a refusal stays on the step and says why
        let mut m = OnboardingModel::default();
        m.step = Step::Pick;
        m.choose_role(Role::Host);
        m.apply_response(&Op::ChooseRole("host".into()), &err("cannot save"));
        assert_eq!(
            (m.step, m.error.as_str(), m.busy),
            (Step::Pick, "cannot save", false)
        );
    }

    #[test]
    fn join_ends_the_client_path_with_a_restart() {
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Client);
        m.step = Step::Pair;
        m.start();
        m.apply_response(&Op::Join, &err("This pairing link has expired"));
        assert_eq!(m.step, Step::Pair);
        assert!(m.error.contains("expired") && !m.busy);
        m.start();
        assert!(m.error.is_empty());
        m.apply_response(&Op::Join, &ok("restart required"));
        assert_eq!(m.step, Step::Done);
        assert!(m.restart_needed);
    }

    #[test]
    fn ollama_probe_fills_the_list_or_explains() {
        let mut m = OnboardingModel::default();
        m.apply_response(
            &Op::ProbeOllama,
            &Response::Models {
                models: vec!["a".into(), "b".into()],
            },
        );
        assert_eq!(m.models, vec!["a", "b"]);
        assert!(m.ollama_note.is_empty());
        m.apply_response(
            &Op::ProbeOllama,
            &err("Ollama not found at 127.0.0.1:11434 — start it or enter another URL"),
        );
        assert!(m.models.is_empty());
        assert!(m.ollama_note.starts_with("Ollama not found"));
        // an empty server says so
        m.apply_response(&Op::ProbeOllama, &Response::Models { models: vec![] });
        assert!(m.ollama_note.contains("no models"), "{}", m.ollama_note);
    }

    #[test]
    fn ai_request_checks_the_form() {
        let mut f = AiForm {
            local: false,
            preset: Preset::OpenAi,
            base_url: Preset::OpenAi.base_url().into(),
            model: "gpt-4o-mini".into(),
            key: "sk-1".into(),
        };
        assert_eq!(
            ai_request(&f).unwrap(),
            Request::AiApply {
                choice: json!({"kind": "cloud", "base_url": "https://api.openai.com/v1", "key": "sk-1", "model": "gpt-4o-mini"})
            }
        );
        f.key = "  ".into();
        assert!(ai_request(&f).unwrap_err().contains("API key"));
        f.key = "k".into();
        f.base_url = "".into();
        assert!(ai_request(&f).unwrap_err().contains("URL"));
        f.base_url = "ftp://x".into();
        assert!(ai_request(&f).unwrap_err().contains("http"));
        f.base_url = "https://x/v1".into();
        f.model = "".into();
        assert!(ai_request(&f).unwrap_err().contains("model"));
        // local: no key, and none is sent
        let l = AiForm {
            local: true,
            preset: Preset::Custom,
            base_url: OLLAMA_URL.into(),
            model: "qwen2.5:7b".into(),
            key: "left-over".into(),
        };
        let Request::AiApply { choice } = ai_request(&l).unwrap() else {
            panic!()
        };
        assert_eq!(
            choice,
            json!({"kind": "ollama", "base_url": OLLAMA_URL, "model": "qwen2.5:7b"})
        );
        assert!(!choice.to_string().contains("left-over"));
        assert_ne!(Preset::OpenRouter.base_url(), Preset::OpenAi.base_url());
        assert_eq!(Preset::Custom.base_url(), "");
    }

    #[test]
    fn apply_then_restart_then_test_then_done() {
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Host);
        m.step = Step::Ai;
        m.start();
        // the key was wrong: the provider's words, and the step stays
        let none = m.apply_response(&Op::ApplyAi, &err("Incorrect API key provided (HTTP 401)"));
        assert_eq!(none, None);
        assert_eq!(m.step, Step::Ai);
        assert!(m.error.contains("Incorrect API key") && !m.busy);
        // saved: the app has to restart for the plugins to read it
        m.start();
        let next = m.apply_response(&Op::ApplyAi, &ok("restart required"));
        assert_eq!(next, Some((Op::Restart, Request::Restart)));
        assert!(m.busy, "stays busy while the app restarts");
        // after the restart the saved step is `test`
        let mut m = OnboardingModel::default();
        m.apply_event(&state("host", false, "test"));
        assert_eq!(m.step, Step::Test);
        m.start();
        m.apply_response(
            &Op::TestAi,
            &err("the agent did not answer within 60 seconds"),
        );
        assert!(matches!(&m.test_result, Some(Err(e)) if e.contains("did not answer")));
        m.start();
        m.apply_response(&Op::TestAi, &ok("OK"));
        assert_eq!(m.test_result, Some(Ok("OK".into())));
        let r = m.finish();
        assert_eq!(
            r,
            Request::SettingsSet {
                patch: json!({"onboarding": "done"})
            }
        );
        m.apply_response(&Op::Finish, &ok("applied"));
        assert!(!m.open);
    }

    #[test]
    fn back_walks_the_path_and_clears_the_error() {
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Host);
        m.step = Step::Test;
        m.error = "x".into();
        m.back();
        assert_eq!((m.step, m.error.as_str()), (Step::Ai, ""));
        m.back();
        assert_eq!(m.step, Step::Basics);
        m.back();
        assert_eq!(m.step, Step::Pick);
        m.back();
        assert_eq!(m.step, Step::Prefs);
        m.back();
        assert_eq!(m.step, Step::Language);
        m.step = Step::Pair;
        m.back();
        assert_eq!(m.step, Step::Pick);
    }

    #[test]
    fn skipping_the_ai_and_closing_the_window() {
        let mut m = OnboardingModel::default();
        m.apply_event(&state("host", false, "ai"));
        assert_eq!(
            m.skip_ai(),
            Request::SettingsSet {
                patch: json!({"onboarding": "done"})
            }
        );
        // "later" closes it without saving; the same saved step does not reopen it
        let mut m = OnboardingModel::default();
        m.apply_event(&state("host", false, "ai"));
        m.later();
        assert!(!m.open);
        m.apply_event(&state("host", false, "ai"));
        assert!(!m.open);
        // a new step after that does
        m.apply_event(&state("host", false, "test"));
        assert!(m.open && m.step == Step::Test);
    }

    #[test]
    fn basics_started_live_go_straight_to_the_ai_step() {
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Host);
        m.step = Step::Basics;
        m.install_basics();
        let next = m.apply_response(&Op::Basics, &ok("installed secrets, ai, starting them"));
        assert_eq!(next, Some((Op::BasicsSaved(false), save_step("ai"))));
    }

    #[test]
    fn basics_install_then_restart_into_the_ai_step() {
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Host);
        m.step = Step::Basics;
        assert_eq!(m.install_basics(), Request::StoreBase);
        assert!(m.busy);
        let next = m.apply_response(
            &Op::Basics,
            &ok("installed secrets, ai; restart Vynkor to run them. Not in the store yet: chats"),
        );
        assert_eq!(next, Some((Op::BasicsSaved(true), save_step("ai"))));
        assert!(m.basics_note.contains("chats"));
        let next = m.apply_response(&Op::BasicsSaved(true), &ok("applied"));
        assert_eq!(next, Some((Op::Restart, Request::Restart)));
        assert!(m.busy, "the window waits for the restart");
    }

    #[test]
    fn basics_already_there_go_straight_on_and_failures_stay() {
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Host);
        m.step = Step::Basics;
        m.install_basics();
        let next = m.apply_response(&Op::Basics, &ok("nothing to install"));
        assert_eq!(next, Some((Op::BasicsSaved(false), save_step("ai"))));
        assert_eq!(
            m.apply_response(&Op::BasicsSaved(false), &ok("applied")),
            None
        );
        assert_eq!((m.step, m.busy), (Step::Ai, false));
        m.back();
        assert_eq!(m.step, Step::Basics);

        // a failure half way: the error shows; what did install already runs
        m.install_basics();
        m.apply_response(
            &Op::Basics,
            &err("installed ai, starting it. Failed: agent: network error"),
        );
        assert_eq!((m.step, m.busy), (Step::Basics, false));
        assert!(m.error.contains("Failed"));
        assert_eq!(m.skip_basics(), (Op::BasicsSaved(false), save_step("ai")));
        // no hot-load (no config file): skipping restarts for what did install
        m.install_basics();
        m.apply_response(
            &Op::Basics,
            &err("installed ai; restart Vynkor to run it. Failed: agent: network error"),
        );
        assert_eq!(m.skip_basics(), (Op::BasicsSaved(true), save_step("ai")));
        // never tried: skipping saves the step without a restart
        let mut m = OnboardingModel::default();
        m.role = Some(Role::Host);
        assert_eq!(m.skip_basics(), (Op::BasicsSaved(false), save_step("ai")));
    }
}
