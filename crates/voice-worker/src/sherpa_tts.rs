//! local tts: sherpa-onnx piper (vits), kokoro or supertonic. Ported from the speech
//! plugin's `synth/src/provider/sherpa.rs`; the model loads on first use.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail};
use sherpa_onnx::{
    GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
    OfflineTtsModelConfig, OfflineTtsSupertonicModelConfig, OfflineTtsVitsModelConfig,
};

use crate::sherpa_stt::require_file;
use voice::{split_sentences, Pcm, TtsProvider};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsModelType {
    Piper,
    Kokoro,
    /// one model for many languages; needs to be told which
    Supertonic,
}

pub struct SherpaTts {
    dir: PathBuf,
    model_type: TtsModelType,
    voice: Option<String>,
    language: Option<String>,
    threads: i32,
    loaded: Mutex<Option<Arc<OfflineTts>>>,
}

impl SherpaTts {
    pub fn new(
        model_dir: PathBuf,
        model_type: TtsModelType,
        voice: Option<String>,
        language: Option<String>,
        threads: i32,
    ) -> Self {
        SherpaTts {
            dir: model_dir,
            model_type,
            voice,
            language,
            threads,
            loaded: Mutex::new(None),
        }
    }

    fn engine(&self) -> anyhow::Result<Arc<OfflineTts>> {
        let mut slot = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = slot.as_ref() {
            return Ok(t.clone());
        }
        let cfg = build_config(&self.dir, self.model_type, self.threads)?;
        let t = OfflineTts::create(&cfg).ok_or_else(|| {
            anyhow!(
                "sherpa-onnx failed to load the {:?} voice from {}",
                self.model_type,
                self.dir.display()
            )
        })?;
        let t = Arc::new(t);
        *slot = Some(t.clone());
        Ok(t)
    }
}

impl TtsProvider for SherpaTts {
    fn synthesize(&self, text: &str, sink: &mut dyn FnMut(Pcm) -> bool) -> anyhow::Result<()> {
        let tts = self.engine()?;
        let sid = resolve_sid(self.voice.as_deref(), tts.num_speakers())?;
        let gen = GenerationConfig {
            sid,
            speed: 1.0,
            extra: self
                .language
                .as_ref()
                .filter(|_| self.model_type == TtsModelType::Supertonic)
                .map(|l| HashMap::from([("lang".to_string(), l.as_str().into())])),
            ..Default::default()
        };
        for sentence in split_sentences(text) {
            let audio = tts
                .generate_with_config(&sentence, &gen, None::<fn(&[f32], f32) -> bool>)
                .ok_or_else(|| anyhow!("synthesis failed: sherpa-onnx returned no audio"))?;
            let pcm = Pcm {
                sample_rate: audio.sample_rate().max(1) as u32,
                samples: audio.samples().to_vec(),
            };
            if !sink(pcm) {
                break;
            }
        }
        Ok(())
    }

    fn unload(&self) {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// `sid:N` picks a speaker of a multi-speaker model; anything else is speaker 0
fn resolve_sid(voice: Option<&str>, speakers: i32) -> anyhow::Result<i32> {
    let sid = match voice.and_then(|v| v.strip_prefix("sid:")) {
        Some(n) => n
            .parse::<i32>()
            .map_err(|_| anyhow!("invalid voice sid: {n}"))?,
        None => 0,
    };
    if sid < 0 || sid >= speakers.max(1) {
        bail!("voice sid {sid} is out of range: the model has {speakers} speaker(s)");
    }
    Ok(sid)
}

fn require_dir(dir: &Path, name: &str) -> anyhow::Result<String> {
    let p = dir.join(name);
    if !p.is_dir() {
        bail!("missing required model asset: {}", p.display());
    }
    Ok(p.to_string_lossy().into_owned())
}

/// `model.onnx`, else the only other `*.onnx` (piper archives name it after the voice)
fn onnx_file(dir: &Path) -> anyhow::Result<String> {
    if let Ok(p) = require_file(dir, &["model.onnx"]) {
        return Ok(p);
    }
    let found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "onnx"))
        .collect();
    match found.as_slice() {
        [one] => Ok(one.to_string_lossy().into_owned()),
        _ => bail!(
            "missing required model file: {}",
            dir.join("model.onnx").display()
        ),
    }
}

fn build_config(
    dir: &Path,
    model_type: TtsModelType,
    threads: i32,
) -> anyhow::Result<OfflineTtsConfig> {
    let model = match model_type {
        TtsModelType::Piper => OfflineTtsModelConfig {
            vits: OfflineTtsVitsModelConfig {
                model: Some(onnx_file(dir)?),
                tokens: Some(require_file(dir, &["tokens.txt"])?),
                data_dir: Some(require_dir(dir, "espeak-ng-data")?),
                ..Default::default()
            },
            num_threads: threads,
            ..Default::default()
        },
        TtsModelType::Kokoro => OfflineTtsModelConfig {
            kokoro: OfflineTtsKokoroModelConfig {
                model: Some(require_file(dir, &["model.onnx", "model.int8.onnx"])?),
                voices: Some(require_file(dir, &["voices.bin"])?),
                tokens: Some(require_file(dir, &["tokens.txt"])?),
                data_dir: Some(require_dir(dir, "espeak-ng-data")?),
                // the many-language models look words up here
                lexicon: Some(["lexicon-us-en.txt", "lexicon-zh.txt"].map(|f| dir.join(f)))
                    .filter(|l| l.iter().all(|f| f.is_file()))
                    .map(|l| l.map(|f| f.to_string_lossy().into_owned()).join(",")),
                ..Default::default()
            },
            num_threads: threads,
            ..Default::default()
        },
        TtsModelType::Supertonic => {
            let int8 = |stem: &str| {
                require_file(
                    dir,
                    &[&format!("{stem}.int8.onnx"), &format!("{stem}.onnx")],
                )
            };
            OfflineTtsModelConfig {
                supertonic: OfflineTtsSupertonicModelConfig {
                    duration_predictor: Some(int8("duration_predictor")?),
                    text_encoder: Some(int8("text_encoder")?),
                    vector_estimator: Some(int8("vector_estimator")?),
                    vocoder: Some(int8("vocoder")?),
                    tts_json: Some(require_file(dir, &["tts.json"])?),
                    unicode_indexer: Some(require_file(dir, &["unicode_indexer.bin"])?),
                    voice_style: Some(require_file(dir, &["voice.bin"])?),
                },
                num_threads: threads,
                ..Default::default()
            }
        }
    };
    Ok(OfflineTtsConfig {
        model,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piper_archive_layout_is_found() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("ru_RU-denis-medium.onnx"), b"x").unwrap();
        std::fs::write(d.path().join("tokens.txt"), b"x").unwrap();
        std::fs::create_dir(d.path().join("espeak-ng-data")).unwrap();
        let cfg = build_config(d.path(), TtsModelType::Piper, 1).unwrap();
        let m = cfg.model.vits.model.unwrap();
        assert!(m.ends_with("ru_RU-denis-medium.onnx"), "{m}");
    }

    #[test]
    fn missing_voice_files_are_named() {
        let d = tempfile::tempdir().unwrap();
        let tts = SherpaTts::new(d.path().into(), TtsModelType::Piper, None, None, 1);
        let err = tts.synthesize("x", &mut |_| true).unwrap_err();
        assert!(format!("{err:#}").contains("model.onnx"), "{err:#}");
    }

    #[test]
    fn sid_resolution() {
        assert_eq!(resolve_sid(None, 1).unwrap(), 0);
        assert_eq!(resolve_sid(Some("denis"), 1).unwrap(), 0);
        assert_eq!(resolve_sid(Some("sid:2"), 4).unwrap(), 2);
        assert!(resolve_sid(Some("sid:4"), 4).is_err());
    }

    /// `VOICE_TEST_MODELS=~/.local/share/vyn/models cargo test -p vynkor-voice-worker -- --ignored`
    #[test]
    #[ignore]
    fn synthesizes_privet() {
        let root = PathBuf::from(std::env::var("VOICE_TEST_MODELS").expect("VOICE_TEST_MODELS"));
        let tts = SherpaTts::new(
            root.join("tts/piper-ru_RU-denis-medium"),
            TtsModelType::Piper,
            None,
            None,
            2,
        );
        let mut got = Vec::new();
        tts.synthesize("Привет. Как дела?", &mut |p| {
            got.push(p);
            true
        })
        .unwrap();
        assert_eq!(got.len(), 2, "one pcm per sentence");
        assert!(got
            .iter()
            .all(|p| p.sample_rate == 22_050 && !p.samples.is_empty()));
    }
}
