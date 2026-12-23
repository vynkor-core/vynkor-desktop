//! Short interface sounds, synthesized (no sound files): listening on and off, a
//! sent message, a reply, an error and a finished action. Off when `look.json`
//! says `"sounds": false`.
//!
//! One thread owns the speaker stream (cpal streams are not `Send` everywhere): it
//! opens the stream on the first sound and closes it after a few quiet seconds, so
//! an idle app holds no audio device.

use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// the assistant starts listening: two notes up
    ListenOn,
    /// it stops: the same two notes down
    ListenOff,
    /// a message went out: a soft drop
    Sent,
    /// an answer arrived: a small bell
    Reply,
    /// something failed: two low notes down
    Error,
    /// an action finished (a device paired, a plugin installed): three notes up
    Done,
}

pub const ALL: [Cue; 6] = [
    Cue::ListenOn,
    Cue::ListenOff,
    Cue::Sent,
    Cue::Reply,
    Cue::Error,
    Cue::Done,
];

/// loudest sample of any cue: interface sounds stay well under speech
const PEAK: f32 = 0.22;

/// one tone: start time and length in seconds, frequency, loudness 0..1
struct Note {
    at: f32,
    len: f32,
    hz: f32,
    gain: f32,
    /// the frequency at the end; equal to `hz` for a steady note
    to_hz: f32,
}

const fn note(at: f32, len: f32, hz: f32, gain: f32) -> Note {
    Note {
        at,
        len,
        hz,
        gain,
        to_hz: hz,
    }
}

fn notes(cue: Cue) -> Vec<Note> {
    // E5, B5, C5, G5, A4, F4, C6, G6
    match cue {
        Cue::ListenOn => vec![note(0.0, 0.11, 659.3, 0.8), note(0.07, 0.16, 987.8, 1.0)],
        Cue::ListenOff => vec![note(0.0, 0.11, 987.8, 0.8), note(0.07, 0.16, 659.3, 0.9)],
        Cue::Sent => vec![Note {
            at: 0.0,
            len: 0.09,
            hz: 880.0,
            gain: 0.7,
            to_hz: 587.3,
        }],
        Cue::Reply => vec![note(0.0, 0.42, 1046.5, 0.8), note(0.0, 0.42, 1568.0, 0.35)],
        Cue::Error => vec![note(0.0, 0.13, 440.0, 0.9), note(0.12, 0.2, 349.2, 1.0)],
        Cue::Done => vec![
            note(0.0, 0.12, 523.3, 0.7),
            note(0.07, 0.12, 659.3, 0.8),
            note(0.14, 0.26, 784.0, 1.0),
        ],
    }
}

/// the samples of `cue` at `rate` Hz, mono, starting and ending at silence
pub fn render(cue: Cue, rate: u32) -> Vec<f32> {
    let rate_f = rate as f32;
    let ns = notes(cue);
    let total = ns.iter().map(|n| n.at + n.len).fold(0.0, f32::max);
    let len = (total * rate_f).ceil() as usize + 1;
    let mut out = vec![0.0f32; len];
    for n in &ns {
        let start = (n.at * rate_f) as usize;
        let count = (n.len * rate_f) as usize;
        let attack = (0.006 * rate_f).max(1.0);
        let mut phase = 0.0f32;
        for i in 0..count {
            let t = i as f32 / count as f32;
            let hz = n.hz + (n.to_hz - n.hz) * t;
            phase = (phase + TAU * hz / rate_f) % TAU;
            // a sine with a little octave above: round, not a beep
            let wave = phase.sin() * 0.85 + (2.0 * phase).sin() * 0.15;
            let rise = (i as f32 / attack).min(1.0);
            // exponential decay that reaches zero exactly at the end
            let fall = (-4.0 * t).exp() * (1.0 - t);
            if let Some(s) = out.get_mut(start + i) {
                *s += wave * rise * fall * n.gain;
            }
        }
    }
    let max = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if max > 0.0 {
        let k = PEAK / max;
        out.iter_mut().for_each(|s| *s *= k);
    }
    out
}

static ON: AtomicBool = AtomicBool::new(true);
static TX: OnceLock<Mutex<mpsc::Sender<Cue>>> = OnceLock::new();

/// sounds on or off (`look.json` `sounds`)
pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed)
}

/// play `cue` unless sounds are off; never blocks, and a missing speaker only logs
pub fn play(cue: Cue) {
    if !enabled() {
        return;
    }
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        if let Err(e) = std::thread::Builder::new()
            .name("ui-sounds".into())
            .spawn(move || player(rx))
        {
            tracing::warn!(error = %e, "no sound thread");
        }
        Mutex::new(tx)
    });
    if let Ok(tx) = tx.lock() {
        let _ = tx.send(cue);
    }
}

/// how long the speaker stays open after the last sound
const IDLE_CLOSE: Duration = Duration::from_secs(4);

fn player(rx: mpsc::Receiver<Cue>) {
    let mut open: Option<Speaker> = None;
    loop {
        match rx.recv_timeout(IDLE_CLOSE) {
            Ok(cue) => {
                if open.is_none() {
                    match open_speaker() {
                        Ok(o) => open = Some(o),
                        Err(e) => {
                            tracing::debug!(error = %e, "interface sound skipped");
                            continue;
                        }
                    }
                }
                if let Some((_, queue, rate)) = &open {
                    let samples = render(cue, *rate);
                    if let Ok(mut q) = queue.lock() {
                        mix_into(&mut q, &samples);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let idle = open
                    .as_ref()
                    .is_some_and(|(_, q, _)| q.lock().map(|q| q.is_empty()).unwrap_or(true));
                if idle {
                    open = None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// add `samples` on top of what is still queued, so overlapping sounds mix
pub fn mix_into(q: &mut VecDeque<f32>, samples: &[f32]) {
    for (i, s) in samples.iter().enumerate() {
        match q.get_mut(i) {
            Some(v) => *v = (*v + s).clamp(-1.0, 1.0),
            None => q.push_back(*s),
        }
    }
}

type Speaker = (cpal::Stream, Arc<Mutex<VecDeque<f32>>>, u32);

fn open_speaker() -> anyhow::Result<Speaker> {
    let dev = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow!("no output device"))?;
    let cfg = dev
        .default_output_config()
        .context("output device config")?;
    let (rate, ch, fmt) = (
        cfg.sample_rate(),
        cfg.channels() as usize,
        cfg.sample_format(),
    );
    let queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
    let q = queue.clone();
    let next = move || {
        q.try_lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or(0.0)
    };
    let err = |e: cpal::Error| tracing::debug!(error = %e, "sound stream error");
    let stream = match fmt {
        SampleFormat::F32 => dev.build_output_stream::<f32, _, _>(
            cfg.into(),
            move |d: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for f in d.chunks_mut(ch) {
                    f.fill(next());
                }
            },
            err,
            None,
        ),
        SampleFormat::I16 => dev.build_output_stream::<i16, _, _>(
            cfg.into(),
            move |d: &mut [i16], _: &cpal::OutputCallbackInfo| {
                for f in d.chunks_mut(ch) {
                    f.fill((next() * 32767.0) as i16);
                }
            },
            err,
            None,
        ),
        other => bail!("unsupported speaker sample format {other}"),
    }
    .context("opening the speaker")?;
    stream.play().context("starting the speaker")?;
    Ok((stream, queue, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cue_is_short_quiet_and_click_free() {
        for cue in ALL {
            let s = render(cue, 48_000);
            let secs = s.len() as f32 / 48_000.0;
            assert!(secs > 0.05 && secs < 0.6, "{cue:?}: {secs}s");
            let max = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((max - PEAK).abs() < 1e-4, "{cue:?}: peak {max}");
            assert!(s[0].abs() < 0.01, "{cue:?} starts at {}", s[0]);
            assert!(
                s[s.len() - 1].abs() < 0.01,
                "{cue:?} ends at {}",
                s[s.len() - 1]
            );
        }
    }

    #[test]
    fn length_follows_the_rate() {
        let a = render(Cue::Reply, 48_000).len() as f32;
        let b = render(Cue::Reply, 24_000).len() as f32;
        assert!((a / b - 2.0).abs() < 0.01, "{a} vs {b}");
    }

    #[test]
    fn listen_on_and_off_differ() {
        assert_ne!(render(Cue::ListenOn, 8_000), render(Cue::ListenOff, 8_000));
    }

    #[test]
    fn mix_adds_over_the_queue_and_extends_it() {
        let mut q: VecDeque<f32> = [0.1, 0.2].into_iter().collect();
        mix_into(&mut q, &[0.1, 0.1, 0.5]);
        let v: Vec<f32> = q.into_iter().collect();
        assert!((v[0] - 0.2).abs() < 1e-6 && (v[1] - 0.3).abs() < 1e-6 && v[2] == 0.5);
    }

    #[test]
    fn off_is_remembered() {
        set_enabled(false);
        assert!(!enabled());
        // off: no thread, no device
        play(Cue::Error);
        assert!(TX.get().is_none());
        set_enabled(true);
    }
}
