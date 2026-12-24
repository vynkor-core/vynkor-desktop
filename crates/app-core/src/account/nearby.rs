//! Account rendezvous is opt-in. No ticket is issued until a local click.
use super::*;
use crate::devices::Devices;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::{aead, agreement, digest, hkdf, rand::SystemRandom};
use std::process::Command;

fn seal(public: &[u8], id: &str, link: String) -> Option<String> {
    let secret =
        agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
            .ok()?;
    let mut envelope = secret.compute_public_key().ok()?.as_ref().to_vec();
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, public);
    let key = agreement::agree_ephemeral(secret, &peer, |shared| {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, id.as_bytes());
        let prk = salt.extract(shared);
        let okm = prk.expand(&[b"vynkor-pair-v1"], &aead::AES_256_GCM).ok()?;
        Some(aead::LessSafeKey::new(okm.into()))
    })
    .ok()??;
    let mut bytes = link.into_bytes();
    // Each envelope gets a fresh, single-use ECDH key.
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key([0; 12]),
        aead::Aad::from(id.as_bytes()),
        &mut bytes,
    )
    .ok()?;
    envelope.extend(bytes);
    Some(STANDARD.encode(envelope))
}

/// the window's language choice, else the system's
fn russian() -> bool {
    let chosen = theme::config_theme_path().with_file_name("language");
    match std::fs::read_to_string(chosen).unwrap_or_default().trim() {
        "ru" => return true,
        "en" => return false,
        _ => {}
    }
    if cfg!(target_os = "macos") {
        // an app started from Finder has no LANG
        let first = Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleLocale"])
            .output();
        return first.is_ok_and(|o| o.stdout.starts_with(b"ru"));
    }
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .is_some_and(|v| v.starts_with("ru"))
}

/// asks the person at this computer; prints `allow` only for a clear yes
fn question(name: &str, code: &str, ru: bool) -> Command {
    let (title, text, deny, allow) = if ru {
        (
            "Подключить телефон к Vynkor?",
            format!("{name} · Код {code}\nСверьте код на телефоне. Доступ пользователя."),
            "Отклонить",
            "Разрешить",
        )
    } else {
        (
            "Connect a phone to Vynkor?",
            format!("{name} · Code {code}\nCompare it with the code on the phone. User access."),
            "Deny",
            "Allow",
        )
    };
    if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/osascript");
        // the texts are arguments: a phone's name never becomes part of the script
        for line in [
            "on run argv",
            "set {q, d, a} to {item 1 of argv, item 2 of argv, item 3 of argv}",
            "set r to display dialog q with title \"Vynkor\" buttons {d, a} default button d giving up after 70",
            "if gave up of r is false and button returned of r is a then return \"allow\"",
            "return \"deny\"",
            "end run",
        ] {
            c.args(["-e", line]);
        }
        // `--`: what follows is for the script, whatever it starts with
        c.arg("--")
            .arg(format!("{title}\n\n{text}"))
            .args([deny, allow]);
        return c;
    }
    let mut c = Command::new("timeout");
    c.args([
        "75",
        "notify-send",
        "--app-name=Vynkor",
        "--expire-time=70000",
    ])
    .arg(format!("--action=deny={deny}"))
    .arg(format!("--action=allow={allow}"))
    .args([title, &text]);
    c
}

fn decide(devices: &Devices, invite: &Value) -> Option<String> {
    let id = invite["id"].as_str()?;
    let public = STANDARD.decode(invite["key"].as_str()?).ok()?;
    if public.len() != 65 || public[0] != 4 || id.len() != 32 {
        return None;
    }
    let name: String = invite["name"]
        .as_str()?
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .take(52)
        .collect();
    let hash = digest::digest(&digest::SHA256, &public);
    let code = hash.as_ref()[..4]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<String>();
    let out = question(&name, &code, russian()).output().ok()?;
    if !out.status.success() || out.stdout != b"allow\n" {
        return None;
    }
    let route = devices.relay_route().ok()?;
    let ipc_local::Response::Pairing { link, .. } = devices
        .mint_ticket("Vynkor Desktop", "user", Some(&route))
        .ok()?
    else {
        return None;
    };
    seal(&public, id, link)
}

pub async fn listen_for_phones(data_dir: PathBuf, devices: Arc<Devices>) {
    let account = Account::new(&data_dir.join("desktop"));

    let mut last = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(12)).await;
        if !devices.relay_is_on() {
            continue;
        }
        let Some(saved) = account.saved().filter(|s| {
            Some(&s.server) == account.server.as_ref() && s.server.starts_with("https://")
        }) else {
            continue;
        };
        let url = format!("{}/api/account/pair", saved.server.trim_end_matches('/'));
        let post = |body: Value| {
            account
                .http
                .post(&url)
                .bearer_auth(&saved.token)
                .json(&body)
                .send()
        };
        let Ok(response) = post(json!({"op":"host"})).await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(invite) = response.json::<Value>().await else {
            continue;
        };
        let Some(id) = invite["id"].as_str().map(str::to_owned) else {
            continue;
        };
        if last == id {
            continue;
        }
        last = id.clone();
        let asked = devices.clone();
        let payload = tokio::task::spawn_blocking(move || decide(&asked, &invite))
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if account.saved() == Some(saved.clone()) && devices.relay_is_on() {
            let _ = post(json!({"op":"reply","id":id,"payload":payload})).await;
        }
    }
}

#[test]
fn invitation_uses_fresh_keys_and_rejects_invalid_points() {
    let private =
        agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
            .unwrap();
    let public = private.compute_public_key().unwrap();
    let one = seal(public.as_ref(), "test", "vynkor://pair?d=sample".into()).unwrap();
    assert_ne!(
        one,
        seal(public.as_ref(), "test", "vynkor://pair?d=sample".into()).unwrap()
    );
    assert!(seal(&[0; 65], "test", "invalid".into()).is_none());
}
