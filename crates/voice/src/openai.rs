//! what the OpenAI-compatible stt and tts share: the API key source and one
//! POST with a single retry on 401. The provider traits are blocking (they
//! run in `spawn_blocking`), so each request runs on the current tokio
//! runtime through `Handle::block_on`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use reqwest::header::CONTENT_TYPE;
use reqwest::{RequestBuilder, StatusCode};
use tokio::runtime::Handle;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// longest server error message quoted back
const DETAIL_MAX: usize = 200;

/// where the API key comes from. Blocking; never called inside `block_on`
pub trait KeySource: Send + Sync {
    /// None: send no `Authorization` header. `refresh`: the last key was
    /// refused, fetch it again instead of using a cached one
    fn key(&self, refresh: bool) -> anyhow::Result<Option<String>>;
}

/// a local server without auth
pub struct NoKey;

impl KeySource for NoKey {
    fn key(&self, _refresh: bool) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

pub(crate) struct Endpoint {
    /// "stt" or "tts", for errors
    side: &'static str,
    base_url: String,
    key: Arc<dyn KeySource>,
    http: reqwest::Client,
}

pub(crate) struct Reply {
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // the key never shows: only where it comes from would, and that is opaque
        f.debug_struct("Endpoint")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl Endpoint {
    pub fn new(side: &'static str, base_url: &str, key: Arc<dyn KeySource>) -> Endpoint {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .build()
            .expect("a reqwest client with timeouts only");
        Endpoint {
            side,
            base_url: base_url.trim_end_matches('/').to_string(),
            key,
            http,
        }
    }

    /// blocking POST to `{base_url}/{path}`; a 401 fetches the key again and
    /// retries once. `build` adds the body, so it runs once per attempt
    pub fn post(
        &self,
        path: &str,
        build: &dyn Fn(RequestBuilder) -> RequestBuilder,
    ) -> anyhow::Result<Reply> {
        let url = format!("{}/{path}", self.base_url);
        let what = format!("{} openai: POST {url}", self.side);
        let rt = Handle::try_current().map_err(|_| anyhow!("{what}: no tokio runtime"))?;
        let mut refresh = false;
        loop {
            let key = self
                .key
                .key(refresh)
                .with_context(|| format!("{what}: reading the API key"))?;
            let mut req = build(self.http.post(&url));
            if let Some(k) = key {
                // bearer_auth marks the header sensitive: it never prints
                req = req.bearer_auth(k);
            }
            let (status, content_type, body) = rt
                .block_on(async {
                    let resp = req.send().await?;
                    let ct = resp
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    Ok::<_, reqwest::Error>((resp.status(), ct, resp.bytes().await?))
                })
                .map_err(|e| anyhow!("{what} → {}", transport_error(e)))?;
            if status == StatusCode::UNAUTHORIZED && !refresh {
                refresh = true;
                continue;
            }
            if !status.is_success() {
                // a 401 body may quote part of the key back
                let detail = (status != StatusCode::UNAUTHORIZED)
                    .then(|| server_message(&body))
                    .flatten()
                    .map(|m| format!(": {m}"))
                    .unwrap_or_default();
                anyhow::bail!("{what} → {status}{detail}");
            }
            return Ok(Reply {
                content_type,
                body: body.to_vec(),
            });
        }
    }
}

fn transport_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        return "timed out".into();
    }
    if e.is_connect() {
        return "could not connect".into();
    }
    // the url is already in the message prefix
    format!("{:#}", anyhow::Error::from(e.without_url()))
}

/// `{"error": {"message": …}}` (OpenAI) or `{"detail": …}` (some local
/// servers), cut short
fn server_message(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let m = v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .or_else(|| v["detail"].as_str())?;
    Some(m.chars().take(DETAIL_MAX).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_messages_are_read_and_cut() {
        let m = server_message(br#"{"error":{"message":"model not found"}}"#);
        assert_eq!(m.as_deref(), Some("model not found"));
        assert_eq!(
            server_message(br#"{"detail":"bad voice"}"#).as_deref(),
            Some("bad voice")
        );
        let long = format!(r#"{{"error":"{}"}}"#, "x".repeat(500));
        assert_eq!(server_message(long.as_bytes()).unwrap().len(), DETAIL_MAX);
        assert_eq!(server_message(b"<html>"), None);
    }
}
