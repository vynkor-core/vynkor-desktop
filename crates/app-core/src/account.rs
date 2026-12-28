//! the Vynkor account: signing in through the browser (a device code the
//! person confirms on the site), the balance, and «Vynkor AI» for the
//! assistant. Plans and payments are on the site only. The token is a secret: it lives in `account.json` (0600) in the
//! app's data dir and in the `ai` plugin's file once Vynkor AI is on, and it
//! never goes to the window.
//!
//! The server: `VYNKOR_CLOUD_URL` when the app starts, else `VYNKOR_CLOUD_URL`
//! at build time, else [`DEFAULT_SERVER`]. An empty `VYNKOR_CLOUD_URL` turns
//! accounts off.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ai_setup::AiChoice;

/// the model name Vynkor AI answers to (the server picks the real one)
pub const MODEL: &str = "vynkor-ai";

/// the Vynkor server the releases use
pub const DEFAULT_SERVER: &str = "https://vynkor.win";

/// the server to sign in with, if any
pub fn built_in_server() -> Option<String> {
    std::env::var("VYNKOR_CLOUD_URL")
        .ok()
        .or_else(|| option_env!("VYNKOR_CLOUD_URL").map(str::to_string))
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .or_else(|| Some(DEFAULT_SERVER.to_string()))
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Saved {
    server: String,
    token: String,
    #[serde(default)]
    email: String,
}

#[derive(Debug, Clone)]
struct Linking {
    code: String,
    url: String,
}

type Opener = Arc<dyn Fn(&str) + Send + Sync>;

pub struct Account {
    path: PathBuf,
    server: Option<String>,
    http: reqwest::Client,
    linking: Mutex<Option<Linking>>,
    /// bumped by every start and cancel: an old poller sees it and stops
    generation: Mutex<u64>,
    /// what went wrong last, in words for the window
    error: Mutex<String>,
    open: Opener,
}

pub(crate) fn open_in_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        tracing::warn!(%e, "cannot open the browser");
    }
}

fn valid_verification_url(server: &str, link: &str, code: &str) -> bool {
    let (Ok(base), Ok(url)) = (url::Url::parse(server), url::Url::parse(link)) else {
        return false;
    };
    let local = url
        .host_str()
        .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"));
    !code.is_empty()
        && url.origin() == base.origin()
        && (url.scheme() == "https" || (local && url.scheme() == "http"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.path() == "/link"
        && url.query_pairs().count() == 1
        && url.query_pairs().any(|(k, v)| k == "code" && v == code)
}

fn device_name() -> String {
    let host = std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty());
    match host {
        Some(h) => format!("Vynkor on {h}"),
        None => "Vynkor desktop".into(),
    }
}

fn unreachable(e: impl std::fmt::Display) -> String {
    tracing::warn!(%e, "account server");
    "The Vynkor server is not reachable. Check the internet and try again".into()
}

/// the server's own error message, else the status
async fn refusal(resp: reqwest::Response) -> String {
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    v.pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("The Vynkor server answered {status}"))
}

impl Account {
    pub fn new(data_dir: &Path) -> Account {
        Account::with(data_dir, built_in_server(), Arc::new(open_in_browser))
    }

    fn with(data_dir: &Path, server: Option<String>, open: Opener) -> Account {
        vynkor::utils::tls::install_crypto_provider();
        Account {
            path: data_dir.join("account.json"),
            server,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap_or_default(),
            linking: Mutex::new(None),
            generation: Mutex::new(0),
            error: Mutex::new(String::new()),
            open,
        }
    }

    /// a token of the server this app talks to
    fn session(&self) -> Option<Saved> {
        self.saved()
            .filter(|s| Some(&s.server) == self.server.as_ref())
    }

    pub fn is_signed_in(&self) -> bool {
        self.session().is_some()
    }

    /// leave for this computer to use Vynkor Relay; the error is for the window
    pub async fn relay_pass(&self, host_id: &str) -> Result<crate::relay::Pass, String> {
        let s = self
            .session()
            .ok_or("Sign in to Vynkor in Settings → Account to use Relay.")?;
        let resp = self
            .http
            .post(format!("{}/api/account/relay", s.server))
            .bearer_auth(&s.token)
            .json(&json!({ "host_id": host_id }))
            .send()
            .await
            .map_err(unreachable)?;
        if !resp.status().is_success() {
            return Err(refusal(resp).await);
        }
        resp.json().await.map_err(unreachable)
    }

    fn saved(&self) -> Option<Saved> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn save(&self, s: &Saved) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(serde_json::to_string(s)?.as_bytes())?;
        }
        std::fs::rename(&tmp, &self.path)
    }

    fn forget(&self) {
        let _ = std::fs::remove_file(&self.path);
    }

    fn set_error(&self, e: impl Into<String>) {
        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.into();
    }

    fn take_generation(&self) -> u64 {
        let mut g = self.generation.lock().unwrap_or_else(|p| p.into_inner());
        *g += 1;
        *g
    }

    fn current_generation(&self) -> u64 {
        *self.generation.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// what the Account card shows; asks the server for the balance when signed in
    pub async fn view(&self) -> Value {
        let saved = self.saved();
        let mut me = Value::Null;
        if let Some(s) = &saved {
            match self
                .http
                .get(format!("{}/api/me", s.server))
                .bearer_auth(&s.token)
                .send()
                .await
            {
                Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                    // revoked on the site: this computer is signed out
                    self.forget();
                    self.set_error("This computer was signed out on the site. Sign in again");
                    return self.shape(None, Value::Null);
                }
                Ok(r) if r.status().is_success() => {
                    me = r.json().await.unwrap_or(Value::Null);
                    self.set_error("");
                }
                Ok(r) => self.set_error(refusal(r).await),
                Err(e) => self.set_error(unreachable(e)),
            }
        }
        self.shape(saved.as_ref(), me)
    }

    fn shape(&self, saved: Option<&Saved>, me: Value) -> Value {
        let linking = self
            .linking
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        json!({
            "configured": self.server.is_some() || saved.is_some(),
            "server": saved.map(|s| s.server.clone()).or_else(|| self.server.clone()).unwrap_or_default(),
            "signed_in": saved.is_some(),
            "email": saved.map(|s| s.email.clone()).unwrap_or_default(),
            "linking": linking.map(|l| json!({"code": l.code, "url": l.url})),
            "me": me,
            "error": self.error.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        })
    }

    /// A browser retry must keep the QR and the running poller in sync.
    fn reopen(&self) -> Option<Value> {
        let pending = self
            .linking
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()?;
        (self.open)(&pending.url);
        Some(self.shape(None, Value::Null))
    }

    /// starts the device sign-in and opens the browser; a background task waits
    /// for the person to confirm and saves the token
    pub async fn sign_in(self: &Arc<Self>) -> Result<Value, String> {
        if let Some(view) = self.reopen() {
            return Ok(view);
        }
        let generation = self.take_generation();
        let Some(server) = self.server.clone() else {
            return Err("Vynkor accounts are not set up in this build".into());
        };
        let r = self
            .http
            .post(format!("{server}/api/device/start"))
            .json(&json!({"name": device_name()}))
            .send()
            .await
            .map_err(unreachable)?;
        if !r.status().is_success() {
            return Err(refusal(r).await);
        }
        let v: Value = r.json().await.map_err(unreachable)?;
        let (Some(device_code), Some(code), Some(url)) = (
            v["device_code"].as_str(),
            v["user_code"].as_str(),
            v["verification_url_complete"].as_str(),
        ) else {
            return Err("The Vynkor server gave an unexpected answer".into());
        };
        let interval = Duration::from_secs(v["interval"].as_u64().unwrap_or(3).clamp(1, 30));
        let until = Instant::now()
            + Duration::from_secs(v["expires_in"].as_u64().unwrap_or(600).clamp(1, 3600));
        if !valid_verification_url(&server, url, code) || device_code.is_empty() {
            return Err("Invalid Vynkor verification link".into());
        }
        let guard = self.generation.lock().unwrap_or_else(|p| p.into_inner());
        if *guard != generation {
            return Ok(self.shape(self.saved().as_ref(), Value::Null));
        }
        *self.linking.lock().unwrap_or_else(|p| p.into_inner()) = Some(Linking {
            code: code.into(),
            url: url.into(),
        });
        self.set_error("");
        drop(guard);
        (self.open)(url);
        let me = self.clone();
        let device_code = device_code.to_string();
        tokio::spawn(async move {
            me.wait(server, device_code, generation, interval, until)
                .await
        });
        Ok(self.shape(None, Value::Null))
    }

    async fn wait(
        &self,
        server: String,
        device_code: String,
        generation: u64,
        interval: Duration,
        until: Instant,
    ) {
        let still = || self.current_generation() == generation;
        let finish = |error: &str| {
            if still() {
                *self.linking.lock().unwrap_or_else(|p| p.into_inner()) = None;
                self.set_error(error);
            }
        };
        while still() && Instant::now() < until {
            tokio::time::sleep(interval).await;
            if !still() {
                return;
            }
            let r = self
                .http
                .post(format!("{server}/api/device/poll"))
                .json(&json!({"device_code": device_code}))
                .send()
                .await;
            let v: Value = match r {
                Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
                Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => {
                    return finish("The sign-in expired. Start again");
                }
                // a hiccup: keep waiting
                _ => continue,
            };
            match v["status"].as_str() {
                Some("ok") => {
                    let saved = Saved {
                        server: server.clone(),
                        token: v["token"].as_str().unwrap_or_default().to_string(),
                        email: v["email"].as_str().unwrap_or_default().to_string(),
                    };
                    if saved.token.is_empty() {
                        return finish("The Vynkor server gave an unexpected answer");
                    }
                    let guard = self.generation.lock().unwrap_or_else(|p| p.into_inner());
                    if *guard != generation {
                        return;
                    }
                    let saved = self.save(&saved);
                    drop(guard);
                    return match saved {
                        Ok(()) => {
                            tracing::info!("signed in to Vynkor");
                            finish("")
                        }
                        Err(e) => finish(&format!("Cannot save the sign-in: {e}")),
                    };
                }
                Some("denied") => return finish("The sign-in was cancelled on the site"),
                Some("expired") => return finish("The sign-in expired. Start again"),
                _ => {}
            }
        }
        finish("The sign-in expired. Start again");
    }

    pub fn cancel(&self) -> Value {
        self.take_generation();
        *self.linking.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.set_error("");
        self.shape(self.saved().as_ref(), Value::Null)
    }

    pub async fn sign_out(&self) -> Value {
        self.cancel();
        if let Some(s) = self.saved() {
            // revoke it there too; signed out here even when the server is away
            let _ = self
                .http
                .post(format!("{}/api/logout", s.server))
                .bearer_auth(&s.token)
                .send()
                .await;
        }
        self.forget();
        self.set_error("");
        self.shape(None, Value::Null)
    }

    /// the server's usage by day and the latest requests
    pub async fn usage(&self, days: u32, tz: i32) -> Result<Value, String> {
        let query = [
            ("days", days.clamp(1, 90).to_string()),
            ("tz", tz.to_string()),
        ];
        self.read("/api/usage", &query).await
    }

    /// the user's cloud server and the devices signed in to the account; nothing
    /// when signed out
    pub async fn cloud(&self) -> Result<Value, String> {
        if self.saved().is_none() {
            return Ok(json!({ "devices": [], "server": null }));
        }
        let (devices, me) = tokio::try_join!(
            self.read("/api/account/devices", &[]),
            self.read("/api/me", &[])
        )?;
        Ok(json!({ "devices": devices["devices"], "server": me["hosting"]["server"] }))
    }

    /// a page of the server's API for the signed-in account
    async fn read(&self, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
        let s = self.saved().ok_or("Sign in first")?;
        let r = self
            .http
            .get(format!("{}{path}", s.server))
            .query(query)
            .bearer_auth(&s.token)
            .send()
            .await
            .map_err(unreachable)?;
        if !r.status().is_success() {
            return Err(refusal(r).await);
        }
        r.json().await.map_err(unreachable)
    }

    /// opens the server page or the account page, optionally at a section
    pub fn open_site(&self, section: &str) -> Result<(), String> {
        let server = self
            .saved()
            .map(|s| s.server)
            .or_else(|| self.server.clone())
            .ok_or("Vynkor accounts are not set up in this build")?;
        if section == "server" {
            (self.open)(&format!("{server}/server"));
            return Ok(());
        }
        let anchor = if !section.is_empty()
            && section
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            format!("#{section}")
        } else {
            String::new()
        };
        (self.open)(&format!("{server}/account{anchor}"));
        Ok(())
    }

    /// the cloud AI setup that uses this account
    pub fn ai_choice(&self) -> Option<AiChoice> {
        self.saved().map(|s| AiChoice::Cloud {
            base_url: format!("{}/v1", s.server),
            key: s.token,
            model: MODEL.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::{Json, Router};

    #[test]
    fn verification_qr_accepts_only_the_server_and_public_user_code() {
        let origin = "https://vynkor.win";
        assert!(valid_verification_url(
            origin,
            "https://vynkor.win/link?code=AB",
            "AB"
        ));
        for link in [
            "https://other.example/link?code=AB",
            "https://vynkor.win/link?code=CD",
            "https://vynkor.win/link?code=AB&device_code=private",
            "https://vynkor.win/link?code=AB#extra",
        ] {
            assert!(!valid_verification_url(origin, link, "AB"));
        }
    }

    #[test]
    fn reopening_keeps_the_same_public_link_and_cancel_clears_it() {
        let d = tempfile::tempdir().unwrap();
        let (a, opened) = account(d.path(), Some("https://vynkor.win".into()));
        let url = "https://vynkor.win/link?code=TEST";
        *a.linking.lock().unwrap() = Some(Linking {
            code: "TEST".into(),
            url: url.into(),
        });
        assert_eq!(a.reopen().unwrap()["linking"]["code"], "TEST");
        assert_eq!(opened.lock().unwrap().as_slice(), [url]);
        assert!(a.cancel()["linking"].is_null());
        assert!(a.reopen().is_none());
    }

    async fn server() -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/api/device/start",
                post(move || async move {
                    Json(json!({"device_code": "DC", "user_code": "ABCD-EFGH",
                        "verification_url_complete": format!("http://{addr}/link?code=ABCD-EFGH"),
                        "interval": 1, "expires_in": 60}))
                }),
            )
            .route(
                "/api/device/poll",
                post(|| async {
                    Json(json!({"status": "ok", "token": "vc_SECRET", "email": "a@b.c"}))
                }),
            )
            .route(
                "/api/me",
                get(|h: axum::http::HeaderMap| async move {
                    if h["authorization"] == "Bearer vc_SECRET" {
                        (
                            axum::http::StatusCode::OK,
                            Json(json!({"credits": 900, "plan": "trial",
                                "hosting": {"server": {"state": "running"}}})),
                        )
                    } else {
                        (axum::http::StatusCode::UNAUTHORIZED, Json(json!({})))
                    }
                }),
            )
            .route(
                "/api/account/devices",
                get(|| async { Json(json!({"devices": [{"name": "Phone"}], "email": "a@b.c"})) }),
            )
            .route(
                "/api/usage",
                get(|q: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    Json(json!({"days": [{"day": 0, "calls": q.get("days").cloned().unwrap_or_default()}], "tz": q.get("tz").cloned()}))
                }),
            )
            .route(
                "/api/logout",
                post(|| async { axum::http::StatusCode::NO_CONTENT }),
            );
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn account(dir: &Path, server: Option<String>) -> (Arc<Account>, Arc<Mutex<Vec<String>>>) {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let o = opened.clone();
        let a = Account::with(
            dir,
            server,
            Arc::new(move |u: &str| o.lock().unwrap().push(u.to_string())),
        );
        (Arc::new(a), opened)
    }

    #[tokio::test]
    async fn signs_in_through_the_browser_and_shows_the_balance() {
        let d = tempfile::tempdir().unwrap();
        let (a, opened) = account(d.path(), Some(server().await));
        assert_eq!(a.view().await["signed_in"], false);
        let v = a.sign_in().await.unwrap();
        assert_eq!(v["linking"]["code"], "ABCD-EFGH");
        assert_eq!(
            opened.lock().unwrap()[0],
            format!("{}/link?code=ABCD-EFGH", a.server.as_deref().unwrap())
        );
        for _ in 0..40 {
            if a.saved().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let v = a.view().await;
        assert_eq!(v["signed_in"], true);
        assert_eq!(v["email"], "a@b.c");
        assert_eq!(v["me"]["credits"], 900);
        assert!(v["linking"].is_null());
        // the token never goes to the window
        assert!(!v.to_string().contains("vc_SECRET"), "{v}");
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(d.path().join("account.json"))
                .unwrap()
                .permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        let Some(AiChoice::Cloud {
            base_url,
            key,
            model,
        }) = a.ai_choice()
        else {
            panic!()
        };
        assert!(base_url.ends_with("/v1"));
        assert_eq!((key.as_str(), model.as_str()), ("vc_SECRET", MODEL));

        let c = a.cloud().await.unwrap();
        assert_eq!(c["devices"][0]["name"], "Phone");
        assert_eq!(c["server"]["state"], "running");
        assert!(c["email"].is_null(), "only what the screen needs");
        let u = a.usage(7, 300).await.unwrap();
        assert_eq!(
            (u["days"][0]["calls"].as_str(), u["tz"].as_str()),
            (Some("7"), Some("300"))
        );
        a.open_site("").unwrap();
        assert!(opened.lock().unwrap()[1].ends_with("/account"));
        a.open_site("topups").unwrap();
        assert!(opened.lock().unwrap()[2].ends_with("/account#topups"));
        // nothing but a plain name gets into the address
        a.open_site("x\"><script>").unwrap();
        assert!(opened.lock().unwrap()[3].ends_with("/account"));

        let v = a.sign_out().await;
        assert_eq!(v["signed_in"], false);
        assert!(a.ai_choice().is_none());
    }

    #[tokio::test]
    async fn a_token_revoked_on_the_site_signs_out_here() {
        let d = tempfile::tempdir().unwrap();
        let (a, _) = account(d.path(), Some(server().await));
        a.save(&Saved {
            server: a.server.clone().unwrap(),
            token: "vc_OLD".into(),
            email: "a@b.c".into(),
        })
        .unwrap();
        let v = a.view().await;
        assert_eq!(v["signed_in"], false);
        assert!(v["error"].as_str().unwrap().contains("signed out"));
        assert!(!d.path().join("account.json").exists());
    }

    #[tokio::test]
    async fn cancel_stops_waiting_and_no_server_means_not_offered() {
        let d = tempfile::tempdir().unwrap();
        let (a, _) = account(d.path(), None);
        assert_eq!(a.view().await["configured"], false);
        assert!(a.sign_in().await.is_err());

        let (a, _) = account(d.path(), Some(server().await));
        a.sign_in().await.unwrap();
        let v = a.cancel();
        assert!(v["linking"].is_null());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // the poller saw the cancel and saved nothing
        assert!(a.saved().is_none());
    }

    #[tokio::test]
    async fn an_unreachable_server_keeps_the_sign_in() {
        let d = tempfile::tempdir().unwrap();
        let (a, _) = account(d.path(), Some("http://127.0.0.1:9".into()));
        a.save(&Saved {
            server: "http://127.0.0.1:9".into(),
            token: "vc_X".into(),
            email: "a@b.c".into(),
        })
        .unwrap();
        let v = a.view().await;
        assert_eq!(v["signed_in"], true);
        assert!(v["me"].is_null());
        assert!(v["error"].as_str().unwrap().contains("not reachable"));
    }
}

mod nearby;
pub use nearby::listen_for_phones;
