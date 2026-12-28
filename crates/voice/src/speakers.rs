//! What the computer plays, for [`crate::clean`]. Linux only: PulseAudio and PipeWire
//! offer the output as an input, read here through their own recorders. Elsewhere, or
//! without them, the microphone is only freed of steady noise.

use std::io::Read;
use std::process::{Child, Command, Stdio};

use tracing::{debug, info};

use crate::clean::FarEnd;
use crate::pcm::STT_RATE;

/// listening to the speakers; ends when dropped
pub struct Speakers(Child);

impl Drop for Speakers {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn recorders() -> Vec<Command> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let rate = STT_RATE.to_string();
    let mut pulse = Command::new("parec");
    pulse.args(["--raw", "-d", "@DEFAULT_MONITOR@", "--format=float32le"]);
    pulse.args(["--channels=1", "--latency-msec=20", "--rate", &rate]);
    let mut pipewire = Command::new("pw-cat");
    pipewire.args(["--record", "--raw", "-P", "{stream.capture.sink=true}"]);
    pipewire.args(["--format", "f32", "--channels", "1", "--latency", "20ms"]);
    pipewire.args(["--rate", &rate, "-"]);
    vec![pulse, pipewire]
}

impl Speakers {
    /// None: there is no way to hear them here
    pub fn listen(far: FarEnd) -> Option<Speakers> {
        for mut cmd in recorders() {
            let child = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    debug!(recorder = ?cmd.get_program(), error = %e, "not here");
                    continue;
                }
            };
            let out = child.stdout.take();
            let speakers = Speakers(child);
            let Some(out) = out else { continue };
            let far = far.clone();
            let read = std::thread::Builder::new().name("voice-speakers".into());
            if read.spawn(move || pump(out, &far)).is_ok() {
                return Some(speakers);
            }
        }
        info!("the sound of the speakers is not available, music may be heard as speech");
        None
    }
}

fn pump(mut from: impl Read, far: &FarEnd) {
    let mut buf = [0u8; 1280];
    let mut have = 0;
    while let Ok(n) = from.read(&mut buf[have..]) {
        if n == 0 {
            return;
        }
        have += n;
        let whole = have / 4 * 4;
        let samples: Vec<f32> = buf[..whole]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        far.push(&samples);
        buf.copy_within(whole..have, 0);
        have -= whole;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// hands out a few bytes at a time
    struct Drip(Vec<u8>);
    impl Read for Drip {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(7).min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0.drain(..n);
            Ok(n)
        }
    }

    #[test]
    fn samples_survive_being_cut_in_the_middle() {
        let want: Vec<f32> = (1..100).map(|i| i as f32 / 100.0).collect();
        let far = FarEnd::default();
        pump(
            Drip(want.iter().flat_map(|s| s.to_le_bytes()).collect()),
            &far,
        );
        assert_eq!(far.waiting(), want);
    }

    /// `cargo test -p vynkor-voice -- --ignored the_real_speakers` plays a faint tone
    #[test]
    #[ignore = "needs a sound card"]
    fn the_real_speakers_are_heard() {
        use crate::audio::AudioIo;
        let far = FarEnd::default();
        let _s = Speakers::listen(far.clone()).expect("no recorder");
        std::thread::sleep(std::time::Duration::from_millis(400));
        let tone = (0..STT_RATE)
            .map(|i| (i as f32 * 0.17).sin() * 0.004)
            .collect();
        let audio = crate::CpalAudio::new();
        audio
            .play(crate::Pcm {
                sample_rate: STT_RATE,
                samples: tone,
            })
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(900));
        assert!(far.playing(), "silence");
    }
}
