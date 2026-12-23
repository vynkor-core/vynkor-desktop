//! the real worker binary behind the app's client.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use voice::worker::{Conn, Spawn, WorkerStt, WorkerTts};
use voice::{SttProvider, TtsProvider};

fn spawn(args: &[&str], dir: &Path) -> Spawn {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let dir = dir.to_path_buf();
    Arc::new(move || {
        Conn::spawn(
            Command::new(env!("CARGO_BIN_EXE_vynkor-voice-worker"))
                .args(&args)
                .arg("--dir")
                .arg(&dir),
        )
    })
}

#[test]
fn engine_errors_cross_the_process() {
    let d = tempfile::tempdir().unwrap();
    let stt = WorkerStt::new(spawn(&["stt"], d.path()));
    let e = stt.start("ru").err().expect("no model");
    assert!(
        format!("{e:#}").contains("missing required model file"),
        "{e:#}"
    );
    let tts = WorkerTts::new(spawn(&["tts", "--model-type", "kokoro"], d.path()));
    let e = tts.synthesize("привет", &mut |_| true).unwrap_err();
    assert!(format!("{e:#}").contains("model.onnx"), "{e:#}");
}

#[test]
fn bad_arguments_are_a_stopped_worker() {
    let d = tempfile::tempdir().unwrap();
    let stt = WorkerStt::new(spawn(&["stt", "--model-type", "nope"], d.path()));
    let e = stt.start("ru").err().expect("worker exits");
    assert!(format!("{e:#}").contains("worker stopped"), "{e:#}");
}

/// `VOICE_TEST_MODELS=~/.local/share/vyn/models cargo test -p vynkor-voice-worker -- --ignored`
#[test]
#[ignore]
fn speaks_then_hears_itself() {
    let root = std::path::PathBuf::from(std::env::var("VOICE_TEST_MODELS").unwrap());
    let tts = WorkerTts::new(spawn(&["tts"], &root.join("tts/piper-ru_RU-denis-medium")));
    let (mut rate, mut samples) = (0, Vec::new());
    tts.synthesize("Какая сейчас погода?", &mut |p| {
        rate = p.sample_rate;
        samples.extend(p.samples);
        true
    })
    .unwrap();
    let stt = WorkerStt::new(spawn(&["stt"], &root.join("stt/zipformer-ru-int8")));
    let mut s = stt.start("ru").unwrap();
    s.feed(&voice::pcm::resample(&samples, rate, voice::pcm::STT_RATE));
    let text = s.finish().unwrap().to_lowercase();
    eprintln!("heard: {text}");
    assert!(text.contains("погода"), "{text}");
}
