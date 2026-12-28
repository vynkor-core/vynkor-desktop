//! model download on first use: sherpa-onnx release archives, pinned by sha256.
//! An interrupted or corrupt download never leaves a model dir behind: the
//! archive lands in `*.partial`, is verified, unpacked aside, then renamed.
//! The part that arrived before an interruption stays and is continued.

use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tracing::info;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    Stt,
    Tts,
    /// waits for a name
    Names,
}

impl ModelKind {
    fn dir(self) -> &'static str {
        match self {
            ModelKind::Stt => "stt",
            ModelKind::Tts => "tts",
            ModelKind::Names => "names",
        }
    }
}

/// one download. The voices are free to use commercially (public domain, CC0, CC-BY,
/// Apache or OpenRAIL): several others in the same catalogue are not
#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub kind: ModelKind,
    /// the worker's `--model-type`
    pub engine: &'static str,
    /// the worker's `--voice`, for a model with several
    pub speaker: Option<&'static str>,
    /// size of the download
    pub mb: u32,
}

/// small streaming zipformer, Russian, int8: the `speech` plugin looks for names with it
pub const NAMES_RU: ModelSpec = ModelSpec {
    name: "sherpa-onnx-streaming-zipformer-small-ru-vosk-int8-2025-08-16",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-streaming-zipformer-small-ru-vosk-int8-2025-08-16.tar.bz2",
    sha256: "6ba68a01ff3c5445aaf2d61e9b97b026f1149dcc9049d11af3f44f55176341d8",
    kind: ModelKind::Names,
    engine: "names",
    speaker: None,
    mb: 24,
};

/// the same for English: a small zipformer made for this very search
pub const NAMES_EN: ModelSpec = ModelSpec {
    name: "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
    sha256: "f170013b4716e41b62b9bfd809687c207cef798ef9bc6534d524e17af9b6561a",
    kind: ModelKind::Names,
    engine: "names",
    speaker: None,
    mb: 17,
};

/// zipformer transducer, Russian, int8
pub const STT_RU: ModelSpec = ModelSpec {
    name: "sherpa-onnx-zipformer-ru-int8-2025-04-20",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-zipformer-ru-int8-2025-04-20.tar.bz2",
    sha256: "d6a651569aacc9a177259fa54705dd76acae23f6a4d62ea6797bd220d4b57163",
    kind: ModelKind::Stt,
    engine: "transducer",
    speaker: None,
    mb: 57,
};

/// NeMo FastConformer: Belarusian, Croatian, English, French, German, Italian, Polish,
/// Russian, Spanish and Ukrainian in one model, with punctuation. It tells them apart itself
pub const STT_EUROPE: ModelSpec = ModelSpec {
    name: "sherpa-onnx-nemo-fast-conformer-transducer-be-de-en-es-fr-hr-it-pl-ru-uk-20k-int8",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-fast-conformer-transducer-be-de-en-es-fr-hr-it-pl-ru-uk-20k-int8.tar.bz2",
    sha256: "06072bad277f0f4c29cc866d7c62b0e47936da39afafeae453faa925025ccad6",
    kind: ModelKind::Stt,
    engine: "transducer",
    speaker: None,
    mb: 101,
};

/// NeMo FastConformer, Portuguese
pub const STT_PT: ModelSpec = ModelSpec {
    name: "sherpa-onnx-nemo-transducer-stt_pt_fastconformer_hybrid_large_pc-int8",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-transducer-stt_pt_fastconformer_hybrid_large_pc-int8.tar.bz2",
    sha256: "870714949ac14c5a81a14e9f87f3e5e1bc81b127e23daff40c935de690a91bd2",
    kind: ModelKind::Stt,
    engine: "transducer",
    speaker: None,
    mb: 101,
};

/// SenseVoice: Chinese, Cantonese, Japanese, Korean. The 2025 build is tuned for Cantonese
/// and hears neither Japanese nor Korean
pub const STT_ASIA: ModelSpec = ModelSpec {
    name: "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2",
    sha256: "7d1efa2138a65b0b488df37f8b89e3d91a60676e416f515b952358d83dfd347e",
    kind: ModelKind::Stt,
    engine: "sense-voice",
    speaker: None,
    mb: 155,
};

/// Omnilingual ASR, 1600 languages: for those with no model of their own
pub const STT_WORLD: ModelSpec = ModelSpec {
    name: "sherpa-onnx-omnilingual-asr-1600-languages-300M-ctc-v2-int8-2026-02-05",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-omnilingual-asr-1600-languages-300M-ctc-v2-int8-2026-02-05.tar.bz2",
    sha256: "951b32409aade32bd525310bb39e9666773ba3fc611a39e817f620936d76c631",
    kind: ModelKind::Stt,
    engine: "omnilingual",
    speaker: None,
    mb: 278,
};

/// piper voice ru_RU-denis
pub const TTS_RU: ModelSpec = ModelSpec {
    name: "vits-piper-ru_RU-denis-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-ru_RU-denis-medium.tar.bz2",
    sha256: "efa4c18e0b5e32b81d1b6df36b9d312831e5d545200e27848ef926a4cd930300",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice en_US-ljspeech
pub const TTS_EN: ModelSpec = ModelSpec {
    name: "vits-piper-en_US-ljspeech-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-en_US-ljspeech-medium.tar.bz2",
    sha256: "3dfb4b759d8be032a4903a9538d128b0fda2a06ab1de6cbc2d93a97e2dd83dba",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice de_DE-thorsten
pub const TTS_DE: ModelSpec = ModelSpec {
    name: "vits-piper-de_DE-thorsten-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-de_DE-thorsten-medium.tar.bz2",
    sha256: "50487d9c95fdf2191f31d2588569381063ba1591dcd4c7d4bdd30f12b2191714",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice fr_FR-siwis
pub const TTS_FR: ModelSpec = ModelSpec {
    name: "vits-piper-fr_FR-siwis-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-fr_FR-siwis-medium.tar.bz2",
    sha256: "375909aa30842b3a4efa10b1beb1d761af792960ae6873b4d53889f96c66195b",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice es_ES-davefx
pub const TTS_ES: ModelSpec = ModelSpec {
    name: "vits-piper-es_ES-davefx-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-es_ES-davefx-medium.tar.bz2",
    sha256: "a3f6beb54a9cb893279f72978a22f807a4d9fc9c7848157b524d5cc7b7f58b22",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice it_IT-paola
pub const TTS_IT: ModelSpec = ModelSpec {
    name: "vits-piper-it_IT-paola-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-it_IT-paola-medium.tar.bz2",
    sha256: "7541f75778afa164e44e34baaef63befad7698595df26a95ca944b63ef1a16b4",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice pt_BR-faber
pub const TTS_PT: ModelSpec = ModelSpec {
    name: "vits-piper-pt_BR-faber-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-pt_BR-faber-medium.tar.bz2",
    sha256: "7add3f923ad6bc25ca8a192805fd1a64d1b3893e4611c4a9719545a825039a83",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice pl_PL-gosia
pub const TTS_PL: ModelSpec = ModelSpec {
    name: "vits-piper-pl_PL-gosia-medium",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-pl_PL-gosia-medium.tar.bz2",
    sha256: "75bd34dcbdc4dd98d763954756b4b34b4208100497c836381542e4d73dcefa9c",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 64,
};

/// piper voice kk_KZ-issai
pub const TTS_KK: ModelSpec = ModelSpec {
    name: "vits-piper-kk_KZ-issai-high",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-kk_KZ-issai-high.tar.bz2",
    sha256: "6c59955f7f5e3fc50b130ced59a430eb4ef62d69155af4ce836db0dde4a42682",
    kind: ModelKind::Tts,
    engine: "piper",
    speaker: None,
    mb: 123,
};

/// Kokoro 1.1, a Chinese woman's voice
pub const TTS_ZH: ModelSpec = ModelSpec {
    name: "kokoro-int8-multi-lang-v1_1",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-int8-multi-lang-v1_1.tar.bz2",
    sha256: "259c9c8bc906d6078e4e0570421885dabb68b539c2f970fcbb890a58eeaf3e9c",
    kind: ModelKind::Tts,
    engine: "kokoro",
    speaker: Some("sid:3"),
    mb: 140,
};

/// Supertonic 3: one voice for the languages in [`SUPERTONIC`]
pub const TTS_MANY: ModelSpec = ModelSpec {
    name: "sherpa-onnx-supertonic-3-tts-int8-2026-05-11",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-supertonic-3-tts-int8-2026-05-11.tar.bz2",
    sha256: "82fa96f91c4ef8abaae3a14a3f4153facf88bed821d1f7331cec2700f432c427",
    kind: ModelKind::Tts,
    engine: "supertonic",
    speaker: None,
    mb: 122,
};

/// the languages of [`TTS_MANY`]
const SUPERTONIC: &[&str] = &[
    "en", "ko", "ja", "ar", "bg", "cs", "da", "de", "el", "es", "et", "fi", "fr", "hi", "hr", "hu",
    "id", "it", "lt", "lv", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "tr", "uk", "vi",
];

/// the languages the window offers; any other code in the config works as well
pub const OFFERED: [&str; 16] = [
    "ru", "en", "uz", "kk", "uk", "be", "tr", "de", "fr", "es", "it", "pt", "pl", "zh", "ja", "ko",
];

/// `pt-BR` and `pt_br` are `pt`
pub fn base_language(code: &str) -> String {
    code.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// what understands `language`; empty: whichever is spoken, as far as one model can
pub fn stt_for(language: &str) -> &'static ModelSpec {
    match base_language(language).as_str() {
        "ru" => &STT_RU,
        "" | "be" | "de" | "en" | "es" | "fr" | "hr" | "it" | "pl" | "uk" => &STT_EUROPE,
        "pt" => &STT_PT,
        "zh" | "yue" | "ja" | "ko" => &STT_ASIA,
        _ => &STT_WORLD,
    }
}

/// what reads `language` out (piper has a Ukrainian voice too, but it comes out as noise
/// here); None: there is no free voice for it. Empty (whichever is
/// spoken) keeps the Russian voice such setups always had
pub fn tts_for(language: &str) -> Option<&'static ModelSpec> {
    Some(match base_language(language).as_str() {
        "" | "ru" => &TTS_RU,
        "en" => &TTS_EN,
        "de" => &TTS_DE,
        "fr" => &TTS_FR,
        "es" => &TTS_ES,
        "it" => &TTS_IT,
        "pt" => &TTS_PT,
        "pl" => &TTS_PL,
        "kk" => &TTS_KK,
        "zh" => &TTS_ZH,
        l if SUPERTONIC.contains(&l) => &TTS_MANY,
        _ => return None,
    })
}

/// what hears a name said in `language`: the Russian model where people write in Cyrillic (and
/// for no language in particular, as `tts_for`), the English one elsewhere
pub fn names_for(language: &str) -> &'static ModelSpec {
    match base_language(language).as_str() {
        "" | "ru" | "be" | "uk" | "kk" => &NAMES_RU,
        _ => &NAMES_EN,
    }
}

/// already on the disk
pub fn have(spec: &ModelSpec, root: &Path) -> bool {
    root.join(spec.kind.dir()).join(spec.name).is_dir()
}

/// `<root>/{stt,tts}/<name>`, downloading it first if missing. `progress`
/// gets 0..=100 when the server sends a length.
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
    let partial = parent.join(format!("{}{PARTIAL}", spec.name));
    drop_other_partials(&parent, &partial);
    fetch(spec, &partial, &progress).await?;
    unpack(&partial, &parent, spec.name).await?;
    info!(model = spec.name, dir = %dir.display(), "voice model ready");
    Ok(dir)
}

const PARTIAL: &str = ".tar.bz2.partial";

/// halves of models nobody waits for any more (the language was changed)
fn drop_other_partials(parent: &Path, keep: &Path) {
    for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let p = e.path();
        if p != keep && p.to_string_lossy().ends_with(PARTIAL) {
            let _ = std::fs::remove_file(p);
        }
    }
}

async fn fetch(spec: &ModelSpec, partial: &Path, progress: &impl Fn(u8)) -> anyhow::Result<()> {
    let ctx = || format!("downloading {}", spec.url);
    let mut hash = Sha256::new();
    let mut got = match std::fs::File::open(partial) {
        Ok(mut f) => std::io::copy(&mut f, &mut hash)?,
        Err(_) => 0,
    };
    let mut req = reqwest::Client::new().get(spec.url);
    if got > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={got}-"));
    }
    let resp = req.send().await.with_context(ctx)?;
    // the whole archive was already here
    let complete = got > 0 && resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE;
    if !complete {
        let resp = resp.error_for_status().with_context(ctx)?;
        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            (got, hash) = (0, Sha256::new());
        }
        let total = resp.content_length().map(|rest| got + rest);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(partial)
            .with_context(|| format!("creating {}", partial.display()))?;
        file.set_len(got)?;
        file.seek(std::io::SeekFrom::End(0))?;
        let mut step = None;
        let mut body = resp.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.with_context(ctx)?;
            hash.update(&chunk);
            file.write_all(&chunk)
                .with_context(|| format!("writing {}", partial.display()))?;
            got += chunk.len() as u64;
            if let Some(total) = total.filter(|t| *t > 0) {
                let pct = (got * 100 / total).min(100) as u8;
                if step != Some(pct) {
                    if step.is_none_or(|s| pct / 10 > s / 10) {
                        info!(model = spec.name, "voice model download {pct}%");
                    }
                    step = Some(pct);
                    progress(pct);
                }
            }
        }
        file.flush()?;
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if digest != spec.sha256 {
        // nothing to continue from
        let _ = std::fs::remove_file(partial);
        bail!(
            "{}: sha256 mismatch (got {digest}, want {})",
            spec.url,
            spec.sha256
        );
    }
    Ok(())
}

/// one at a time: an unpack goes on after its caller gave up (the language was changed),
/// and the next caller may want the same model
static UNPACKING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// unpacks next to the final dir, then renames into place; the archive is gone after that
async fn unpack(archive: &Path, parent: &Path, name: &str) -> anyhow::Result<()> {
    let (archive, parent, name) = (
        archive.to_path_buf(),
        parent.to_path_buf(),
        name.to_string(),
    );
    tokio::task::spawn_blocking(move || {
        let _one = UNPACKING.lock().unwrap_or_else(|e| e.into_inner());
        if parent.join(&name).is_dir() {
            return Ok(());
        }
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
        let _ = std::fs::remove_file(&archive);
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
            engine: "transducer",
            speaker: None,
            mb: 1,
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

    /// answers ranges like GitHub does; hangs up after `cut` bytes the first time
    async fn serve_cut(body: Vec<u8>, cut: usize) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/m.tar.bz2", l.local_addr().unwrap());
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let n = c.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                let from = head
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .map(|r| r.trim_end_matches('-').parse::<usize>().unwrap());
                let first = log.lock().unwrap().is_empty();
                log.lock().unwrap().push(format!("{from:?}"));
                let rest = &body[from.unwrap_or(0)..];
                let status = if from.is_some() {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let h = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    rest.len()
                );
                let _ = c.write_all(h.as_bytes()).await;
                let _ = c.write_all(if first { &rest[..cut] } else { rest }).await;
            }
        });
        (url, asked)
    }

    #[tokio::test]
    async fn an_interrupted_download_goes_on_where_it_stopped() {
        let body = archive("m");
        let s = sha(&body);
        let (url, asked) = serve_cut(body, 40).await;
        let root = tempfile::tempdir().unwrap();
        let m = spec(url, s);
        ensure_model(&m, root.path(), |_| {}).await.unwrap_err();
        assert!(!have(&m, root.path()));
        ensure_model(&m, root.path(), |_| {}).await.unwrap();
        assert!(have(&m, root.path()));
        assert_eq!(*asked.lock().unwrap(), ["None", "Some(40)"]);
        assert_eq!(
            std::fs::read_dir(root.path().join("stt")).unwrap().count(),
            1
        );
    }

    #[test]
    fn every_language_gets_a_model() {
        assert_eq!(stt_for("ru-RU").name, STT_RU.name);
        assert_eq!(stt_for("").name, STT_EUROPE.name);
        assert_eq!(stt_for("uz").engine, "omnilingual");
        assert_eq!(stt_for("ja").engine, "sense-voice");
        assert_eq!(tts_for("pt_BR").unwrap().name, TTS_PT.name);
        assert_eq!(tts_for("tr").unwrap().engine, "supertonic");
        assert!(tts_for("uz").is_none());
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
