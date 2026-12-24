//! stand helper: synthesizes `text` with a piper voice into a 16-bit mono wav.
//! `cargo run -p vynkor-voice-worker --example say_wav -- <piper dir> <out.wav> <text…>`

use std::io::Write;

use voice::TtsProvider;
use voice_worker::sherpa_tts::{SherpaTts, TtsModelType};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (dir, out) = (
        args.next().expect("piper dir"),
        args.next().expect("out.wav"),
    );
    let text = args.collect::<Vec<_>>().join(" ");
    let tts = SherpaTts::new(dir.into(), TtsModelType::Piper, None, None, 2);
    let (mut rate, mut samples) = (22_050, Vec::new());
    tts.synthesize(&text, &mut |p| {
        rate = p.sample_rate;
        samples.extend(p.samples);
        true
    })?;
    let data: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut f = std::fs::File::create(out)?;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data.len() as u32).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&(data.len() as u32).to_le_bytes())?;
    f.write_all(&data)?;
    Ok(())
}
