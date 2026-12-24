//! local stt: sherpa-onnx offline recognizer. Ported from the speech plugin's
//! `listen/src/provider/sherpa.rs`; the model loads on first use.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail};
use sherpa_onnx::{
    OfflineOmnilingualAsrCtcModelConfig, OfflineRecognizer, OfflineRecognizerConfig,
    OfflineSenseVoiceModelConfig, OfflineStream, OfflineTransducerModelConfig,
    OfflineWhisperModelConfig,
};

use voice::pcm::STT_RATE;
use voice::{SttProvider, SttSession};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttModelType {
    Transducer,
    Whisper,
    SenseVoice,
    Omnilingual,
}

pub struct SherpaStt {
    dir: PathBuf,
    model_type: SttModelType,
    threads: i32,
    loaded: Mutex<Option<Arc<OfflineRecognizer>>>,
}

impl SherpaStt {
    pub fn new(model_dir: PathBuf, model_type: SttModelType, threads: i32) -> Self {
        SherpaStt {
            dir: model_dir,
            model_type,
            threads,
            loaded: Mutex::new(None),
        }
    }

    /// `language`: sense-voice takes it at load time and keeps it
    fn recognizer(&self, language: &str) -> anyhow::Result<Arc<OfflineRecognizer>> {
        let mut slot = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = slot.as_ref() {
            return Ok(r.clone());
        }
        let cfg = build_config(&self.dir, self.model_type, language, self.threads)?;
        let r = OfflineRecognizer::create(&cfg).ok_or_else(|| {
            anyhow!(
                "sherpa-onnx failed to load the {:?} model from {}",
                self.model_type,
                self.dir.display()
            )
        })?;
        let r = Arc::new(r);
        *slot = Some(r.clone());
        Ok(r)
    }
}

impl SttProvider for SherpaStt {
    fn start(&self, language: &str) -> anyhow::Result<Box<dyn SttSession>> {
        let recognizer = self.recognizer(language)?;
        let stream = recognizer.create_stream();
        if self.model_type == SttModelType::Whisper {
            stream.set_option("language", language);
        }
        Ok(Box::new(Session { recognizer, stream }))
    }

    fn unload(&self) {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

struct Session {
    recognizer: Arc<OfflineRecognizer>,
    stream: OfflineStream,
}

impl SttSession for Session {
    fn feed(&mut self, samples_16k: &[f32]) {
        self.stream.accept_waveform(STT_RATE as i32, samples_16k);
    }

    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        self.recognizer.decode(&self.stream);
        Ok(self
            .stream
            .get_result()
            .map(|r| r.text.trim().to_string())
            .unwrap_or_default())
    }
}

/// the first name that exists; the error names the first one. Release
/// archives ship `encoder.int8.onnx`, hand-made dirs often `encoder.onnx`
pub(crate) fn require_file(dir: &Path, names: &[&str]) -> anyhow::Result<String> {
    for n in names {
        let p = dir.join(n);
        if p.is_file() {
            return Ok(p.to_string_lossy().into_owned());
        }
    }
    bail!(
        "missing required model file: {}",
        dir.join(names[0]).display()
    )
}

/// `<stem>.onnx`, else `<stem>.int8.onnx`, else a file ending in `-<stem>.int8.onnx`
/// or `-<stem>.onnx` (the 2025 release archives prefix the model name)
fn model_file(dir: &Path, stem: &str) -> anyhow::Result<String> {
    if let Ok(p) = require_file(
        dir,
        &[&format!("{stem}.onnx"), &format!("{stem}.int8.onnx")],
    ) {
        return Ok(p);
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.ends_with(&format!("{stem}.int8.onnx")) || n.ends_with(&format!("{stem}.onnx"))
        })
        .collect();
    // int8 first (what the default model ships), then by name
    found.sort();
    found.sort_by_key(|p| !p.to_string_lossy().contains(".int8."));
    match found.first() {
        Some(p) => Ok(p.to_string_lossy().into_owned()),
        None => bail!(
            "missing required model file: {}",
            dir.join(format!("{stem}.onnx")).display()
        ),
    }
}

fn build_config(
    dir: &Path,
    model_type: SttModelType,
    language: &str,
    threads: i32,
) -> anyhow::Result<OfflineRecognizerConfig> {
    let mut cfg = OfflineRecognizerConfig::default();
    match model_type {
        SttModelType::Transducer => {
            cfg.model_config.transducer = OfflineTransducerModelConfig {
                encoder: Some(model_file(dir, "encoder")?),
                decoder: Some(model_file(dir, "decoder")?),
                joiner: Some(model_file(dir, "joiner")?),
            };
        }
        SttModelType::Whisper => {
            cfg.model_config.whisper = OfflineWhisperModelConfig {
                encoder: Some(model_file(dir, "encoder")?),
                decoder: Some(model_file(dir, "decoder")?),
                task: Some("transcribe".to_string()),
                ..Default::default()
            };
        }
        SttModelType::SenseVoice => {
            cfg.model_config.sense_voice = OfflineSenseVoiceModelConfig {
                model: Some(model_file(dir, "model")?),
                language: Some(language.to_string()),
                // digits and punctuation
                use_itn: true,
            };
        }
        SttModelType::Omnilingual => {
            cfg.model_config.omnilingual = OfflineOmnilingualAsrCtcModelConfig {
                model: Some(model_file(dir, "model")?),
            };
        }
    }
    cfg.model_config.tokens = Some(require_file(dir, &["tokens.txt"])?);
    cfg.model_config.num_threads = threads;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_model_file_is_named() {
        let d = tempfile::tempdir().unwrap();
        let stt = SherpaStt::new(d.path().into(), SttModelType::Transducer, 1);
        let err = stt.start("ru").err().expect("must fail");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("missing required model file") && msg.contains("encoder.onnx"),
            "{msg}"
        );
    }

    #[test]
    fn release_layout_is_found() {
        let d = tempfile::tempdir().unwrap();
        for f in [
            "encoder.int8.onnx",
            "decoder.onnx",
            "joiner.int8.onnx",
            "tokens.txt",
        ] {
            std::fs::write(d.path().join(f), b"x").unwrap();
        }
        let cfg = build_config(d.path(), SttModelType::Transducer, "ru", 1).unwrap();
        let enc = cfg.model_config.transducer.encoder.unwrap();
        assert!(enc.ends_with("encoder.int8.onnx"), "{enc}");
        let prefixed = tempfile::tempdir().unwrap();
        std::fs::write(prefixed.path().join("a-encoder.onnx"), b"x").unwrap();
        std::fs::write(prefixed.path().join("b-encoder.int8.onnx"), b"x").unwrap();
        let p = model_file(prefixed.path(), "encoder").unwrap();
        assert!(p.ends_with("b-encoder.int8.onnx"), "{p}");
    }

    /// `VOICE_TEST_MODELS=~/.local/share/vyn/models cargo test -p vynkor-voice-worker -- --ignored`
    #[test]
    #[ignore]
    fn transcribes_a_recorded_phrase() {
        let root = PathBuf::from(std::env::var("VOICE_TEST_MODELS").expect("VOICE_TEST_MODELS"));
        let dir = root.join("stt/zipformer-ru-int8");
        let wav = std::fs::read(dir.join("test_wavs/0.wav")).unwrap();
        // 16 kHz mono 16-bit, 44-byte header
        let samples: Vec<f32> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
            .collect();
        let stt = SherpaStt::new(dir, SttModelType::Transducer, 2);
        let mut s = stt.start("ru").unwrap();
        s.feed(&samples);
        let text = s.finish().unwrap();
        eprintln!("transcript: {text}");
        assert!(!text.is_empty());
    }
}
