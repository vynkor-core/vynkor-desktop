//! 16-bit PCM WAV in and out, for the OpenAI-compatible endpoints. Ported
//! from the speech plugin's `f32_to_wav`/`wav_info` (vynkor-plugins).

use anyhow::{bail, Context};

use crate::pcm::{downmix, Pcm};

/// mono 16-bit PCM WAV
pub fn pcm_to_wav(pcm: &Pcm) -> Vec<u8> {
    let data_len = (pcm.samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&pcm.sample_rate.to_le_bytes());
    wav.extend_from_slice(&(pcm.sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for &s in &pcm.samples {
        wav.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    wav
}

/// 16-bit PCM WAV, any channel count, downmixed to mono. A streamed WAV may
/// carry a bogus data size (0xFFFFFFFF): the data runs to the end then
pub fn wav_to_pcm(bytes: &[u8]) -> anyhow::Result<Pcm> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("not a WAV file");
    }
    let mut fmt: Option<(u16, u32)> = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into()?) as usize;
        let body = at + 8;
        if id == b"fmt " {
            let f = bytes
                .get(body..body + 16)
                .context("truncated WAV fmt chunk")?;
            let format = u16::from_le_bytes([f[0], f[1]]);
            let bits = u16::from_le_bytes([f[14], f[15]]);
            if format != 1 || bits != 16 {
                bail!("unsupported WAV encoding (format {format}, {bits} bits); need 16-bit PCM");
            }
            let channels = u16::from_le_bytes([f[2], f[3]]);
            let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            if channels == 0 || rate == 0 {
                bail!("WAV header has {channels} channels at {rate} Hz");
            }
            fmt = Some((channels, rate));
        } else if id == b"data" {
            let (channels, rate) = fmt.context("WAV data before its fmt chunk")?;
            let end = body.saturating_add(size).min(bytes.len());
            let interleaved: Vec<f32> = bytes[body..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| i16::from_le_bytes(*s) as f32 / 32768.0)
                .collect();
            return Ok(Pcm {
                sample_rate: rate,
                samples: downmix(&interleaved, channels),
            });
        }
        // chunks are word aligned
        at = body.saturating_add(size).saturating_add(size % 2);
    }
    bail!("WAV has no data chunk")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let pcm = Pcm {
            sample_rate: 24_000,
            samples: vec![0.0, 0.5, -0.5, 1.0, -1.0],
        };
        let wav = pcm_to_wav(&pcm);
        assert_eq!(wav.len(), 44 + 10);
        let back = wav_to_pcm(&wav).unwrap();
        assert_eq!(back.sample_rate, 24_000);
        for (a, b) in pcm.samples.iter().zip(&back.samples) {
            assert!((a - b).abs() < 1e-3, "{a} vs {b}");
        }
    }

    #[test]
    fn stereo_is_downmixed_and_streamed_size_tolerated() {
        let mut wav = pcm_to_wav(&Pcm {
            sample_rate: 8_000,
            samples: vec![0.5, -0.5, 0.25, 0.25],
        });
        wav[22] = 2; // two channels: one stereo frame per pair
        wav[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        let p = wav_to_pcm(&wav).unwrap();
        assert_eq!(p.samples.len(), 2);
        assert!(p.samples[0].abs() < 1e-3 && (p.samples[1] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn garbage_and_float_wav_are_refused() {
        assert!(wav_to_pcm(b"ID3\x04 mp3 bytes here").is_err());
        let mut wav = pcm_to_wav(&Pcm {
            sample_rate: 8_000,
            samples: vec![0.0; 4],
        });
        wav[20] = 3; // IEEE float
        let e = wav_to_pcm(&wav).unwrap_err().to_string();
        assert!(e.contains("16-bit PCM"), "{e}");
    }
}
