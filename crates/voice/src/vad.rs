//! speech gate: a frame-energy VAD that decides whether a capture holds any
//! speech at all, so silence and noise never reach the recognizer.

use std::time::Duration;

/// analysis frame
const FRAME_MS: usize = 30;
/// never count frames quieter than this as voiced
const ABS_FLOOR_DB: f32 = -45.0;
/// voiced = this far above the estimated noise floor
const NOISE_MARGIN_DB: f32 = 12.0;
/// the adaptive threshold never rises above this, so a capture that is
/// speech from start to end (no quiet frames to measure) still passes
const MAX_THRESHOLD_DB: f32 = -35.0;
/// the quietest share of frames that estimates the noise floor
const QUIET_SHARE: f32 = 0.2;
/// digital silence
const SILENCE_DB: f32 = -90.0;

#[derive(Debug, Clone, Copy)]
pub struct VadConfig {
    /// minimum total voiced time to call the capture speech
    pub min_speech: Duration,
}

impl Default for VadConfig {
    fn default() -> Self {
        VadConfig {
            min_speech: Duration::from_millis(200),
        }
    }
}

fn rms_db(frame: &[f32]) -> f32 {
    let ms = frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32;
    (10.0 * ms.max(1e-9).log10()).max(SILENCE_DB)
}

/// true when `samples` (mono, `rate` Hz) hold at least `cfg.min_speech` of voiced audio
pub fn has_speech(samples: &[f32], rate: u32, cfg: &VadConfig) -> bool {
    let n = rate as usize * FRAME_MS / 1000;
    if n == 0 {
        return false;
    }
    let levels: Vec<f32> = samples.chunks_exact(n).map(rms_db).collect();
    if levels.is_empty() {
        return false;
    }
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let quiet = ((levels.len() as f32 * QUIET_SHARE).ceil() as usize).max(1);
    let floor = sorted[..quiet].iter().sum::<f32>() / quiet as f32;
    let threshold = (floor + NOISE_MARGIN_DB).clamp(ABS_FLOOR_DB, MAX_THRESHOLD_DB);
    let voiced = levels.iter().filter(|&&l| l > threshold).count();
    Duration::from_millis((voiced * FRAME_MS) as u64) >= cfg.min_speech
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;

    fn silence(ms: usize) -> Vec<f32> {
        vec![0.0; RATE as usize * ms / 1000]
    }

    fn tone(ms: usize, amp: f32) -> Vec<f32> {
        (0..RATE as usize * ms / 1000)
            .map(|i| amp * (std::f32::consts::TAU * 200.0 * i as f32 / RATE as f32).sin())
            .collect()
    }

    /// deterministic uniform noise in -amp..amp
    fn noise(ms: usize, amp: f32) -> Vec<f32> {
        let mut x: u32 = 12345;
        (0..RATE as usize * ms / 1000)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                amp * ((x >> 8) as f32 / (1u32 << 23) as f32 - 1.0)
            })
            .collect()
    }

    fn gate(s: &[f32]) -> bool {
        has_speech(s, RATE, &VadConfig::default())
    }

    #[test]
    fn digital_silence_is_rejected() {
        assert!(!gate(&silence(1500)));
    }

    #[test]
    fn empty_and_sub_frame_input_is_rejected() {
        assert!(!gate(&[]));
        assert!(!gate(&tone(10, 0.5)));
    }

    #[test]
    fn low_white_noise_is_rejected() {
        assert!(!gate(&noise(1500, 0.005)));
    }

    #[test]
    fn steady_room_noise_above_the_floor_is_rejected() {
        // about -35 dBFS rms, constant: nothing stands out of the noise
        assert!(!gate(&noise(2000, 0.03)));
    }

    #[test]
    fn tone_burst_in_silence_passes() {
        let mut s = silence(500);
        s.extend(tone(1000, 0.2));
        s.extend(silence(500));
        assert!(gate(&s));
    }

    #[test]
    fn speech_over_background_noise_passes() {
        let mut s = noise(500, 0.01);
        let mut burst = tone(1000, 0.2);
        for (b, n) in burst.iter_mut().zip(noise(1000, 0.01)) {
            *b += n;
        }
        s.extend(burst);
        s.extend(noise(500, 0.01));
        assert!(gate(&s));
    }

    #[test]
    fn continuous_speech_without_pauses_passes() {
        assert!(gate(&tone(1000, 0.1)));
    }

    #[test]
    fn short_click_is_rejected() {
        let mut s = silence(800);
        s.extend(tone(80, 0.5));
        s.extend(silence(800));
        assert!(!gate(&s));
    }

    #[test]
    fn min_speech_is_configurable() {
        let mut s = silence(500);
        s.extend(tone(300, 0.2));
        s.extend(silence(500));
        let strict = VadConfig {
            min_speech: Duration::from_millis(600),
        };
        assert!(gate(&s));
        assert!(!has_speech(&s, RATE, &strict));
    }
}
