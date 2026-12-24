//! The app updates itself. It looks at one signed file on dl.vynkor.win twice a
//! day, downloads the new version and installs it when the person says so.
//! Nothing about this computer is sent.
//!
//! The list is signed with a key of its own, which is on no server and not in
//! CI (the plugin store's key is): whoever gets hold of the file storage or of
//! the store's key still cannot hand out another program.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context};
use ipc_local::Response;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tracing::{info, warn};

const ORIGIN: &str = "https://dl.vynkor.win/desktop/";
/// the public half of the update key, as in `packaging/sign-updates.py`
const UPDATE_KEY: &str = "958811eb84e171c630325874f48ab2e18e099f1d206301eb2be60c7f2edb35f1";
/// goes before the signed text, so that no other signature of this key fits here
const PURPOSE: &str = "vynkor-desktop-update-v1\n";
const FIRST_LOOK: Duration = Duration::from_secs(30);
const EVERY: Duration = Duration::from_secs(12 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60 * 60);
const MAX_LIST: usize = 64 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024;

/// how this copy of the app was installed
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Package {
    AppImage(PathBuf),
    /// from the .deb: apt replaces it and asks for the password
    Deb,
    MacApp(PathBuf),
    /// built from source, a distribution's package, a Mac app run from a disk
    /// image: say that there is a new version, leave the files alone
    Other,
}

impl Package {
    pub fn detect() -> Package {
        let Ok(exe) = std::env::current_exe().and_then(|e| e.canonicalize()) else {
            return Package::Other;
        };
        let env = |k| std::env::var_os(k).map(PathBuf::from);
        // installing quits the parent, which has to be our launcher and not a shell
        if cfg!(target_os = "macos") && env("VYNKOR_MAC_LAUNCHER").is_none() {
            return Package::Other;
        }
        Self::of(
            &exe,
            env("APPIMAGE"),
            env("APPDIR"),
            Path::new("/var/lib/dpkg/info/vynkor-desktop.list").is_file(),
        )
    }

    fn of(exe: &Path, image: Option<PathBuf>, dir: Option<PathBuf>, dpkg: bool) -> Package {
        if cfg!(target_os = "macos") {
            // macOS runs a quarantined app from a read-only copy
            return match exe.ancestors().nth(3) {
                Some(app)
                    if app.extension().is_some_and(|e| e == "app")
                        && !exe.to_string_lossy().contains("/AppTranslocation/")
                        && !exe.starts_with("/Volumes") =>
                {
                    Package::MacApp(app.to_path_buf())
                }
                _ => Package::Other,
            };
        }
        // both variables are inherited: they may describe the terminal's AppImage
        if let (Some(image), Some(dir)) = (image, dir) {
            if exe.starts_with(dir.canonicalize().unwrap_or(dir)) {
                return Package::AppImage(image);
            }
        }
        if dpkg && exe == Path::new("/usr/bin/vynkor-desktop") {
            return Package::Deb;
        }
        Package::Other
    }

    /// this package's name in the list
    fn key(&self) -> String {
        let arch = std::env::consts::ARCH;
        match self {
            Package::Deb => format!("linux-{arch}-deb"),
            _ if cfg!(target_os = "macos") => {
                format!("macos-{}", if arch == "aarch64" { "arm64" } else { arch })
            }
            _ => format!("linux-{arch}-appimage"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Release {
    version: String,
    url: String,
    size: u64,
    sha256: String,
}

fn number(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.').map(|p| p.parse().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// the entry `key` of the signed list; None when nothing was published for it
fn parse(list: &[u8], pinned: &str, origin: &str, key: &str) -> anyhow::Result<Option<Release>> {
    #[derive(Deserialize)]
    struct Signed {
        payload: String,
        signature: String,
    }
    #[derive(Deserialize)]
    struct List {
        files: std::collections::HashMap<String, Value>,
    }
    let signed: Signed = serde_json::from_slice(list).context("the update list is damaged")?;
    let (public, signature) = unhex(pinned)
        .zip(unhex(&signed.signature))
        .ok_or_else(|| anyhow!("the update list is not signed"))?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public)
        .verify(
            format!("{PURPOSE}{}", signed.payload).as_bytes(),
            &signature,
        )
        .map_err(|_| anyhow!("the update list has a wrong signature"))?;
    let mut list: List =
        serde_json::from_str(&signed.payload).context("the update list is damaged")?;
    let Some(entry) = list.files.remove(key) else {
        return Ok(None);
    };
    let release: Release = serde_json::from_value(entry).context("the update list is damaged")?;
    ensure!(
        number(&release.version).is_some()
            && release.url.starts_with(origin)
            && (1..=MAX_FILE).contains(&release.size)
            && release.sha256.len() == 64,
        "the update list is damaged"
    );
    Ok(Some(release))
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Unknown,
    Checking,
    Current,
    /// a newer version, not downloaded
    Available(Release),
    Downloading(Release, u8),
    Ready(Release),
    Installing(Release),
    Failed(String),
}

type Announce = Box<dyn Fn(&str) + Send + Sync>;

pub struct Updater {
    package: Package,
    version: String,
    url: String,
    origin: String,
    key: String,
    /// downloads and the "do not look by yourself" mark
    dir: PathBuf,
    state: Mutex<State>,
    /// one look, download or installation at a time
    busy: tokio::sync::Mutex<()>,
    restart: Arc<Notify>,
    /// what the restart runs instead of this program's file
    relaunch: Mutex<Option<PathBuf>>,
    announce: Announce,
}

impl Updater {
    /// `restart`: the app stops and starts again when it is notified;
    /// `announce` gets the version that waits to be installed
    pub fn new(
        data_dir: &Path,
        restart: Arc<Notify>,
        announce: impl Fn(&str) + Send + Sync + 'static,
    ) -> Updater {
        // to try an update out; a release has one source and one key
        let test = |name: &str, real: &str| {
            std::env::var(name)
                .ok()
                .filter(|_| cfg!(debug_assertions))
                .unwrap_or_else(|| real.to_string())
        };
        let origin = test("VYNKOR_UPDATE_ORIGIN", ORIGIN);
        Updater {
            package: Package::detect(),
            version: env!("CARGO_PKG_VERSION").into(),
            url: format!("{origin}updates.json"),
            origin,
            key: test("VYNKOR_UPDATE_KEY", UPDATE_KEY),
            dir: data_dir.join("updates"),
            state: Mutex::new(State::Unknown),
            busy: tokio::sync::Mutex::new(()),
            restart,
            relaunch: Mutex::new(None),
            announce: Box::new(announce),
        }
    }

    fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, s: State) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    pub fn relaunch(&self) -> Option<PathBuf> {
        self.relaunch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn manual(&self) -> PathBuf {
        self.dir.join("manual")
    }

    fn auto(&self) -> bool {
        !self.manual().exists()
    }

    fn set_auto(&self, on: bool) -> anyhow::Result<()> {
        if on {
            match std::fs::remove_file(self.manual()) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => return Ok(()),
            }
        }
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.manual(), "")?;
        Ok(())
    }

    /// `{state, version, percent, error, auto, can_install}`; `version` is the new one
    pub fn view(&self) -> Response {
        let (state, version, percent, error) = match self.state() {
            State::Unknown => ("unknown", String::new(), 0, String::new()),
            State::Checking => ("checking", String::new(), 0, String::new()),
            State::Current => ("current", String::new(), 0, String::new()),
            State::Available(r) => ("available", r.version, 0, String::new()),
            State::Downloading(r, p) => ("downloading", r.version, p, String::new()),
            State::Ready(r) => ("ready", r.version, 100, String::new()),
            State::Installing(r) => ("installing", r.version, 100, String::new()),
            State::Failed(e) => ("failed", String::new(), 0, e),
        };
        Response::Update {
            data: json!({
                "state": state, "version": version, "percent": percent, "error": error,
                "auto": self.auto(), "can_install": self.package != Package::Other,
            }),
        }
    }

    pub async fn handle(self: &Arc<Self>, req: &ipc_local::Request) -> Response {
        use ipc_local::Request;
        match req {
            Request::UpdateCheck => {
                let me = self.clone();
                tokio::spawn(async move { me.look(true).await });
                // the window asks again at once and must not see the old answer
                tokio::task::yield_now().await;
            }
            Request::UpdateInstall => {
                let State::Ready(release) = self.state() else {
                    return Response::Error {
                        message: "There is no update to install yet.".into(),
                    };
                };
                let me = self.clone();
                tokio::spawn(async move { me.install(release).await });
                tokio::task::yield_now().await;
            }
            Request::UpdateAuto { on } => {
                if let Err(e) = self.set_auto(*on) {
                    return Response::Error {
                        message: format!("{e:#}"),
                    };
                }
            }
            _ => {}
        }
        self.view()
    }

    /// looks by itself while the app runs
    pub async fn run(self: Arc<Self>) {
        self.tidy();
        tokio::time::sleep(FIRST_LOOK).await;
        loop {
            if self.auto() {
                self.look(true).await;
            }
            let failed = matches!(self.state(), State::Failed(_));
            tokio::time::sleep(if failed { RETRY } else { EVERY }).await;
        }
    }

    /// the version replaced last time, kept until the new one has started
    fn tidy(&self) {
        if let Package::MacApp(app) = &self.package {
            let _ = std::fs::remove_dir_all(app.with_file_name(PREVIOUS));
        }
    }

    async fn look(&self, download: bool) {
        // a second question while one is being answered adds nothing
        let Ok(_busy) = self.busy.try_lock() else {
            return;
        };
        let before = self.state();
        if !matches!(before, State::Ready(_)) {
            self.set(State::Checking);
        }
        let found = match self.fetch_list().await {
            Ok(r) => r.filter(|r| number(&r.version) > number(&self.version)),
            Err(e) => {
                warn!(error = %format!("{e:#}"), "update check failed");
                // what is downloaded can be installed without a network
                if !matches!(before, State::Ready(_)) {
                    self.set(State::Failed(format!("{e:#}")));
                }
                return;
            }
        };
        let Some(release) = found else {
            self.clear_downloads(None);
            self.set(State::Current);
            return;
        };
        if self.package == Package::Other || !download {
            self.set(State::Available(release));
            return;
        }
        if before == State::Ready(release.clone()) {
            return;
        }
        self.clear_downloads(Some(&release));
        match self.download(&release).await {
            Ok(()) => {
                info!(version = release.version, "update downloaded");
                (self.announce)(&release.version);
                self.set(State::Ready(release));
            }
            Err(e) => {
                warn!(error = %format!("{e:#}"), "update download failed");
                self.set(State::Failed(format!("{e:#}")));
            }
        }
    }

    fn client(&self) -> anyhow::Result<reqwest::Client> {
        Ok(reqwest::Client::builder()
            .user_agent("vynkor-desktop")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .build()?)
    }

    async fn fetch_list(&self) -> anyhow::Result<Option<Release>> {
        let mut resp = self
            .client()?
            .get(&self.url)
            .send()
            .await
            .context("cannot reach dl.vynkor.win")?;
        // nothing was ever published for updates
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(resp.status().is_success(), "HTTP {}", resp.status());
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            ensure!(body.len() <= MAX_LIST, "the update list is damaged");
        }
        parse(&body, &self.key, &self.origin, &self.package.key())
    }

    fn file(&self, release: &Release) -> PathBuf {
        let ext = match self.package {
            Package::Deb => "deb",
            Package::MacApp(_) => "zip",
            _ => "AppImage",
        };
        self.dir.join(format!("Vynkor-{}.{ext}", release.version))
    }

    fn clear_downloads(&self, keep: Option<&Release>) {
        let keep = keep.map(|r| self.file(r));
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path != self.manual() && Some(&path) != keep.as_ref() {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    async fn download(&self, release: &Release) -> anyhow::Result<()> {
        let target = self.file(release);
        if check(&target, release).is_ok() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        self.set(State::Downloading(release.clone(), 0));
        let mut resp = self
            .client()?
            .get(&release.url)
            .send()
            .await
            .context("cannot reach dl.vynkor.win")?;
        ensure!(resp.status().is_success(), "HTTP {}", resp.status());
        let part = target.with_extension("part");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&part)?;
        let mut got = 0u64;
        while let Some(chunk) = resp.chunk().await.context("the download broke off")? {
            got += chunk.len() as u64;
            ensure!(got <= release.size, "the download is not the signed file");
            file.write_all(&chunk).context("cannot save the update")?;
            let percent = (got * 100 / release.size) as u8;
            self.set(State::Downloading(release.clone(), percent));
        }
        file.sync_all()?;
        let (p, r) = (part.clone(), release.clone());
        if let Err(e) = tokio::task::spawn_blocking(move || check(&p, &r)).await? {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
        std::fs::rename(&part, &target)?;
        Ok(())
    }

    async fn install(self: Arc<Self>, release: Release) {
        let Ok(_busy) = self.busy.try_lock() else {
            return;
        };
        self.set(State::Installing(release.clone()));
        let (package, file) = (self.package.clone(), self.file(&release));
        let r = release.clone();
        let done = tokio::task::spawn_blocking(move || {
            // it lay in a folder other programs can write to
            check(&file, &r)?;
            match package {
                Package::AppImage(image) => replace_image(&file, &image).map(Some),
                Package::Deb => install_deb(&file).map(Some),
                Package::MacApp(app) => replace_mac_app(&file, &app).map(|()| None),
                Package::Other => bail!("this copy of Vynkor cannot replace itself"),
            }
        })
        .await
        .unwrap_or_else(|e| Err(anyhow!("{e}")));
        match done {
            Ok(program) => {
                info!(version = release.version, "update installed, restarting");
                if let Some(program) = program {
                    *self.relaunch.lock().unwrap_or_else(|e| e.into_inner()) = Some(program);
                    self.restart.notify_one();
                }
            }
            Err(e) => {
                warn!(error = %format!("{e:#}"), "update not installed");
                self.set(State::Failed(format!("{e:#}")));
            }
        }
    }
}

/// is this the file the list was signed for
fn check(path: &Path, release: &Release) -> anyhow::Result<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() == release.size,
        "the download is not the signed file"
    );
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    let sum: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        sum.eq_ignore_ascii_case(&release.sha256),
        "the download is not the signed file"
    );
    Ok(())
}

/// the running copy keeps the old file open, so its name can go to the new one
fn replace_image(new: &Path, image: &Path) -> anyhow::Result<PathBuf> {
    let image = image.canonicalize()?;
    let staged = image.with_file_name(format!(".vynkor-update-{}", std::process::id()));
    let result = (|| {
        std::fs::copy(new, &staged)?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        std::fs::File::open(&staged)?.sync_all()?;
        std::fs::rename(&staged, &image)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result.with_context(|| format!("cannot replace {}", image.display()))?;
    Ok(image)
}

fn install_deb(file: &Path) -> anyhow::Result<PathBuf> {
    let status = Command::new("pkexec")
        .args(["/usr/bin/apt-get", "install", "-y"])
        .arg(file)
        .stdin(Stdio::null())
        .status()
        .context("cannot ask for the password (pkexec)")?;
    match status.code() {
        Some(0) => Ok("/usr/bin/vynkor-desktop".into()),
        Some(126 | 127) => bail!("the installation was not allowed"),
        _ => bail!("apt could not install the update"),
    }
}

const PREVIOUS: &str = ".Vynkor-previous.app";

fn run(program: &str, args: &[&Path]) -> anyhow::Result<()> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    ensure!(
        out.status.success(),
        "{program}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

/// Puts the new app in place and has the launcher quit; a small helper that
/// outlives both opens the new one. The same steps as `packaging/macos/install.sh`.
fn replace_mac_app(zip: &Path, app: &Path) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let staged = app.with_file_name(".Vynkor-update");
    let _ = std::fs::remove_dir_all(&staged);
    let previous = app.with_file_name(PREVIOUS);
    let result = (|| {
        std::fs::create_dir(&staged)
            .with_context(|| format!("cannot write next to {}", app.display()))?;
        run(
            "/usr/bin/ditto",
            &["-x".as_ref(), "-k".as_ref(), zip, &staged],
        )?;
        let new = staged.join("Vynkor.app");
        run(
            "/usr/bin/codesign",
            &[
                "--verify".as_ref(),
                "--deep".as_ref(),
                "--strict".as_ref(),
                &new,
            ],
        )?;
        let _ = std::fs::remove_dir_all(&previous);
        std::fs::rename(app, &previous)?;
        std::fs::rename(&new, app).inspect_err(|_| {
            let _ = std::fs::rename(&previous, app);
        })?;
        anyhow::Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staged);
    result?;
    // without a certificate the permissions belong to one exact build: the old
    // entries would show as allowed and not work
    let signature = Command::new("/usr/bin/codesign")
        .arg("-dv")
        .arg(app)
        .output();
    if signature.is_ok_and(|o| String::from_utf8_lossy(&o.stderr).contains("Signature=adhoc")) {
        let _ = Command::new("/usr/bin/tccutil")
            .args(["reset", "All", "io.github.vynkor-core.Vynkor"])
            .output();
    }
    let launcher = std::os::unix::process::parent_id().to_string();
    Command::new("/bin/sh")
        .args([
            "-c",
            r#"while kill -0 "$1" 2>/dev/null; do sleep 0.3; done; exec open "$2""#,
            "sh",
            &launcher,
        ])
        .arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    // it stops this process on its way out
    run("/bin/kill", &["-TERM".as_ref(), launcher.as_ref()])
}

#[cfg(test)]
#[path = "updates_tests.rs"]
mod tests;
