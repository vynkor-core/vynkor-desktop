//! The signed list of updates: what the app downloads by and what the root
//! helper of the .deb package checks again before it installs anything.
//!
//! The list is signed with a key of its own, which is on no server and not in
//! CI (the plugin store's key is): whoever gets hold of the file storage or of
//! the store's key still cannot hand out another program.

use std::io::{Read, Write};
use std::sync::Arc;

use anyhow::{anyhow, bail, ensure, Context};
use serde::Deserialize;

pub const ORIGIN: &str = "https://dl.vynkor.win/desktop/";
/// the public half of the update key, as in `packaging/sign-updates.py`
pub const UPDATE_KEY: &str = "958811eb84e171c630325874f48ab2e18e099f1d206301eb2be60c7f2edb35f1";
/// goes before the signed text, so that no other signature of this key fits here
pub const PURPOSE: &str = "vynkor-desktop-update-v1\n";
pub const MAX_LIST: usize = 64 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024;
const NOT_THE_FILE: &str = "the download is not the signed file";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    /// the list it was read from, as it was signed
    #[serde(skip)]
    pub list: Arc<Vec<u8>>,
}

pub fn number(version: &str) -> Option<(u64, u64, u64)> {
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

/// this computer's .deb in the list
pub fn deb_key() -> String {
    format!("linux-{}-deb", std::env::consts::ARCH)
}

/// the text of a `{payload, signature}` file, once its signature for `purpose` is good
pub fn signed_text(list: &[u8], pinned: &str, purpose: &str) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct Signed {
        payload: String,
        signature: String,
    }
    let signed: Signed = serde_json::from_slice(list).context("the update list is damaged")?;
    let (public, signature) = unhex(pinned)
        .zip(unhex(&signed.signature))
        .ok_or_else(|| anyhow!("the update list is not signed"))?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public)
        .verify(
            format!("{purpose}{}", signed.payload).as_bytes(),
            &signature,
        )
        .map_err(|_| anyhow!("the update list has a wrong signature"))?;
    Ok(signed.payload)
}

/// the entry `key` of the signed list; None when nothing was published for it
pub fn parse(
    list: &[u8],
    pinned: &str,
    origin: &str,
    key: &str,
) -> anyhow::Result<Option<Release>> {
    #[derive(Deserialize)]
    struct List {
        files: std::collections::HashMap<String, serde_json::Value>,
    }
    let text = signed_text(list, pinned, PURPOSE)?;
    let mut entries: List = serde_json::from_str(&text).context("the update list is damaged")?;
    let Some(entry) = entries.files.remove(key) else {
        return Ok(None);
    };
    let mut release: Release =
        serde_json::from_value(entry).context("the update list is damaged")?;
    ensure!(
        number(&release.version).is_some()
            && release.url.starts_with(origin)
            && (1..=MAX_FILE).contains(&release.size)
            && release.sha256.len() == 64,
        "the update list is damaged"
    );
    release.list = Arc::new(list.to_vec());
    Ok(Some(release))
}

/// Copies `from` to `to` and fails unless it is exactly the signed file. `to`
/// may hold anything after a failure.
pub fn copy_checked(
    from: &mut impl Read,
    to: &mut impl Write,
    release: &Release,
) -> anyhow::Result<()> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0; 1 << 16];
    let mut got = 0u64;
    // one byte more than the size is enough to know that it is another file
    let mut from = from.take(release.size + 1);
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        got += n as u64;
        ensure!(got <= release.size, NOT_THE_FILE);
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
    }
    let sum: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        got == release.size && sum.eq_ignore_ascii_case(&release.sha256),
        NOT_THE_FILE
    );
    Ok(())
}

/// What the helper reads: the length of the list (4 bytes, big endian), the
/// list, the package.
pub fn send(release: &Release, package: &mut impl Read, to: &mut impl Write) -> anyhow::Result<()> {
    to.write_all(&u32::try_from(release.list.len())?.to_be_bytes())?;
    to.write_all(&release.list)?;
    std::io::copy(package, to)?;
    Ok(())
}

/// The other end of [`send`], which trusts nothing of it: the list has to be
/// signed with `pinned`, name a .deb newer than `installed`, and the package has
/// to be that one. It is written to `to`.
pub fn receive(
    from: &mut impl Read,
    pinned: &str,
    installed: &str,
    to: &mut impl Write,
) -> anyhow::Result<Release> {
    let mut len = [0; 4];
    from.read_exact(&mut len).context("no update was given")?;
    let len = u32::from_be_bytes(len) as usize;
    ensure!(len <= MAX_LIST, "the update list is damaged");
    let mut list = vec![0; len];
    from.read_exact(&mut list)
        .context("the update list is damaged")?;
    let Some(release) = parse(&list, pinned, ORIGIN, &deb_key())? else {
        bail!("the update list has no package for this computer");
    };
    // an old list is signed too: it must not bring an old version back
    let installed = number(installed).context("the installed version is not a release")?;
    ensure!(
        number(&release.version) > Some(installed),
        "this version is installed already, or a newer one"
    );
    copy_checked(from, to, &release)?;
    Ok(release)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
