//! speech synthesis over `POST {base_url}/audio/speech` (a server with
//! the OpenAI API; OpenAI itself is refused in app-core), one request per sentence so playback starts
//! after the first one. Request shape ported from the speech plugin's
//! `synth/src/provider/openai.rs` (vynkor-plugins).

use std::sync::Arc;

use anyhow::Context;
use reqwest::header::CONTENT_TYPE;

use crate::openai::{Endpoint, KeySource};
use crate::pcm::Pcm;
use crate::provider::TtsProvider;
use crate::sentence::split_sentences;
use crate::wav::wav_to_pcm;

#[derive(Debug)]
pub struct OpenAiTts {
    endpoint: Endpoint,
    model: String,
    voice: String,
}

impl OpenAiTts {
    pub fn new(base_url: &str, model: &str, voice: &str, key: Arc<dyn KeySource>) -> OpenAiTts {
        OpenAiTts {
            endpoint: Endpoint::new("tts", base_url, key),
            model: model.to_string(),
            voice: voice.to_string(),
        }
    }

    fn sentence(&self, text: &str) -> anyhow::Result<Pcm> {
        let body = serde_json::json!({
            "model": self.model,
            "input": text,
            "voice": self.voice,
            "response_format": "wav",
        })
        .to_string();
        let reply = self.endpoint.post("audio/speech", &|req| {
            req.header(CONTENT_TYPE, "application/json")
                .body(body.clone())
        })?;
        // a server that ignores response_format sends mp3: never play it as pcm
        if let Some(ct) = reply.content_type.as_deref().filter(|ct| !is_wav(ct)) {
            anyhow::bail!("tts openai: expected audio/wav, the server sent {ct}");
        }
        wav_to_pcm(&reply.body).context("tts openai: unreadable audio")
    }
}

fn is_wav(content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave"
    )
}

impl TtsProvider for OpenAiTts {
    fn synthesize(&self, text: &str, sink: &mut dyn FnMut(Pcm) -> bool) -> anyhow::Result<()> {
        for s in split_sentences(text) {
            if !sink(self.sentence(&s)?) {
                break;
            }
        }
        Ok(())
    }

    /// nothing is loaded locally
    fn unload(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_content_types() {
        assert!(is_wav("audio/wav"));
        assert!(is_wav("Audio/X-WAV; charset=binary"));
        assert!(!is_wav("audio/mpeg"));
        assert!(!is_wav("application/json"));
    }
}
