//! voice pipeline: mic -> stt -> agent turn -> tts -> speaker. Only
//! text reaches the agent. The default engines run on the device; `openai`
//! sends the audio to the server the user set.

pub mod audio;
pub mod clean;
pub mod levels;
pub mod models;
pub mod openai;
pub mod openai_stt;
pub mod openai_tts;
pub mod pcm;
pub mod provider;
mod sentence;
pub mod speakers;
pub mod vad;
pub mod voice_loop;
pub mod wav;
pub mod worker;

pub use audio::{AudioIo, CaptureHandle, CpalAudio};
pub use levels::LevelMeter;
pub use pcm::{to_mono_16k, Pcm};
pub use provider::{SttProvider, SttSession, TtsProvider};
pub use sentence::{plain_text, split_sentences};
pub use voice_loop::{
    Agent, AgentReply, Notifier, VoiceCmd, VoiceLoop, VoiceLoopConfig, VoicePhase,
};
