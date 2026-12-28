//! swappable speech engines. sherpa runs out of process (`worker`);
//! OpenAI-compatible ones are HTTP clients (`openai_stt`, `openai_tts`).

use crate::pcm::Pcm;

/// one utterance; audio is fed at 16 kHz mono
pub trait SttSession: Send {
    fn feed(&mut self, samples_16k: &[f32]);
    /// blocking: decodes what was fed
    fn finish(self: Box<Self>) -> anyhow::Result<String>;
}

pub trait SttProvider: Send + Sync {
    /// blocking: may load the model first
    fn start(&self, language: &str) -> anyhow::Result<Box<dyn SttSession>>;
    /// a phrase is coming: load the model now, not when it is over. Blocking
    fn warm(&self) {}
    /// drops the loaded model; the next `start` loads it again
    fn unload(&self);
}

pub trait TtsProvider: Send + Sync {
    /// blocking; calls `sink` once per synthesized sentence, in order; `sink`
    /// returning false aborts
    fn synthesize(&self, text: &str, sink: &mut dyn FnMut(Pcm) -> bool) -> anyhow::Result<()>;
    /// an answer is coming: load the voice now. Blocking
    fn warm(&self) {}
    fn unload(&self);
    /// false: there is no voice, answers are shown instead
    fn speaks(&self) -> bool {
        true
    }
}
