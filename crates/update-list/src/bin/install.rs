//! `/usr/lib/vynkor-desktop/install-update`: the app runs it through pkexec to
//! install a new .deb. It opens no file of the caller: the signed list and the
//! package come over stdin, the package is checked while it is written to a
//! folder only root can enter, and apt gets that copy. So nothing can change
//! between the check and the installation, and whoever calls this can only
//! install a newer Vynkor.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use anyhow::{bail, ensure, Context};

const PACKAGE: &str = "vynkor-desktop";
const DIR: &str = "/var/cache/vynkor-desktop";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // the app shows this line
            eprintln!("{e:#}");
            ExitCode::FAILURE
        }
    }
}

/// a program of the system with nothing of the caller's environment
fn system(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C.UTF-8")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .current_dir("/")
        .stdin(Stdio::null());
    c
}

fn run() -> anyhow::Result<()> {
    ensure!(
        std::env::args_os().len() == 1,
        "the update is read from stdin, there are no options"
    );
    let dir = private_dir(Path::new(DIR)).context("cannot prepare the installation")?;
    let mut deb = tempfile::Builder::new()
        .prefix("vynkor-desktop_")
        .suffix(".deb")
        .tempfile_in(dir)
        .context("cannot prepare the installation")?;
    let release = update_list::receive(
        &mut std::io::stdin().lock(),
        update_list::UPDATE_KEY,
        &installed()?,
        &mut deb,
    )?;
    deb.flush()?;
    deb.as_file().sync_all()?;
    eprintln!("installing {PACKAGE} {}", release.version);
    let out = system("/usr/bin/apt-get")
        .args(["install", "-y", "--no-remove", "--"])
        .arg(deb.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .context("cannot run apt-get")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let why = text.lines().find(|l| l.starts_with("E: ")).unwrap_or("");
        bail!(
            "apt could not install the update {}",
            why.trim_start_matches("E: ")
        );
    }
    Ok(())
}

/// Root's own folder with no access for others. /var/cache is writable for
/// root only, so nobody else can have put something in this place.
fn private_dir(dir: &Path) -> anyhow::Result<&Path> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let meta = std::fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && meta.uid() == 0,
        "{} is not root's folder",
        dir.display()
    );
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    // left by an installation that was cut off
    for old in std::fs::read_dir(dir)?.flatten() {
        let _ = std::fs::remove_file(old.path());
    }
    Ok(dir)
}

fn installed() -> anyhow::Result<String> {
    let out = system("/usr/bin/dpkg-query")
        .args(["--show", "--showformat=${Version}", PACKAGE])
        .output()
        .context("cannot run dpkg-query")?;
    ensure!(out.status.success(), "{PACKAGE} is not installed");
    Ok(String::from_utf8(out.stdout)?)
}
