//! the AI wizard's backend: check a cloud key or an Ollama server, then point
//! the `ai` and `agent` plugins at it. The `ai` plugin reads the key from the
//! environment variable `VYNKOR_AI_KEY` (its secrets vault is per caller, so the
//! desktop cannot fill it); the key is written to the plugin's own drop-in file
//! (0600) and nowhere else.
//!
//! A kernel reads plugin env once at start, so the plugin files are rewritten
//! here and the app restarts to pick them up; `AiTest` then asks the agent a
//! question to see that the whole chain answers.

use serde::Deserialize;

use crate::config::LoadedConfig;

/// the environment variable the `ai` plugin reads the key from (its `api_key_env` handle)
pub const KEY_NAME: &str = "VYNKOR_AI_KEY";
/// Ollama needs no key but the `ai` plugin wants one to exist: this placeholder
/// lives under its own name so it never replaces a cloud key
pub const OLLAMA_KEY_NAME: &str = "VYNKOR_OLLAMA_KEY";

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AiChoice {
    /// any OpenAI-compatible service
    Cloud {
        base_url: String,
        key: String,
        model: String,
    },
    Ollama {
        base_url: String,
        model: String,
    },
}

fn root_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    b.strip_suffix("/v1")
        .unwrap_or(b)
        .trim_end_matches('/')
        .to_string()
}

fn v1_url(base: &str) -> String {
    format!("{}/v1", root_url(base))
}

/// `host:port` of a URL
fn authority(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or(rest).to_string()
}

fn client(secs: u64) -> Result<reqwest::Client, String> {
    vynkor::utils::tls::install_crypto_provider();
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(secs))
        .build()
        .map_err(|e| e.to_string())
}

/// the models an Ollama server offers
pub async fn ollama_models(base_url: &str) -> Result<Vec<String>, String> {
    let root = root_url(base_url);
    let absent = || {
        format!(
            "Ollama not found at {} — start it or enter another URL",
            authority(&root)
        )
    };
    let resp = client(5)?
        .get(format!("{root}/api/tags"))
        .send()
        .await
        .map_err(|_| absent())?;
    if !resp.status().is_success() {
        return Err(absent());
    }
    let v: serde_json::Value = resp.json().await.map_err(|_| absent())?;
    Ok(v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

/// one "Reply with OK" request straight to the provider, 30 s at most; the
/// error is the provider's own text, never the key
pub async fn probe_chat(base_url: &str, key: &str, model: &str) -> Result<(), String> {
    let url = format!("{}/chat/completions", v1_url(base_url));
    let scrub = |s: &str| {
        if key.is_empty() {
            s.to_string()
        } else {
            s.replace(key, "***")
        }
    };
    let resp = client(30)?
        .post(&url)
        .bearer_auth(key)
        .json(&serde_json::json!({
            "model": model,
            "messages": [{"role": "user", "content": "Reply with OK"}],
            "max_tokens": 16,
        }))
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "the provider did not answer within 30 seconds".to_string()
            } else {
                scrub(&format!(
                    "cannot reach {}: {}",
                    authority(&url),
                    e.without_url()
                ))
            }
        })?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let text = resp.text().await.unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let msg = v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .or_else(|| v["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| text.chars().take(200).collect());
    Err(scrub(&format!("{msg} (HTTP {})", status.as_u16())))
}

pub(crate) type Env = Vec<String>;

pub(crate) fn env_get<'a>(env: &'a [String], key: &str) -> Option<&'a str> {
    env.iter()
        .find_map(|e| e.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
}

pub(crate) fn env_set(env: &mut Env, key: &str, value: &str) {
    let line = format!("{key}={value}");
    match env.iter_mut().find(|e| e.split('=').next() == Some(key)) {
        Some(slot) => *slot = line,
        None => env.push(line),
    }
}

/// adds `item` to a comma list unless it is there
pub(crate) fn list_add(env: &mut Env, key: &str, item: &str) {
    let cur = env_get(env, key).unwrap_or("").to_string();
    if cur.split(',').any(|i| i.trim() == item) {
        return;
    }
    let next = if cur.trim().is_empty() {
        item.to_string()
    } else {
        format!("{cur},{item}")
    };
    env_set(env, key, &next);
}

/// a plugin drop-in file, parsed
pub(crate) struct Def {
    pub(crate) path: std::path::PathBuf,
    original: String,
    /// the mode it had; the one it is written with
    original_mode: u32,
    pub(crate) mode: u32,
    pub(crate) doc: serde_yaml::Value,
}

impl Def {
    pub(crate) fn env(&self) -> Result<Env, String> {
        match self.doc.get("env") {
            None | Some(serde_yaml::Value::Null) => Ok(vec![]),
            Some(serde_yaml::Value::Sequence(s)) => s
                .iter()
                .map(|v| v.as_str().map(str::to_string))
                .collect::<Option<Env>>()
                .ok_or_else(|| {
                    format!(
                        "{}: `env` holds something that is not text",
                        self.path.display()
                    )
                }),
            Some(_) => Err(format!("{}: `env` is not a list", self.path.display())),
        }
    }

    pub(crate) fn edit(&mut self, f: impl FnOnce(&mut Env)) -> Result<(), String> {
        let mut env = self.env()?;
        f(&mut env);
        let path = self.path.display().to_string();
        let map = self
            .doc
            .as_mapping_mut()
            .ok_or_else(|| format!("{path} is not a plugin definition"))?;
        map.insert(
            "env".into(),
            serde_yaml::Value::Sequence(env.into_iter().map(Into::into).collect()),
        );
        Ok(())
    }
}

/// `<plugins dir>/<id>.yaml`, which must exist: a plugin declared inside the
/// main config is not ours to rewrite
pub(crate) fn load_def(cfg: &LoadedConfig, id: &str) -> Result<Def, String> {
    if !cfg.kernel.plugins.iter().any(|p| p.id == id) {
        return Err(format!("the `{id}` plugin is not set up on this computer"));
    }
    let dir = cfg
        .kernel
        .plugins_dir
        .clone()
        .unwrap_or_else(|| cfg.path.with_file_name("plugins.d"));
    let path = dir.join(format!("{id}.yaml"));
    let original = std::fs::read_to_string(&path).map_err(|_| {
        format!(
            "the `{id}` plugin is declared in the main config; move it to {} to use the wizard",
            path.display()
        )
    })?;
    let doc = serde_yaml::from_str(&original).map_err(|e| format!("{}: {e}", path.display()))?;
    let original_mode = std::fs::metadata(&path).map_or(0o600, |m| {
        std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777
    });
    Ok(Def {
        path,
        original,
        original_mode,
        mode: original_mode,
        doc,
    })
}

pub(crate) fn write_atomic(path: &std::path::Path, body: &str, mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let written = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        // a file that existed keeps its mode unless it is to hold a key
        std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        // the temp file may hold the key
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// the host to allow in the network plugin: no port, no brackets
pub(crate) fn allowed_host(base: &str) -> Option<String> {
    let url = url::Url::parse(&root_url(base)).ok()?;
    match url.host()? {
        url::Host::Domain(d) => Some(d.to_string()),
        url::Host::Ipv4(a) => Some(a.to_string()),
        url::Host::Ipv6(a) => Some(a.to_string()),
    }
}

/// removes the entries of a JSON list in `key` that use `key_env` with another
/// `base_url`: one key is for one provider
fn drop_entries_of_other_provider(env: &mut Env, key: &str, key_env: &str, base_url: &str) {
    let Some(mut list) =
        env_get(env, key).and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(s).ok())
    else {
        return;
    };
    let before = list.len();
    list.retain(|m| !(m["api_key_env"] == key_env && m["base_url"] != base_url));
    if list.len() != before {
        env_set(env, key, &serde_json::Value::Array(list).to_string());
    }
}

/// checks the choice, then writes the plugin configs and the secret. Any
/// failure leaves the files as they were
pub async fn apply(cfg: &LoadedConfig, choice: &AiChoice) -> Result<(), String> {
    apply_then(cfg, choice, || Ok(())).await
}

/// `apply`, then `commit` (saving the settings that go with it). When `commit`
/// fails the plugin files go back to what they were
pub async fn apply_then(
    cfg: &LoadedConfig,
    choice: &AiChoice,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let (base, model, key) = match choice {
        AiChoice::Cloud {
            base_url,
            key,
            model,
        } => (base_url.trim(), model.trim(), Some(key.as_str())),
        AiChoice::Ollama { base_url, model } => (base_url.trim(), model.trim(), None),
    };
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("the URL must start with http:// or https://".into());
    }
    if model.is_empty() {
        return Err("choose a model".into());
    }
    if key.is_some_and(|k| k.trim().is_empty()) {
        return Err("enter the API key".into());
    }

    // the provider answers before anything is written
    match key {
        Some(k) => probe_chat(base, k, model).await?,
        None => {
            let models = ollama_models(base).await?;
            if !models.iter().any(|m| m == model) {
                return Err(format!("{model} is not on this Ollama server"));
            }
        }
    }

    // every plugin the chain needs, named together; read after the probe so a
    // slow provider cannot leave us holding stale copies
    let mut missing = vec![];
    let mut defs = vec![];
    for id in ["ai", "agent"] {
        match load_def(cfg, id) {
            Ok(d) => defs.push((id, d)),
            Err(e) => missing.push(e),
        }
    }
    let net = if key.is_none() {
        match load_def(cfg, "network") {
            Ok(d) => Some(d),
            Err(e) => {
                missing.push(e);
                None
            }
        }
    } else {
        None
    };
    if !missing.is_empty() {
        return Err(missing.join("; "));
    }

    let v1 = v1_url(base);
    let key_env = if key.is_some() {
        KEY_NAME
    } else {
        OLLAMA_KEY_NAME
    };
    let mut files: Vec<Def> = vec![];
    for (id, mut def) in defs {
        if id == "ai" {
            // it holds the key now
            def.mode = 0o600;
            def.edit(|env| {
                list_add(env, "AI_PLUGIN_ALLOWED_KEY_ENVS", key_env);
                // ollama ignores the key, but the ai plugin wants one to exist
                env_set(env, key_env, key.unwrap_or("ollama"));
                // a key belongs to one provider: what was bound to it for
                // another base URL must not be sent this one's key (or the reverse)
                for list in ["AI_PLUGIN_MODELS", "AI_PLUGIN_DISCOVERY"] {
                    drop_entries_of_other_provider(env, list, key_env, &v1);
                }
                let mut models: Vec<serde_json::Value> = env_get(env, "AI_PLUGIN_MODELS")
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                models.retain(|m| m["id"] != model);
                for m in &mut models {
                    m["is_default"] = false.into();
                }
                models.push(serde_json::json!({
                    "id": model,
                    "provider": "openai",
                    "base_url": v1,
                    "api_key_env": key_env,
                    "is_default": true,
                }));
                env_set(
                    env,
                    "AI_PLUGIN_MODELS",
                    &serde_json::Value::Array(models).to_string(),
                );
            })?;
        } else {
            def.edit(|env| {
                env_set(env, "AGENT_PLUGIN_AI_PROVIDER", "openai");
                env_set(env, "AGENT_PLUGIN_AI_BASE_URL", &v1);
                env_set(env, "AGENT_PLUGIN_AI_MODEL", model);
                env_set(env, "AGENT_PLUGIN_AI_API_KEY_ENV", key_env);
            })?;
        }
        files.push(def);
    }
    if let Some(mut def) = net {
        // the network plugin refuses private addresses unless they are listed
        let host = allowed_host(base).ok_or("the URL has no host")?;
        def.edit(|env| list_add(env, "NETWORK_PLUGIN_ALLOWED_HOSTS", &host))?;
        files.push(def);
    }

    let mut written: Vec<&Def> = vec![];
    let mut failure = None;
    for def in &files {
        let body = serde_yaml::to_string(&def.doc).map_err(|e| e.to_string())?;
        match write_atomic(&def.path, &body, def.mode) {
            Ok(()) => written.push(def),
            Err(e) => {
                failure = Some(format!("cannot write {}: {e}", def.path.display()));
                break;
            }
        }
    }
    let failure = failure.or_else(|| commit().err());
    if let Some(msg) = failure {
        for def in written {
            let _ = write_atomic(&def.path, &def.original, def.original_mode);
        }
        return Err(msg);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Request;
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use std::path::Path;

    const KEY: &str = "sk-test-0123456789";

    /// ollama (`/api/tags`) and an OpenAI-style service (`/v1/chat/completions`)
    /// that only accepts `KEY`
    async fn stub() -> String {
        let app = Router::new()
            .route(
                "/api/tags",
                get(|| async {
                    Json(json!({"models": [{"name": "qwen2.5:7b"}, {"name": "llama3.2:3b"}]}))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|req: Request| async move {
                    let ok = req
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        == Some(&format!("Bearer {KEY}"));
                    if ok {
                        (
                            StatusCode::OK,
                            Json(json!({"choices": [{"message": {"content": "OK"}}]})),
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": {"message": "Incorrect API key provided"}})),
                        )
                    }
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    const AI_YAML: &str = "id: ai\nbinary: /opt/ai\nrestart: on-failure\nsandbox: true\nenv:\n  - AI_PLUGIN_ALLOWED_KEY_ENVS=OPENAI_API_KEY\n  - AI_PLUGIN_AGENTS=[{\"id\":\"a\"}]\n  - AI_PLUGIN_MODELS=[{\"id\":\"old\",\"provider\":\"openai\",\"api_key_env\":\"OPENAI_API_KEY\",\"is_default\":true}]\n";
    const AGENT_YAML: &str = "id: agent\nbinary: /opt/agent\nenv:\n  - AGENT_PLUGIN_MAX_STEPS=6\n  - AGENT_PLUGIN_AI_MODEL=old\n";
    const NET_YAML: &str = "id: network\nbinary: /opt/network\nenv:\n  - NETWORK_PLUGIN_EXTRA_BLOCKED_HOSTS=10.9.9.9\n";
    const SECRETS_YAML: &str = "id: secrets\nbinary: /opt/secrets\n";

    fn cfg(with: &[(&str, &str)]) -> (tempfile::TempDir, LoadedConfig) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.yaml");
        std::fs::write(&p, "port: 9998\n").unwrap();
        std::fs::create_dir(d.path().join("plugins.d")).unwrap();
        for (name, body) in with {
            std::fs::write(
                d.path().join("plugins.d").join(format!("{name}.yaml")),
                body,
            )
            .unwrap();
        }
        let c = crate::config::load(&p).unwrap();
        (d, c)
    }

    fn all4() -> [(&'static str, &'static str); 4] {
        [
            ("ai", AI_YAML),
            ("agent", AGENT_YAML),
            ("network", NET_YAML),
            ("secrets", SECRETS_YAML),
        ]
    }

    fn read(d: &Path, name: &str) -> String {
        std::fs::read_to_string(d.join("plugins.d").join(format!("{name}.yaml"))).unwrap()
    }

    fn cloud(base: &str, key: &str) -> AiChoice {
        AiChoice::Cloud {
            base_url: format!("{base}/v1"),
            key: key.into(),
            model: "gpt-test".into(),
        }
    }

    #[tokio::test]
    async fn ollama_models_listed() {
        let base = stub().await;
        let m = ollama_models(&base).await.unwrap();
        assert_eq!(m, vec!["qwen2.5:7b", "llama3.2:3b"]);
        // the OpenAI-compatible address of the same server works too
        assert_eq!(
            ollama_models(&format!("{base}/v1/")).await.unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn ollama_absent_message() {
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let e = ollama_models(&format!("http://{closed}"))
            .await
            .unwrap_err();
        assert_eq!(
            e,
            format!("Ollama not found at {closed} — start it or enter another URL")
        );
    }

    #[tokio::test]
    async fn cloud_key_lands_only_in_the_ai_plugin_env_file() {
        let base = stub().await;
        let (d, c) = cfg(&all4());
        apply(&c, &cloud(&base, KEY)).await.unwrap();
        // the vault is per caller: the desktop cannot fill the `ai` plugin's, so the
        // key goes where the plugin reads it, its own environment
        let ai = read(d.path(), "ai");
        assert!(ai.contains(&format!("VYNKOR_AI_KEY={KEY}")), "{ai}");
        use std::os::unix::fs::PermissionsExt;
        let mode = |n: &str| {
            std::fs::metadata(d.path().join("plugins.d").join(format!("{n}.yaml")))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("ai"), 0o600);
        assert!(ai.contains("OPENAI_API_KEY,VYNKOR_AI_KEY"), "{ai}");
        assert!(
            ai.contains("gpt-test") && ai.contains("\\\"api_key_env\\\":\\\"VYNKOR_AI_KEY\\\"")
                || ai.contains("\"api_key_env\":\"VYNKOR_AI_KEY\""),
            "{ai}"
        );
        let agent = read(d.path(), "agent");
        assert!(agent.contains("AGENT_PLUGIN_AI_MODEL=gpt-test"), "{agent}");
        assert!(
            agent.contains("AGENT_PLUGIN_AI_API_KEY_ENV=VYNKOR_AI_KEY"),
            "{agent}"
        );
        assert!(
            agent.contains(&format!("AGENT_PLUGIN_AI_BASE_URL={base}/v1")),
            "{agent}"
        );
        // and nowhere else
        for entry in walk(d.path()) {
            let text = std::fs::read_to_string(&entry).unwrap_or_default();
            assert_eq!(
                text.contains(KEY),
                entry.ends_with("plugins.d/ai.yaml"),
                "{}",
                entry.display()
            );
        }
    }

    fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut out = vec![];
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
        out
    }

    #[tokio::test]
    async fn failed_probe_rolls_back() {
        let base = stub().await;
        let (d, c) = cfg(&all4());
        let before: Vec<String> = ["ai", "agent", "network"].map(|n| read(d.path(), n)).into();
        let bad = "sk-wrong-key-98765";
        let e = apply(&c, &cloud(&base, bad)).await.unwrap_err();
        assert!(e.contains("Incorrect API key provided"), "{e}");
        assert!(!e.contains(bad), "the key leaked into the error: {e}");
        let after: Vec<String> = ["ai", "agent", "network"].map(|n| read(d.path(), n)).into();
        assert_eq!(before, after);
    }

    #[tokio::test]
    async fn plugin_config_other_keys_untouched() {
        let base = stub().await;
        let (d, c) = cfg(&all4());
        apply(&c, &cloud(&base, KEY)).await.unwrap();
        let ai: serde_yaml::Value = serde_yaml::from_str(&read(d.path(), "ai")).unwrap();
        assert_eq!(ai["binary"], "/opt/ai");
        assert_eq!(ai["restart"], "on-failure");
        assert_eq!(ai["sandbox"], true);
        let env: Vec<&str> = ai["env"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(
            env.contains(&"AI_PLUGIN_AGENTS=[{\"id\":\"a\"}]"),
            "{env:?}"
        );
        // the model that was there stays, no longer the default; ours is
        let models = env
            .iter()
            .find_map(|e| e.strip_prefix("AI_PLUGIN_MODELS="))
            .unwrap();
        let models: Vec<serde_json::Value> = serde_json::from_str(models).unwrap();
        let by_id = |id: &str| models.iter().find(|m| m["id"] == id).cloned().unwrap();
        assert_eq!(by_id("old")["is_default"], false);
        assert_eq!(by_id("gpt-test")["is_default"], true);
        let agent: serde_yaml::Value = serde_yaml::from_str(&read(d.path(), "agent")).unwrap();
        let env: Vec<&str> = agent["env"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(env.contains(&"AGENT_PLUGIN_MAX_STEPS=6"));
        assert_eq!(
            env.iter()
                .filter(|e| e.starts_with("AGENT_PLUGIN_AI_MODEL="))
                .count(),
            1
        );
        // a cloud choice leaves the network plugin alone
        assert_eq!(read(d.path(), "network"), NET_YAML);
    }

    #[tokio::test]
    async fn ollama_apply_opens_the_network_plugin_to_it() {
        let base = stub().await;
        let (d, c) = cfg(&all4());
        let choice = AiChoice::Ollama {
            base_url: base.clone(),
            model: "qwen2.5:7b".into(),
        };
        apply(&c, &choice).await.unwrap();
        // ollama needs no key, but the ai plugin wants one to exist: its own, so
        // the cloud key is never overwritten
        let ai = read(d.path(), "ai");
        assert!(ai.contains("VYNKOR_OLLAMA_KEY=ollama"), "{ai}");
        assert!(!ai.contains("VYNKOR_AI_KEY="), "{ai}");
        let net = read(d.path(), "network");
        assert!(
            net.contains("NETWORK_PLUGIN_ALLOWED_HOSTS=127.0.0.1"),
            "{net}"
        );
        assert!(
            net.contains("NETWORK_PLUGIN_EXTRA_BLOCKED_HOSTS=10.9.9.9"),
            "{net}"
        );
        let agent = read(d.path(), "agent");
        assert!(
            agent.contains(&format!("AGENT_PLUGIN_AI_BASE_URL={base}/v1")),
            "{agent}"
        );
        // a model the server does not have is refused, nothing written
        let (d2, c2) = cfg(&all4());
        let e = apply(
            &c2,
            &AiChoice::Ollama {
                base_url: base,
                model: "nope:1b".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(e.contains("nope:1b"), "{e}");
        assert_eq!(read(d2.path(), "agent"), AGENT_YAML);
    }

    #[tokio::test]
    async fn missing_plugins_are_named() {
        let base = stub().await;
        let (_d, c) = cfg(&[("secrets", SECRETS_YAML)]);
        let e = apply(&c, &cloud(&base, KEY)).await.unwrap_err();
        assert!(e.contains("`ai`") && e.contains("`agent`"), "{e}");
    }

    fn models_of(ai: &str) -> Vec<serde_json::Value> {
        let doc: serde_yaml::Value = serde_yaml::from_str(ai).unwrap();
        let env: Vec<String> = doc["env"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let m = env_get(&env, "AI_PLUGIN_MODELS").unwrap();
        serde_json::from_str(m).unwrap()
    }

    #[tokio::test]
    async fn switching_provider_drops_models_bound_to_the_old_key() {
        let (first, second) = (stub().await, stub().await);
        let ai = format!(
            "{AI_YAML}  - 'AI_PLUGIN_DISCOVERY=[{{\"base_url\":\"{first}/v1\",\"api_key_env\":\"VYNKOR_AI_KEY\"}},{{\"base_url\":\"http://x/v1\",\"api_key_env\":\"OTHER_KEY\"}}]'\n"
        );
        let (d, c) = cfg(&[
            ("ai", ai.as_str()),
            ("agent", AGENT_YAML),
            ("network", NET_YAML),
        ]);
        apply(&c, &cloud(&first, KEY)).await.unwrap();
        let c = crate::config::load(&c.path).unwrap();
        apply(&c, &cloud(&second, KEY)).await.unwrap();
        let text = read(d.path(), "ai");
        let models = models_of(&text);
        let bound: Vec<_> = models
            .iter()
            .filter(|m| m["api_key_env"] == "VYNKOR_AI_KEY")
            .collect();
        // the key now belongs to the second provider alone
        assert_eq!(bound.len(), 1, "{models:?}");
        assert_eq!(bound[0]["base_url"], format!("{second}/v1"));
        // models on other keys stay
        assert!(models.iter().any(|m| m["id"] == "old"), "{models:?}");
        // and so does a discovery entry for another key; the old one is gone
        assert!(!text.contains(&format!("{first}/v1")), "{text}");
        assert!(text.contains("OTHER_KEY"), "{text}");
    }

    #[tokio::test]
    async fn ollama_does_not_clobber_cloud_key() {
        let base = stub().await;
        let (d, c) = cfg(&all4());
        apply(&c, &cloud(&base, KEY)).await.unwrap();
        let c = crate::config::load(&c.path).unwrap();
        let ollama = AiChoice::Ollama {
            base_url: base.clone(),
            model: "qwen2.5:7b".into(),
        };
        apply(&c, &ollama).await.unwrap();
        let text = read(d.path(), "ai");
        assert!(text.contains(&format!("VYNKOR_AI_KEY={KEY}")), "{text}");
        let models = models_of(&text);
        let cloud_model = models.iter().find(|m| m["id"] == "gpt-test").unwrap();
        assert_eq!(cloud_model["api_key_env"], "VYNKOR_AI_KEY");
        let local = models.iter().find(|m| m["id"] == "qwen2.5:7b").unwrap();
        assert_eq!(local["api_key_env"], "VYNKOR_OLLAMA_KEY");
        let agent = read(d.path(), "agent");
        assert!(
            agent.contains("AGENT_PLUGIN_AI_API_KEY_ENV=VYNKOR_OLLAMA_KEY"),
            "{agent}"
        );
    }

    #[test]
    fn write_atomic_leaves_no_temp_on_failure() {
        let d = tempfile::tempdir().unwrap();
        // the target is a directory: the rename fails after the temp file holds the body
        let target = d.path().join("ai.yaml");
        std::fs::create_dir(&target).unwrap();
        assert!(write_atomic(&target, "env: [KEY=secret]", 0o600).is_err());
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("ai.yaml")]);
    }

    #[tokio::test]
    async fn commit_failure_rolls_back_plugin_files() {
        let base = stub().await;
        let (d, c) = cfg(&all4());
        let before: Vec<String> = ["ai", "agent", "network"].map(|n| read(d.path(), n)).into();
        let e = apply_then(
            &c,
            &cloud(&base, KEY),
            || Err("cannot save settings".into()),
        )
        .await
        .unwrap_err();
        assert_eq!(e, "cannot save settings");
        let after: Vec<String> = ["ai", "agent", "network"].map(|n| read(d.path(), n)).into();
        assert_eq!(before, after);
        // nothing is left that held the key
        for entry in walk(d.path()) {
            let text = std::fs::read_to_string(&entry).unwrap_or_default();
            assert!(!text.contains(KEY), "{}", entry.display());
        }
    }

    #[test]
    fn allowed_host_handles_ipv6_and_ports() {
        assert_eq!(allowed_host("http://[::1]:11434").as_deref(), Some("::1"));
        assert_eq!(allowed_host("http://[::1]").as_deref(), Some("::1"));
        assert_eq!(
            allowed_host("http://10.0.0.5:11434/v1").as_deref(),
            Some("10.0.0.5")
        );
        assert_eq!(
            allowed_host("https://ollama.lan").as_deref(),
            Some("ollama.lan")
        );
    }
}
