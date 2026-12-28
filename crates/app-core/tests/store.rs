//! The plugin store against a real signed registry served over loopback:
//! catalog, search fields, consent, install (files + drop-in + ledger),
//! update detection and remove. One test: the store reads HOME/XDG paths from
//! the environment, which a test process shares between threads.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use app_core::store::{matches, Installed, Store};
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use vynkor_manager::keygen::{generate_signing_key, public_key_hex, write_seed_file};
use vynkor_manager::package::{run as package, PackageOpts};

async fn file(
    State(root): State<PathBuf>,
    UrlPath(path): UrlPath<String>,
) -> (StatusCode, Vec<u8>) {
    match std::fs::read(root.join(path.split('?').next().unwrap_or_default())) {
        Ok(body) => (StatusCode::OK, body),
        Err(_) => (StatusCode::NOT_FOUND, Vec::new()),
    }
}

async fn serve(root: PathBuf) -> SocketAddr {
    let app = Router::new().route("/{*path}", get(file)).with_state(root);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// what the manager accepts as a plugin's program: on a Mac only a Mach-O
/// executable of this architecture, here just its header
fn executable() -> Vec<u8> {
    if !cfg!(target_os = "macos") {
        return b"#!/bin/sh\n".to_vec();
    }
    let cpu: u32 = if cfg!(target_arch = "aarch64") {
        0x0100_000c
    } else {
        0x0100_0007
    };
    let mut bytes = vec![0; 32];
    bytes[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
    bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
    bytes[12] = 2;
    bytes
}

fn plugin_tree(
    base: &Path,
    slug: &str,
    version: &str,
    permissions: &[&str],
    requires: &[&str],
) -> PathBuf {
    let dir = base.join(format!("{slug}-{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(slug), executable()).unwrap();
    let manifest = serde_json::json!({
        "plugin_id": slug,
        "version": version,
        "permissions": permissions,
        "binary": slug,
        "requires": requires,
        "uses": ["sound", "tts@1"],
        "kernel_compatibility_range": {"min": "0.1.0", "max": "*"},
    });
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    dir
}

#[allow(clippy::too_many_arguments)]
fn publish(
    root: &Path,
    key: &Path,
    tree: &Path,
    name: &str,
    description: &str,
    category: &str,
    tags: &[&str],
) {
    let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
    package(PackageOpts {
        dir: tree,
        repo_root: root,
        name,
        description,
        category,
        tags: &tags,
        status: "stable",
        source_url: "https://example.invalid/src",
        key: Some(key),
        force: false,
    })
    .unwrap();
}

#[tokio::test]
async fn store_catalog_install_update_remove() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("registry");
    let work = home.path().join("work");
    std::fs::create_dir_all(&root).unwrap();
    // SAFETY: the only test in this binary, set before any thread reads them
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_DATA_HOME", home.path().join("data"));
        std::env::remove_var("VYNM_PLUGIN_DIR");
        std::env::remove_var("VYNM_STATE_DIR");
        std::env::remove_var("VYNM_REGISTRY_URL");
        std::env::remove_var("VYNM_MARKETPLACE_PUBLIC_KEY");
        std::env::set_var("VYNM_KERNEL_URL", "http://127.0.0.1:9");
    }

    let key = generate_signing_key().unwrap();
    let key_file = home.path().join("signing.key");
    write_seed_file(&key_file, &key.to_bytes(), false).unwrap();

    let notes = plugin_tree(
        &work,
        "notes",
        "0.1.0",
        &["PERMISSION_STORAGE"],
        &["database"],
    );
    publish(
        &root,
        &key_file,
        &notes,
        "Notes",
        "Note CRUD with search",
        "productivity",
        &["text", "memo"],
    );
    let weather = plugin_tree(&work, "weather", "0.2.0", &[], &[]);
    publish(
        &root,
        &key_file,
        &weather,
        "Weather",
        "Forecasts",
        "info",
        &["forecast"],
    );

    let addr = serve(root.clone()).await;
    let cfg_dir = home.path().join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let cfg_path = cfg_dir.join("config.yaml");
    std::fs::write(
        &cfg_path,
        format!(
            "registry_url: http://{addr}/registry.json\nmarketplace_public_key: {}\nallow_unsigned: true\n",
            public_key_hex(&key)
        ),
    )
    .unwrap();
    let cfg = app_core::config::load(&cfg_path).unwrap();
    let store = Store::from_config(&cfg).unwrap();

    // catalog: newest versions, display metadata, nothing installed
    let items = store.catalog(true).await.unwrap();
    let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["Notes", "Weather"]);
    let n = &items[0];
    assert_eq!(
        (n.category.as_str(), n.tags.clone()),
        ("productivity", vec!["text".to_string(), "memo".to_string()])
    );
    assert_eq!(n.installed, None);
    assert!(matches(n, "memo crud"));
    assert!(!matches(&items[1], "memo"));

    // a permission not accepted yet: asked for, nothing written
    let first = store.install("notes", &[]).await.unwrap();
    assert_eq!(
        first,
        Installed::NeedsConsent {
            slug: "notes".into(),
            permissions: vec!["PERMISSION_STORAGE".into()]
        }
    );
    let dropin = cfg_dir.join("plugins.d/notes.yaml");
    let files = home.path().join(if cfg!(target_os = "macos") {
        "Library/Application Support/vynkor/plugins/notes"
    } else {
        ".local/lib/vyn/plugins/notes"
    });
    assert!(!dropin.exists());
    assert!(!files.exists());

    // accepted: files, drop-in and ledger; the missing requirement is named
    let done = store
        .install("notes", &["PERMISSION_STORAGE".into()])
        .await
        .unwrap();
    assert_eq!(
        done,
        Installed::Done {
            slug: "notes".into(),
            version: "0.1.0".into(),
            kept_dropin: false,
            missing: vec!["database".into()],
            helpful: vec!["sound".into()],
        }
    );
    let body = std::fs::read_to_string(&dropin).unwrap();
    assert!(body.contains("id: notes"), "{body}");
    assert!(files.join("notes").exists());

    // the same version again: nothing to do
    let again = store
        .install("notes", &["PERMISSION_STORAGE".into()])
        .await
        .unwrap();
    // on a Mac it is installed again: preview packages change under one version
    let expected = if cfg!(target_os = "macos") {
        Installed::Done {
            slug: "notes".into(),
            version: "0.1.0".into(),
            kept_dropin: true,
            missing: vec!["database".into()],
            helpful: vec!["sound".into()],
        }
    } else {
        Installed::Current {
            slug: "notes".into(),
            version: "0.1.0".into(),
        }
    };
    assert_eq!(again, expected);

    // a new version shows as an update; installing it keeps the drop-in
    let notes2 = plugin_tree(&work, "notes", "0.1.1", &["PERMISSION_STORAGE"], &[]);
    publish(
        &root,
        &key_file,
        &notes2,
        "Notes",
        "Note CRUD with search",
        "productivity",
        &[],
    );
    let items = store.catalog(true).await.unwrap();
    let n = items.iter().find(|i| i.slug == "notes").unwrap();
    assert_eq!(
        (n.installed.as_deref(), n.update, n.version.as_str()),
        (Some("0.1.0"), true, "0.1.1")
    );
    let up = store
        .install("notes", &["PERMISSION_STORAGE".into()])
        .await
        .unwrap();
    assert!(
        matches!(up, Installed::Done { kept_dropin: true, ref version, .. } if version == "0.1.1")
    );

    // a hand-made drop-in counts as installed with no version
    std::fs::write(
        cfg_dir.join("plugins.d/weather.yaml"),
        "id: weather\nbinary: /bin/true\n",
    )
    .unwrap();
    let items = store.catalog(false).await.unwrap();
    let w = items.iter().find(|i| i.slug == "weather").unwrap();
    assert_eq!((w.installed.as_deref(), w.update), (Some(""), false));

    // remove: drop-in, files and ledger record go
    store.remove("notes").unwrap();
    assert!(!dropin.exists());
    assert!(!files.exists());
    store.remove("weather").unwrap();
    let items = store.catalog(false).await.unwrap();
    assert!(items.iter().all(|i| i.installed.is_none()));
    assert!(store.remove("weather").is_err(), "nothing left to remove");

    // a slug the store does not have
    assert!(store
        .install("nope", &[])
        .await
        .unwrap_err()
        .contains("not in the plugin store"));
}
