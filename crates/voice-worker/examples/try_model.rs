//! hears wav files or says a text with one model, to judge it before it goes into
//! `voice::models`:
//! `try_model stt transducer <dir> <lang> a.wav b.wav` (16 kHz mono 16-bit)
//! `try_model tts piper <dir> <lang> out.wav <text>`

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{bail, Context};
use voice::{SttProvider, TtsProvider};
use voice_worker::sherpa_stt::{SherpaStt, SttModelType};
use voice_worker::sherpa_tts::{SherpaTts, TtsModelType};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [side, kind, dir, lang, rest @ ..] = a.as_slice() else {
        bail!("see the top of this file");
    };
    let dir = PathBuf::from(dir);
    if side == "stt" {
        let kind = match kind.as_str() {
            "transducer" => SttModelType::Transducer,
            "whisper" => SttModelType::Whisper,
            "sense-voice" => SttModelType::SenseVoice,
            "omnilingual" => SttModelType::Omnilingual,
            k => bail!("unknown model type {k}"),
        };
        let stt = SherpaStt::new(dir, kind, 2);
        for f in rest {
            let wav = std::fs::read(f).with_context(|| f.clone())?;
            let at = wav
                .windows(4)
                .position(|w| w == b"data")
                .context("not a wav file")?;
            let samples: Vec<f32> = wav[at + 8..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
                .collect();
            let mut s = stt.start(lang)?;
            s.feed(&samples);
            let t = Instant::now();
            let text = s.finish()?;
            println!(
                "{f}\t{:.1}s of {:.1}s\t{text}",
                t.elapsed().as_secs_f32(),
                samples.len() as f32 / 16_000.0
            );
        }
        return Ok(());
    }
    let kind = match kind.as_str() {
        "piper" => TtsModelType::Piper,
        "kokoro" => TtsModelType::Kokoro,
        "supertonic" => TtsModelType::Supertonic,
        k => bail!("unknown model type {k}"),
    };
    let [out, text] = rest else {
        bail!("tts needs an output file and a text");
    };
    let tts = SherpaTts::new(dir, kind, None, Some(lang.clone()), 2);
    let (mut rate, mut samples) = (0, Vec::new());
    let t = Instant::now();
    tts.synthesize(text, &mut |p| {
        rate = p.sample_rate;
        samples.extend(p.samples);
        true
    })?;
    println!(
        "{out}\t{:.1}s for {:.1}s of speech",
        t.elapsed().as_secs_f32(),
        samples.len() as f32 / rate.max(1) as f32
    );
    let pcm: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + pcm.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend((rate).to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    std::fs::write(out, wav)?;
    Ok(())
}
