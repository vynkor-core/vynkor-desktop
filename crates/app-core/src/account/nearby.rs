//! Account rendezvous is opt-in. No ticket is issued until a local click.
use super::*;
use crate::devices::{relay_route, Devices};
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
    let out = Command::new("timeout")
        .args([
            "75",
            "notify-send",
            "--app-name=Vynkor",
            "--expire-time=70000",
            "--action=deny=Отклонить",
            "--action=allow=Разрешить",
            "Подключить телефон к Vynkor?",
            &format!("{name} · Код {code}\nСверьте код на телефоне. Доступ пользователя."),
        ])
        .output()
        .ok()?;
    if !out.status.success() || out.stdout != b"allow\n" {
        return None;
    }
    let route = relay_route().ok()?;
    let ipc_local::Response::Pairing { link, .. } = devices
        .mint_ticket("Vynkor Desktop", "user", Some(&route))
        .ok()?
    else {
        return None;
    };
    seal(&public, id, link)
}

pub async fn listen_for_phones(data_dir: PathBuf, devices: Arc<Devices>) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let enabled = PathBuf::from(home).join(".config/vynkor-relay/autostart");
    let account = Account::new(&data_dir.join("desktop"));

    let mut last = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(12)).await;
        if !enabled.is_file() {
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
        let devices = devices.clone();
        let payload = tokio::task::spawn_blocking(move || decide(&devices, &invite))
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if account.saved() == Some(saved.clone()) && enabled.is_file() {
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
