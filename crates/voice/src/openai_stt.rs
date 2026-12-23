//! speech recognition over `POST {base_url}/audio/transcriptions` (OpenAI or a
//! local server with the same API). Request shape ported from the speech
//! plugin's `listen/src/provider/openai.rs` (vynkor-plugins).

use std::sync::Arc;

use anyhow::Context;
use reqwest::multipart::{Form, Part};

use crate::openai::{Endpoint, KeySource};
use crate::pcm::{Pcm, STT_RATE};
use crate::provider::{SttProvider, SttSession};
use crate::wav::pcm_to_wav;

/// OpenAI's own model. It takes a list of languages and refuses the single
/// `language` field of the older ones
pub const OPENAI_MODEL: &str = "gpt-transcribe";

#[derive(Debug)]
pub struct OpenAiStt {
    endpoint: Arc<Endpoint>,
    model: String,
}

impl OpenAiStt {
    pub fn new(base_url: &str, model: &str, key: Arc<dyn KeySource>) -> OpenAiStt {
        OpenAiStt {
            endpoint: Arc::new(Endpoint::new("stt", base_url, key)),
            model: model.to_string(),
        }
    }
}

impl SttProvider for OpenAiStt {
    fn start(&self, language: &str) -> anyhow::Result<Box<dyn SttSession>> {
        Ok(Box::new(Session {
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
            language: language.to_string(),
            samples: Vec::new(),
        }))
    }

    /// nothing is loaded locally
    fn unload(&self) {}
}

/// the whole utterance goes up in one request on `finish`
struct Session {
    endpoint: Arc<Endpoint>,
    model: String,
    language: String,
    samples: Vec<f32>,
}

impl SttSession for Session {
    fn feed(&mut self, samples_16k: &[f32]) {
        self.samples.extend_from_slice(samples_16k);
    }

    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        let wav = pcm_to_wav(&Pcm {
            sample_rate: STT_RATE,
            samples: self.samples,
        });
        let (model, language) = (self.model, self.language);
        let reply = self.endpoint.post("audio/transcriptions", &|req| {
            let file = Part::bytes(wav.clone())
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .expect("a valid mime type");
            let mut form = Form::new().part("file", file).text("model", model.clone());
            let field = if model == OPENAI_MODEL {
                "languages[]"
            } else {
                form = form.text("response_format", "json");
                "language"
            };
            // empty: the server detects it
            if !language.is_empty() {
                form = form.text(field, language.clone());
            }
            req.multipart(form)
        })?;
        let v: serde_json::Value = serde_json::from_slice(&reply.body)
            .context("stt openai: the transcription is not JSON")?;
        let text = v["text"]
            .as_str()
            .context("stt openai: the transcription has no `text`")?;
        Ok(text.trim().to_string())
    }
}
