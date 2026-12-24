use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::collections::HashMap;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn pair() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
}

fn sha(b: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

fn signed(payload: &Value) -> Vec<u8> {
    let payload = payload.to_string();
    let signature = hex(pair()
        .sign(format!("{PURPOSE}{payload}").as_bytes())
        .as_ref());
    serde_json::to_vec(&json!({"payload": payload, "signature": signature})).unwrap()
}

fn list(origin: &str, version: &str, body: &[u8]) -> Value {
    json!({"files": {"k": {"version": version, "url": format!("{origin}a"),
        "size": body.len(), "sha256": sha(body)}}})
}

#[test]
fn only_a_list_signed_for_updates_counts() {
    let public = hex(pair().public_key().as_ref());
    let origin = "https://x/desktop/";
    let good = signed(&list(origin, "1.2.3", b"abc"));
    let r = parse(&good, &public, origin, "k").unwrap().unwrap();
    assert_eq!((r.version.as_str(), r.size), ("1.2.3", 3));
    // nothing published for this kind of package
    assert_eq!(parse(&good, &public, origin, "other").unwrap(), None);
    // another key, and the same key's signature of a text without the purpose
    assert!(parse(&good, UPDATE_KEY, origin, "k").is_err());
    let payload = list(origin, "1.2.3", b"abc").to_string();
    let bare =
        json!({"signature": hex(pair().sign(payload.as_bytes()).as_ref()), "payload": payload});
    assert!(parse(bare.to_string().as_bytes(), &public, origin, "k").is_err());
    // changed after signing
    let changed = String::from_utf8(good.clone())
        .unwrap()
        .replace("1.2.3", "9.2.3");
    assert!(parse(changed.as_bytes(), &public, origin, "k").is_err());
    // signed, but not from our address or not a version
    let elsewhere = signed(&list("https://evil/", "1.2.3", b"abc"));
    assert!(parse(&elsewhere, &public, origin, "k").is_err());
    let odd = signed(&list(origin, "latest", b"abc"));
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

#[cfg(target_os = "linux")]
#[test]
fn the_package_is_the_one_this_program_runs_from() {
    let p = |s: &str| Some(PathBuf::from(s));
    let mounted = Path::new("/tmp/.mount_Vyn/usr/bin/vynkor-desktop");
    let image = Package::AppImage("/home/u/Vynkor.AppImage".into());
    assert_eq!(
        Package::of(
            mounted,
            p("/home/u/Vynkor.AppImage"),
            p("/tmp/.mount_Vyn"),
            false
        ),
        image
    );
    // a deb started from a terminal that is an AppImage
    let deb = Path::new("/usr/bin/vynkor-desktop");
    assert_eq!(
        Package::of(deb, p("/home/u/term.AppImage"), p("/tmp/.mount_term"), true),
        Package::Deb
    );
    assert_eq!(Package::of(deb, None, None, false), Package::Other);
    let built = Path::new("/home/u/src/target/release/vynkor-desktop");
    assert_eq!(Package::of(built, None, None, true), Package::Other);
}

#[cfg(target_os = "macos")]
#[test]
fn an_app_on_a_disk_image_is_left_alone() {
    let of = |s: &str| Package::of(Path::new(s), None, None, false);
    assert_eq!(
        of("/Applications/Vynkor.app/Contents/MacOS/vynkor-desktop"),
        Package::MacApp("/Applications/Vynkor.app".into())
    );
    assert_eq!(
        of("/Volumes/Vynkor/Vynkor.app/Contents/MacOS/vynkor-desktop"),
        Package::Other
    );
    assert_eq!(
        of("/private/var/folders/x/AppTranslocation/1/d/Vynkor.app/Contents/MacOS/vynkor-desktop"),
        Package::Other
    );
    assert_eq!(
        of("/Users/u/src/target/release/vynkor-desktop"),
        Package::Other
    );
}

/// answers GET by path; the address ends with `/`
async fn serve(files: HashMap<String, Vec<u8>>, listener: tokio::net::TcpListener) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let (mut c, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let n = c.read(&mut buf).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
        let path = head.split(' ').nth(1).unwrap_or("/")[1..].to_string();
        let (status, body) = match files.get(&path) {
            Some(b) => ("200 OK", b.clone()),
            None => ("404 Not Found", vec![]),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        let _ = c.write_all(head.as_bytes()).await;
        let _ = c.write_all(&body).await;
    }
}

struct World {
    dir: tempfile::TempDir,
    updater: Arc<Updater>,
    restart: Arc<Notify>,
}

/// an AppImage of version 1.0.0 next to a server that offers `version` with
/// `body`, signed as `promised`
async fn world(version: &str, promised: &[u8], body: &[u8]) -> World {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("Vynkor.AppImage");
    std::fs::write(&image, "old").unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/", l.local_addr().unwrap());
    let package = Package::AppImage(image);
    let mut offer = list(&origin, version, promised);
    let entry = offer["files"]["k"].take();
    offer["files"] = json!({ package.key(): entry });
    let files = HashMap::from([
        ("updates.json".to_string(), signed(&offer)),
        ("a".to_string(), body.to_vec()),
    ]);
    tokio::spawn(serve(files, l));
    let restart = Arc::new(Notify::new());
    let updater = Arc::new(Updater {
        package,
        version: "1.0.0".into(),
        url: format!("{origin}updates.json"),
        origin,
        key: hex(pair().public_key().as_ref()),
        dir: dir.path().join("updates"),
        state: Mutex::new(State::Unknown),
        busy: tokio::sync::Mutex::new(()),
        restart: restart.clone(),
        relaunch: Mutex::new(None),
        announce: Box::new(|_| {}),
    });
    World {
        dir,
        updater,
        restart,
    }
}

#[tokio::test]
async fn a_newer_version_is_downloaded_and_waits_for_a_click() {
    let w = world("1.0.1", b"new app", b"new app").await;
    let image = w.dir.path().join("Vynkor.AppImage");
    w.updater.look(true).await;
    assert!(matches!(w.updater.state(), State::Ready(_)));
    assert_eq!(std::fs::read(&image).unwrap(), b"old");
    let State::Ready(r) = w.updater.state() else {
        unreachable!()
    };
    w.updater.clone().install(r).await;
    tokio::time::timeout(Duration::from_secs(1), w.restart.notified())
        .await
        .expect("asks for a restart");
    assert_eq!(std::fs::read(&image).unwrap(), b"new app");
    assert_eq!(w.updater.relaunch(), Some(image.canonicalize().unwrap()));
    assert_eq!(
        image.metadata().unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[tokio::test]
async fn the_same_or_an_older_version_is_no_update() {
    for v in ["1.0.0", "0.9.9"] {
        let w = world(v, b"x", b"x").await;
        w.updater.look(true).await;
        assert_eq!(w.updater.state(), State::Current, "{v}");
    }
}

#[tokio::test]
async fn a_file_that_is_not_the_signed_one_is_thrown_away() {
    for body in [&b"evil ap"[..], b"evil and longer", b"cut"] {
        let w = world("1.0.1", b"new app", body).await;
        w.updater.look(true).await;
        assert!(matches!(w.updater.state(), State::Failed(_)), "{body:?}");
        assert!(!w.dir.path().join("updates/Vynkor-1.0.1.AppImage").exists());
    }
    // swapped after the download
    let w = world("1.0.1", b"new app", b"new app").await;
    w.updater.look(true).await;
    let State::Ready(r) = w.updater.state() else {
        panic!("not downloaded")
    };
    std::fs::write(w.updater.file(&r), b"evil ap").unwrap();
    w.updater.clone().install(r).await;
    assert!(matches!(w.updater.state(), State::Failed(_)));
    assert_eq!(
        std::fs::read(w.dir.path().join("Vynkor.AppImage")).unwrap(),
        b"old"
    );
}

#[tokio::test]
async fn looking_by_itself_can_be_turned_off() {
    let w = world("1.0.1", b"x", b"x").await;
    assert!(w.updater.auto());
    w.updater.set_auto(false).unwrap();
    assert!(!w.updater.auto());
    // a cleaned download folder does not forget the choice
    w.updater.clear_downloads(None);
    assert!(!w.updater.auto());
    w.updater.set_auto(true).unwrap();
    w.updater.set_auto(true).unwrap();
    assert!(w.updater.auto());
}
