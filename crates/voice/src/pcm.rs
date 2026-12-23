//! mono f32 pcm: downmix and sample-rate conversion.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

/// the rate both sherpa recognizers expect
pub const STT_RATE: u32 = 16_000;

/// mono, -1.0..=1.0
#[derive(Debug, Clone, PartialEq)]
pub struct Pcm {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl Pcm {
    pub fn duration(&self) -> std::time::Duration {
        std::time::Duration::from_secs_f64(
            self.samples.len() as f64 / self.sample_rate.max(1) as f64,
        )
    }
}

/// averages the channels of interleaved frames
pub fn downmix(interleaved: &[f32], channels: u16) -> Vec<f32> {
    let n = channels.max(1) as usize;
    if n == 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(n)
        .map(|f| f.iter().sum::<f32>() / n as f32)
        .collect()
}

/// a whole clip at once (playback of one sentence, tests)
pub fn resample(mono: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || mono.is_empty() {
        return mono.to_vec();
    }
    let mut r = match Fft::<f32>::new(from as usize, to as usize, 1024, 1, FixedSync::Input) {
        Ok(r) => r,
        Err(_) => return mono.to_vec(),
    };
    let Ok(input) = InterleavedSlice::new(mono, 1, mono.len()) else {
        return mono.to_vec();
    };
    match r.process_all(&input, mono.len(), None) {
        Ok(out) => out.take_data(),
        Err(_) => mono.to_vec(),
    }
}

pub fn to_mono_16k(interleaved: &[f32], channels: u16, rate: u32) -> Vec<f32> {
    resample(&downmix(interleaved, channels), rate, STT_RATE)
}

/// chunked conversion for a live capture: keeps the filter state across
/// pushes, so chunk edges leave no clicks
pub struct StreamResampler {
    inner: Option<Fft<f32>>,
    pending: Vec<f32>,
}

impl StreamResampler {
    pub fn new(from: u32, to: u32) -> anyhow::Result<Self> {
        let inner = if from == to {
            None
        } else {
            Some(
                Fft::<f32>::new(from as usize, to as usize, 1024, 1, FixedSync::Input)
                    .map_err(|e| anyhow::anyhow!("resampler {from} -> {to}: {e}"))?,
            )
        };
        Ok(StreamResampler {
            inner,
            pending: Vec::new(),
        })
    }

    pub fn push(&mut self, mono: &[f32]) -> Vec<f32> {
        let Some(r) = self.inner.as_mut() else {
            return mono.to_vec();
        };
        self.pending.extend_from_slice(mono);
        let mut out = Vec::new();
        loop {
            let need = r.input_frames_next();
            if self.pending.len() < need {
                return out;
            }
            if let Ok(input) = InterleavedSlice::new(&self.pending[..need], 1, need) {
                if let Ok(chunk) = r.process(&input, None) {
                    out.extend(chunk.take_data());
                }
            }
            self.pending.drain(..need);
        }
    }

    /// the tail that did not fill a chunk
    pub fn finish(mut self) -> Vec<f32> {
        let Some(r) = self.inner.as_mut() else {
            return Vec::new();
        };
        if self.pending.is_empty() {
            return Vec::new();
        }
        let need = r.input_frames_next();
        let len = self.pending.len().min(need);
        self.pending.resize(need, 0.0);
        let Ok(input) = InterleavedSlice::new(&self.pending[..], 1, need) else {
            return Vec::new();
        };
        let idx = Indexing {
            input_offset: 0,
            output_offset: 0,
            partial_len: Some(len),
            active_channels_mask: None,
        };
        r.process(&input, Some(&idx))
            .map(|c| c.take_data())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    fn zero_crossings(s: &[f32]) -> usize {
        s.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    }

    #[test]
    fn capture_48k_stereo_resamples_to_16k_mono() {
        let mono = sine(48_000, 440.0, 1.0);
        let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
        let out = to_mono_16k(&stereo, 2, 48_000);
        assert!(
            (out.len() as i64 - 16_000).abs() <= 160,
            "len {}",
            out.len()
        );
        // 440 Hz for 1 s crosses zero ~880 times
        let zc = zero_crossings(&out) as f32;
        assert!((zc - 880.0).abs() / 880.0 < 0.02, "zero crossings {zc}");
    }

    #[test]
    fn downmix_averages_channels() {
        assert_eq!(downmix(&[0.2, 0.4, -1.0, 1.0], 2), vec![0.3, 0.0]);
        assert_eq!(downmix(&[0.1, 0.2], 1), vec![0.1, 0.2]);
    }

    #[test]
    fn stream_resampler_matches_rate_across_chunks() {
        let input = sine(48_000, 300.0, 1.0);
        let mut r = StreamResampler::new(48_000, 16_000).unwrap();
        let mut out = Vec::new();
        // odd chunk sizes, like a capture callback
        for chunk in input.chunks(733) {
            out.extend(r.push(chunk));
        }
        out.extend(r.finish());
        assert!(
            (out.len() as i64 - 16_000).abs() <= 400,
            "len {}",
            out.len()
        );
        // the middle only: the streaming filter's start-up delay is near-silent noise.
        // 300 Hz over 12 000 samples at 16 kHz crosses zero 450 times
        let zc = zero_crossings(&out[2_000..14_000]) as f32;
        assert!((zc - 450.0).abs() / 450.0 < 0.02, "zero crossings {zc}");
    }

    #[test]
    fn same_rate_passes_through() {
        let s = vec![0.1, -0.2, 0.3];
        assert_eq!(resample(&s, 16_000, 16_000), s);
        let mut r = StreamResampler::new(16_000, 16_000).unwrap();
        assert_eq!(r.push(&s), s);
        assert!(r.finish().is_empty());
    }
}
