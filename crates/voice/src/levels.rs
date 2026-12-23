//! audio levels for the ui circle. The audio threads store, anyone loads: plain
//! atomics (f32 as bits), no locks and no copies of the audio.

use std::sync::atomic::{AtomicU32, Ordering};

/// speech sits around 0.05..0.2 RMS; the circle wants the full 0..=1 range
const GAIN: f32 = 4.0;
/// the bass band is everything below this
const BASS_HZ: f32 = 200.0;

#[derive(Default)]
pub struct LevelMeter {
    mic: AtomicU32,
    out: AtomicU32,
    bass: AtomicU32,
}

fn put(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn get(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

fn rms(block: &[f32]) -> f32 {
    if block.is_empty() {
        return 0.0;
    }
    (block.iter().map(|s| s * s).sum::<f32>() / block.len() as f32).sqrt()
}

fn level(rms: f32) -> f32 {
    (rms * GAIN).clamp(0.0, 1.0)
}

impl LevelMeter {
    /// (mic, out, bass), each 0..=1
    pub fn levels(&self) -> (f32, f32, f32) {
        (get(&self.mic), get(&self.out), get(&self.bass))
    }

    /// one captured block (any rate)
    pub fn push_mic(&self, block: &[f32]) {
        put(&self.mic, level(rms(block)));
    }

    pub fn clear_mic(&self) {
        put(&self.mic, 0.0);
    }

    /// one block about to reach the speaker at `rate`; `lp` is the low-pass
    /// state the caller keeps between blocks
    pub fn push_out(&self, block: &[f32], rate: u32, lp: &mut f32) {
        if block.is_empty() {
            return;
        }
        let a = 1.0 - (-2.0 * std::f32::consts::PI * BASS_HZ / rate.max(1) as f32).exp();
        let mut sum = 0.0;
        for &s in block {
            *lp += a * (s - *lp);
            sum += *lp * *lp;
        }
        put(&self.out, level(rms(block)));
        put(&self.bass, level((sum / block.len() as f32).sqrt()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, rate: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn silence_is_zero_and_loud_is_capped() {
        let m = LevelMeter::default();
        m.push_mic(&[0.0; 160]);
        assert_eq!(m.levels().0, 0.0);
        m.push_mic(&[0.9; 160]);
        assert_eq!(m.levels().0, 1.0);
        m.clear_mic();
        assert_eq!(m.levels().0, 0.0);
    }

    #[test]
    fn bass_follows_low_tones_only() {
        let (m, mut lp) = (LevelMeter::default(), 0.0);
        m.push_out(&sine(80.0, 48_000, 4_800, 0.2), 48_000, &mut lp);
        let (_, out_low, bass_low) = m.levels();
        let mut lp = 0.0;
        m.push_out(&sine(3_000.0, 48_000, 4_800, 0.2), 48_000, &mut lp);
        let (_, out_hi, bass_hi) = m.levels();
        assert!(out_low > 0.3 && out_hi > 0.3);
        assert!(bass_low > 0.5 * out_low, "{bass_low} vs {out_low}");
        assert!(bass_hi < 0.1 * out_hi, "{bass_hi} vs {out_hi}");
    }
}
