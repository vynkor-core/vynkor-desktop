//! model download on first use: sherpa-onnx release archives, pinned by sha256.
//! An interrupted or corrupt download never leaves a model dir behind: the
//! archive lands in `*.partial`, is verified, unpacked aside, then renamed.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tracing::info;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    Stt,
    Tts,
}

impl ModelKind {
    fn dir(self) -> &'static str {
        match self {
            ModelKind::Stt => "stt",
            ModelKind::Tts => "tts",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub kind: ModelKind,
}

/// zipformer transducer, Russian, int8
pub const DEFAULT_STT: ModelSpec = ModelSpec {
    name: "sherpa-onnx-zipformer-ru-int8-2025-04-20",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-zipformer-ru-int8-2025-04-20.tar.bz2",
    sha256: "d6a651569aacc9a177259fa54705dd76acae23f6a4d62ea6797bd220d4b57163",
    kind: ModelKind::Stt,
};

/// piper voice ru_RU-denis-medium
pub const DEFAULT_TTS: ModelSpec = ModelSpec {
    name: "vits-piper-ru_RU-denis-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-ru_RU-denis-medium.tar.bz2",
    sha256: "efa4c18e0b5e32b81d1b6df36b9d312831e5d545200e27848ef926a4cd930300",
    kind: ModelKind::Tts,
};

/// `<root>/{stt,tts}/<name>`, downloading it first if missing. `progress`
/// gets 0..=100 in steps of 10 when the server sends a length.
pub async fn ensure_model(
    spec: &ModelSpec,
    root: &Path,
    progress: impl Fn(u8),
) -> anyhow::Result<PathBuf> {
    let parent = root.join(spec.kind.dir());
    let dir = parent.join(spec.name);
    if dir.is_dir() {
        return Ok(dir);
    }
    std::fs::create_dir_all(&parent).with_context(|| format!("creating {}", parent.display()))?;
    let partial = parent.join(format!("{}.tar.bz2.partial", spec.name));
    let result = fetch(spec, &partial, &progress).await;
    let result = match result {
        Ok(()) => unpack(&partial, &parent, spec.name).await,
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(&partial);
    result?;
    info!(model = spec.name, dir = %dir.display(), "voice model ready");
    Ok(dir)
}

async fn fetch(spec: &ModelSpec, partial: &Path, progress: &impl Fn(u8)) -> anyhow::Result<()> {
    let ctx = || format!("downloading {}", spec.url);
    let resp = reqwest::get(spec.url)
        .await
        .and_then(|r| r.error_for_status())
        .with_context(ctx)?;
    let total = resp.content_length();
    let mut file = std::fs::File::create(partial)
        .with_context(|| format!("creating {}", partial.display()))?;
    let mut hash = Sha256::new();
    let (mut got, mut step) = (0u64, 0u8);
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.with_context(ctx)?;
        hash.update(&chunk);
        file.write_all(&chunk)
            .with_context(|| format!("writing {}", partial.display()))?;
        got += chunk.len() as u64;
        if let Some(total) = total.filter(|t| *t > 0) {
            let pct = (got * 100 / total).min(100) as u8;
            if pct / 10 > step / 10 {
                step = pct;
                info!(model = spec.name, "voice model download {pct}%");
                progress(pct / 10 * 10);
            }
        }
    }
    file.flush()?;
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if digest != spec.sha256 {
        bail!(
            "{}: sha256 mismatch (got {digest}, want {})",
            spec.url,
            spec.sha256
        );
    }
    Ok(())
}

/// unpacks next to the final dir, then renames into place
async fn unpack(archive: &Path, parent: &Path, name: &str) -> anyhow::Result<()> {
    let (archive, parent, name) = (
        archive.to_path_buf(),
        parent.to_path_buf(),
        name.to_string(),
    );
    tokio::task::spawn_blocking(move || {
        let tmp = parent.join(format!(".{name}.unpack"));
        let _ = std::fs::remove_dir_all(&tmp);
        let r = (|| {
            let f = std::fs::File::open(&archive)?;
            tar::Archive::new(bzip2::read::BzDecoder::new(f))
                .unpack(&tmp)
                .with_context(|| format!("unpacking {}", archive.display()))?;
            // release archives hold one top-level dir; use it as the model dir
            let entries: Vec<_> = std::fs::read_dir(&tmp)?.flatten().collect();
            let root = match entries.as_slice() {
                [only] if only.path().is_dir() => only.path(),
                _ => tmp.clone(),
            };
            std::fs::rename(&root, parent.join(&name))?;
            anyhow::Ok(())
        })();
        let _ = std::fs::remove_dir_all(&tmp);
        r
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// a tar.bz2 holding `<top>/encoder.onnx`
    fn archive(top: &str) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        let body = b"onnx bytes";
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, format!("{top}/encoder.onnx"), &body[..])
            .unwrap();
        let raw = tar.into_inner().unwrap();
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(&raw).unwrap();
        bz.finish().unwrap()
    }

    fn sha(b: &[u8]) -> String {
        Sha256::digest(b)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// serves `body` to every request; counts them
    async fn serve(body: Vec<u8>) -> (String, Arc<AtomicUsize>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/m.tar.bz2", l.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                h.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = c.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = c.write_all(head.as_bytes()).await;
                let _ = c.write_all(&body).await;
            }
        });
        (url, hits)
    }

    fn spec(url: String, sha256: String) -> ModelSpec {
        ModelSpec {
            name: "m",
            url: Box::leak(url.into_boxed_str()),
            sha256: Box::leak(sha256.into_boxed_str()),
            kind: ModelKind::Stt,
        }
    }

    #[tokio::test]
    async fn ensure_model_downloads_verifies_extracts() {
        let body = archive("m");
        let s = sha(&body);
        let (url, _) = serve(body).await;
        let root = tempfile::tempdir().unwrap();
        let seen = std::sync::Mutex::new(Vec::new());
        let dir = ensure_model(&spec(url, s), root.path(), |p| seen.lock().unwrap().push(p))
            .await
            .unwrap();
        assert_eq!(dir, root.path().join("stt/m"));
        assert_eq!(
            std::fs::read(dir.join("encoder.onnx")).unwrap(),
            b"onnx bytes"
        );
        assert_eq!(seen.lock().unwrap().last(), Some(&100));
        // nothing but the model is left in the kind dir
        let left: Vec<_> = std::fs::read_dir(root.path().join("stt"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("m")]);
    }

    #[tokio::test]
    async fn bad_sha_leaves_no_model() {
        let (url, _) = serve(archive("m")).await;
        let root = tempfile::tempdir().unwrap();
        let err = ensure_model(&spec(url.clone(), "00".repeat(32)), root.path(), |_| {})
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(&url) && msg.contains("sha256"), "{msg}");
        let left: Vec<_> = std::fs::read_dir(root.path().join("stt"))
            .unwrap()
            .flatten()
            .collect();
        assert!(left.is_empty(), "left behind: {left:?}");
    }

    #[tokio::test]
    async fn existing_model_is_not_redownloaded() {
        let (url, hits) = serve(Vec::new()).await;
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("stt/m")).unwrap();
        let dir = ensure_model(&spec(url, "x".into()), root.path(), |_| {})
            .await
            .unwrap();
        assert_eq!(dir, root.path().join("stt/m"));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn http_error_names_the_url() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/gone.tar.bz2", l.local_addr().unwrap());
        drop(l);
        let root = tempfile::tempdir().unwrap();
        let err = ensure_model(&spec(url.clone(), "x".into()), root.path(), |_| {})
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains(&url), "{err:#}");
        assert!(!root.path().join("stt/m").exists());
    }
}
