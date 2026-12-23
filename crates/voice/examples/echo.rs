//! manual check of the mic and speaker: records 3 s, plays it back.
//! `cargo run -p vynkor-voice --example echo`

use std::time::Duration;

use voice::{AudioIo, CpalAudio, Pcm};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let audio = CpalAudio::new();
    let mut cap = audio.start_capture()?;
    println!("recording 3 s…");
    tokio::time::sleep(Duration::from_secs(3)).await;
    cap.stop();
    let mut samples = Vec::new();
    while let Some(c) = cap.chunks.recv().await {
        samples.extend(c);
    }
    println!("got {} samples at 16 kHz, playing back", samples.len());
    audio.play(Pcm {
        sample_rate: 16_000,
        samples,
    })?;
    while !audio.playback_idle() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}
