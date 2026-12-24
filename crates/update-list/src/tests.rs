use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{json, Value};

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn pair() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
}

fn public() -> String {
    hex(pair().public_key().as_ref())
}

fn signed(payload: &Value) -> Vec<u8> {
    let payload = payload.to_string();
    let signature = hex(pair()
        .sign(format!("{PURPOSE}{payload}").as_bytes())
        .as_ref());
    serde_json::to_vec(&json!({"payload": payload, "signature": signature})).unwrap()
}

fn list(origin: &str, key: &str, version: &str, body: &[u8]) -> Value {
    let sha = hex(ring::digest::digest(&ring::digest::SHA256, body).as_ref());
    json!({"files": {key: {"version": version, "url": format!("{origin}a"),
        "size": body.len(), "sha256": sha}}})
}

#[test]
fn only_a_list_signed_for_updates_counts() {
    let public = public();
    let origin = "https://x/desktop/";
    let good = signed(&list(origin, "k", "1.2.3", b"abc"));
    let r = parse(&good, &public, origin, "k").unwrap().unwrap();
    assert_eq!((r.version.as_str(), r.size), ("1.2.3", 3));
    assert_eq!(*r.list, good);
    // nothing published for this kind of package
    assert_eq!(parse(&good, &public, origin, "other").unwrap(), None);
    // another key, and the same key's signature of a text without the purpose
    assert!(parse(&good, UPDATE_KEY, origin, "k").is_err());
    let payload = list(origin, "k", "1.2.3", b"abc").to_string();
    let bare =
        json!({"signature": hex(pair().sign(payload.as_bytes()).as_ref()), "payload": payload});
    assert!(parse(bare.to_string().as_bytes(), &public, origin, "k").is_err());
    // changed after signing
    let changed = String::from_utf8(good.clone())
        .unwrap()
        .replace("1.2.3", "9.2.3");
    assert!(parse(changed.as_bytes(), &public, origin, "k").is_err());
    // signed, but not from our address or not a version
    let elsewhere = signed(&list("https://evil/", "k", "1.2.3", b"abc"));
    assert!(parse(&elsewhere, &public, origin, "k").is_err());
    let odd = signed(&list(origin, "k", "latest", b"abc"));
    assert!(parse(&odd, &public, origin, "k").is_err());
}

/// signed by `packaging/sign-updates.py` with the real key: the two halves fit
#[test]
fn the_pinned_key_accepts_a_list_from_the_signing_script() {
    let list = include_bytes!("../testdata/updates-0.3.4.json");
    for kind in ["linux-x86_64-appimage", "linux-x86_64-deb"] {
        let r = parse(list, UPDATE_KEY, ORIGIN, kind).unwrap().unwrap();
        assert_eq!(r.version, "0.3.4");
    }
}

#[test]
fn versions_compare_as_numbers() {
    assert!(number("0.3.10") > number("0.3.9"));
    assert!(number("1.0.0") > number("0.99.99"));
    for bad in ["", "1.2", "1.2.3.4", "1.2.x", "0.3.4~dev1"] {
        assert_eq!(number(bad), None, "{bad}");
    }
}

/// what the app sends for the package `body`, when the list was made for `listed`
fn sent(version: &str, listed: &[u8], body: &[u8]) -> Vec<u8> {
    let bytes = signed(&list(ORIGIN, &deb_key(), version, listed));
    let release = parse(&bytes, &public(), ORIGIN, &deb_key())
        .unwrap()
        .unwrap();
    let mut out = Vec::new();
    send(&release, &mut &body[..], &mut out).unwrap();
    out
}

fn received(sent: &[u8], installed: &str) -> anyhow::Result<Vec<u8>> {
    let mut file = Vec::new();
    receive(&mut &sent[..], &public(), installed, &mut file).map(|_| file)
}

#[test]
fn the_helper_takes_the_signed_newer_package() {
    let good = sent("1.2.3", b"package", b"package");
    assert_eq!(received(&good, "1.2.2").unwrap(), b"package");
}

#[test]
fn the_helper_refuses_everything_else() {
    let why = |sent: &[u8], installed: &str| received(sent, installed).unwrap_err().to_string();
    // the file was swapped, cut off or has something after its end
    for body in [&b"evil!!!"[..], b"pack", b"package and more", b""] {
        assert_eq!(why(&sent("1.2.3", b"package", body), "1.2.2"), NOT_THE_FILE);
    }
    // the same version or an old one, signed as it is
    let good = sent("1.2.3", b"package", b"package");
    for installed in ["1.2.3", "1.3.0", "0.3.4~dev1", ""] {
        received(&good, installed).unwrap_err();
    }
    // a list for other packages only
    let mut other = signed(&list(ORIGIN, "linux-x86_64-appimage", "1.2.3", b"package"));
    let mut message = u32::try_from(other.len()).unwrap().to_be_bytes().to_vec();
    message.append(&mut other);
    message.extend(b"package");
    assert!(why(&message, "1.2.2").contains("no package"));
    // the real key does not know the test key's list
    assert!(receive(&mut &good[..], UPDATE_KEY, "1.2.2", &mut Vec::new()).is_err());
    // no list, or a length that would take all the memory
    received(b"", "1.2.2").unwrap_err();
    assert!(why(&u32::MAX.to_be_bytes(), "1.2.2").contains("damaged"));
}
