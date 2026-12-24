//! one speech engine behind stdio, for the app's `voice::worker` client.
//! `vynkor-voice-worker stt --dir <model dir> [--model-type transducer|whisper|sense-voice|omnilingual]`
//! `vynkor-voice-worker tts --dir <model dir> [--model-type piper|kokoro|supertonic] [--voice sid:N] [--language xx]`

use std::fs::File;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};
use voice::worker::{serve_stt, serve_tts};
use voice_worker::sherpa_stt::{SherpaStt, SttModelType};
use voice_worker::sherpa_tts::{SherpaTts, TtsModelType};

#[derive(Parser)]
#[command(name = "vynkor-voice-worker", about = "Vynkor speech engine worker")]
enum Cli {
    Stt {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "transducer")]
        model_type: Stt,
        #[arg(long, default_value_t = 2)]
        threads: i32,
    },
    Tts {
        #[arg(long)]
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "piper")]
        model_type: Tts,
        #[arg(long)]
        voice: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long, default_value_t = 2)]
        threads: i32,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Stt {
    Transducer,
    Whisper,
    SenseVoice,
    Omnilingual,
}

#[derive(Clone, Copy, ValueEnum)]
enum Tts {
    Piper,
    Kokoro,
    Supertonic,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let out = match protocol_out() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("vynkor-voice-worker: {e}");
            return ExitCode::FAILURE;
        }
    };
    let r = match cli {
        Cli::Stt {
            dir,
            model_type,
            threads,
        } => {
            let t = match model_type {
                Stt::Transducer => SttModelType::Transducer,
                Stt::Whisper => SttModelType::Whisper,
                Stt::SenseVoice => SttModelType::SenseVoice,
                Stt::Omnilingual => SttModelType::Omnilingual,
            };
            serve_stt(&SherpaStt::new(dir, t, threads), std::io::stdin(), out)
        }
        Cli::Tts {
            dir,
            model_type,
            voice,
            language,
            threads,
        } => {
            let t = match model_type {
                Tts::Piper => TtsModelType::Piper,
                Tts::Kokoro => TtsModelType::Kokoro,
                Tts::Supertonic => TtsModelType::Supertonic,
            };
            serve_tts(
                &SherpaTts::new(dir, t, voice, language, threads),
                std::io::stdin(),
                out,
            )
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vynkor-voice-worker: {e}");
            ExitCode::FAILURE
        }
    }
}

/// the protocol gets a private copy of stdout; fd 1 then points at stderr, so
/// whatever onnxruntime or espeak print cannot corrupt the stream
#[cfg(unix)]
fn protocol_out() -> std::io::Result<File> {
    use std::os::fd::{AsFd, AsRawFd};
    let out = std::io::stdout().as_fd().try_clone_to_owned()?;
    // SAFETY: dup2 on two descriptors this process owns; no memory is touched
    if unsafe { libc::dup2(std::io::stderr().as_raw_fd(), 1) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(File::from(out))
}

#[cfg(not(unix))]
fn protocol_out() -> std::io::Result<File> {
    use std::os::windows::io::AsHandle;
    Ok(File::from(
        std::io::stdout().as_handle().try_clone_to_owned()?,
    ))
}
