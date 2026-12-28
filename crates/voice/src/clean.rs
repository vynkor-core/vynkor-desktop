//! Takes the computer's own sound and steady noise out of the microphone.
//!
//! The echo canceller is WebRTC's, set up for a recognizer and not for a call: its last
//! stage mutes the person along with the rest of the music, so it is told to cut nothing
//! and only what the filter can subtract goes. In recordings with a loud voice from the
//! speakers that took a name from 1 heard in 18 to 9.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sonora::config::{EchoCanceller, EchoCanceller3Config, HighPassFilter, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::pcm::STT_RATE;

/// what the canceller takes at once: 10 ms
const FRAME: usize = STT_RATE as usize / 100;
/// echo to voice ratio up to which nothing is muted: any
const NEVER: f32 = 1e6;
/// sound of the speakers waiting for the microphone; the rest is too old to matter
const FAR_MAX: usize = STT_RATE as usize / 2;
/// quieter than this the speakers are silent
const AUDIBLE: f32 = 0.0005;
/// a pause between two songs is still music
const PLAYING_FOR: Duration = Duration::from_secs(2);

/// what the speakers play now, 16 kHz mono; filled by whoever can hear it
#[derive(Clone, Default)]
pub struct FarEnd(Arc<Mutex<Far>>);

#[derive(Default)]
struct Far {
    samples: std::collections::VecDeque<f32>,
    loud: Option<Instant>,
}

impl FarEnd {
    pub fn push(&self, samples: &[f32]) {
        let mut f = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if samples.iter().any(|s| s.abs() > AUDIBLE) {
            f.loud = Some(Instant::now());
        }
        f.samples.extend(samples);
        let old = f.samples.len().saturating_sub(FAR_MAX);
        f.samples.drain(..old);
    }

    /// something is audible from the speakers
    pub fn playing(&self) -> bool {
        let f = self.0.lock().unwrap_or_else(|e| e.into_inner());
        f.loud.is_some_and(|t| t.elapsed() < PLAYING_FOR)
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> Vec<f32> {
        self.0.lock().unwrap().samples.iter().copied().collect()
    }

    /// the next frame; silence when the speakers gave none
    fn frame(&self, out: &mut [f32; FRAME]) {
        let mut f = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for s in out.iter_mut() {
            *s = f.samples.pop_front().unwrap_or(0.0);
        }
    }
}

/// the microphone waits this long, so that the speakers' sound, which comes through a
/// recorder of its own, is always known before its echo
const LAG: usize = FRAME * 8;

/// one microphone stream
pub struct Cleaner {
    apm: AudioProcessing,
    far: FarEnd,
    rest: Vec<f32>,
}

impl Cleaner {
    pub fn new(far: FarEnd) -> Cleaner {
        let mut aec = EchoCanceller3Config::default();
        let s = &mut aec.suppressor;
        for t in [&mut s.normal_tuning, &mut s.nearend_tuning] {
            for m in [&mut t.mask_lf, &mut t.mask_hf] {
                m.enr_transparent = NEVER;
                m.enr_suppress = NEVER * 4.0;
            }
        }
        let mono = StreamConfig::new(STT_RATE, 1);
        let apm = AudioProcessing::builder()
            .config(Config {
                echo_canceller: Some(EchoCanceller::default()),
                noise_suppression: Some(NoiseSuppression::default()),
                high_pass_filter: Some(HighPassFilter::default()),
                ..Default::default()
            })
            .echo_canceller3_config(aec)
            .capture_config(mono)
            .render_config(mono)
            .build();
        Cleaner {
            apm,
            far,
            rest: vec![0.0; LAG],
        }
    }

    /// 16 kHz mono in, the same later by `LAG`
    pub fn push(&mut self, mic: &[f32]) -> Vec<f32> {
        self.rest.extend(mic);
        let whole = self.rest.len() / FRAME * FRAME;
        let mut out = Vec::with_capacity(whole);
        let (mut far, mut played, mut clean) = ([0.0; FRAME], [0.0; FRAME], [0.0; FRAME]);
        for frame in self.rest[..whole].as_chunks::<FRAME>().0 {
            self.far.frame(&mut far);
            let done = self
                .apm
                .process_render_f32(&[&far], &mut [&mut played])
                .and_then(|_| self.apm.process_capture_f32(&[frame], &mut [&mut clean]));
            // an uncleaned word is better than a lost one
            out.extend(if done.is_ok() { &clean[..] } else { frame });
        }
        self.rest.drain(..whole);
        out
    }

    /// what was still waiting when the microphone stopped
    pub fn finish(mut self) -> Vec<f32> {
        self.push(&[0.0; LAG])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt()
    }

    /// noise with the ups and downs of speech
    fn sound(seed: u32, n: usize) -> Vec<f32> {
        let mut x = seed;
        let mut low = 0.0;
        (0..n)
            .map(|i| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                low += 0.3 * ((x as f32 / u32::MAX as f32 * 2.0 - 1.0) - low);
                low * 0.6 * (0.55 + 0.45 * (i as f32 / 2_300.0).sin())
            })
            .collect()
    }

    /// the microphone hears the speakers 30 ms later and at half the volume
    fn run(far: &[f32], near: &[f32]) -> Vec<f32> {
        let end = FarEnd::default();
        let mut c = Cleaner::new(end.clone());
        let mut out = Vec::new();
        for (i, f) in far.chunks(320).enumerate() {
            end.push(f);
            let mic: Vec<f32> = (0..f.len())
                .map(|k| i * 320 + k)
                .map(|t| near[t] + if t >= 480 { 0.5 * far[t - 480] } else { 0.0 })
                .collect();
            out.extend(c.push(&mic));
        }
        out
    }

    #[test]
    fn the_speakers_are_taken_out() {
        let n = STT_RATE as usize * 8;
        let far = sound(1, n);
        let out = run(&far, &vec![0.0; n]);
        let (before, after) = (rms(&far[n / 2..]) * 0.5, rms(&out[n / 2..]));
        assert!(after < before / 8.0, "{before} -> {after}");
    }

    #[test]
    fn a_voice_over_the_speakers_stays() {
        let n = STT_RATE as usize * 8;
        let mut near = sound(99, n);
        near[..n / 2].fill(0.0);
        let out = run(&sound(1, n), &near);
        let (voice, left) = (rms(&near[n / 2..]), rms(&out[n / 2..]));
        assert!(
            left > voice * 0.4 && left < voice * 1.5,
            "{voice} -> {left}"
        );
    }

    #[test]
    fn odd_chunks_lose_nothing() {
        let mut c = Cleaner::new(FarEnd::default());
        let n: usize = (0..50).map(|_| c.push(&[0.1; 333]).len()).sum();
        assert_eq!(n, (LAG + 333 * 50) / FRAME * FRAME);
        assert!(n - LAG + c.finish().len() >= 333 * 50 - FRAME);
    }

    #[test]
    fn silence_is_not_playing() {
        let f = FarEnd::default();
        f.push(&[0.0; 1000]);
        assert!(!f.playing());
        f.push(&[0.1; 10]);
        assert!(f.playing());
        // what nobody took does not pile up
        f.push(&vec![0.1; FAR_MAX * 3]);
        assert_eq!(f.0.lock().unwrap().samples.len(), FAR_MAX);
    }
}
