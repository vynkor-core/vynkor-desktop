//! microphone and speaker. cpal streams are not Send on every host, so each
//! one lives on its own thread and talks to the rest through channels.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use tokio::sync::mpsc;
use tracing::warn;

use crate::clean::{Cleaner, FarEnd};
use crate::levels::LevelMeter;
use crate::pcm::{downmix, resample, Pcm, StreamResampler, STT_RATE};
use crate::speakers::Speakers;

pub trait AudioIo: Send + Sync {
    /// starts the microphone; chunks arrive as 16 kHz mono
    fn start_capture(&self) -> anyhow::Result<CaptureHandle>;
    /// queues; returns immediately
    fn play(&self, pcm: Pcm) -> anyhow::Result<()>;
    /// drops everything queued; the speaker is silent from the next buffer on
    fn stop_playback(&self);
    fn playback_idle(&self) -> bool;
}

/// a running capture. `stop` ends it: the receiver then yields the rest and closes
pub struct CaptureHandle {
    pub chunks: mpsc::UnboundedReceiver<Vec<f32>>,
    stop: Option<Box<dyn FnOnce() + Send>>,
}

impl CaptureHandle {
    pub fn new(
        chunks: mpsc::UnboundedReceiver<Vec<f32>>,
        stop: impl FnOnce() + Send + 'static,
    ) -> Self {
        CaptureHandle {
            chunks,
            stop: Some(Box::new(stop)),
        }
    }

    pub fn stop(&mut self) {
        if let Some(f) = self.stop.take() {
            f();
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// the default input and output devices of the default host
#[derive(Default)]
pub struct CpalAudio {
    out: Mutex<Option<Output>>,
    meter: Arc<LevelMeter>,
}

struct Output {
    queue: Arc<Mutex<VecDeque<f32>>>,
    rate: u32,
    broken: Arc<AtomicBool>,
    // the stream thread exits when this sender is dropped
    _keep: std_mpsc::Sender<()>,
}

impl CpalAudio {
    pub fn new() -> Self {
        Self::default()
    }

    /// levels of the mic and the speaker land in `meter`
    pub fn with_meter(meter: Arc<LevelMeter>) -> Self {
        CpalAudio {
            out: Mutex::new(None),
            meter,
        }
    }

    fn output(&self) -> anyhow::Result<(Arc<Mutex<VecDeque<f32>>>, u32)> {
        let mut slot = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(o) = slot.as_ref() {
            if !o.broken.load(Ordering::SeqCst) {
                return Ok((o.queue.clone(), o.rate));
            }
        }
        let o = open_output(self.meter.clone())?;
        let r = (o.queue.clone(), o.rate);
        *slot = Some(o);
        Ok(r)
    }
}

impl AudioIo for CpalAudio {
    fn start_capture(&self) -> anyhow::Result<CaptureHandle> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (ready_tx, ready_rx) = std_mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let meter = self.meter.clone();
        std::thread::Builder::new()
            .name("voice-capture".into())
            .spawn(move || capture_thread(tx, ready_tx, stop_thread, meter))?;
        ready_rx
            .recv()
            .map_err(|_| anyhow!("capture thread died"))??;
        Ok(CaptureHandle::new(rx, move || {
            stop.store(true, Ordering::SeqCst)
        }))
    }

    fn play(&self, pcm: Pcm) -> anyhow::Result<()> {
        let (queue, rate) = self.output()?;
        let samples = resample(&pcm.samples, pcm.sample_rate, rate);
        queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(samples);
        Ok(())
    }

    fn stop_playback(&self) {
        if let Some(o) = self.out.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            o.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
    }

    fn playback_idle(&self) -> bool {
        match self.out.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(o) => {
                o.broken.load(Ordering::SeqCst)
                    || o.queue.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
            }
            None => true,
        }
    }
}

fn capture_thread(
    tx: mpsc::UnboundedSender<Vec<f32>>,
    ready: std_mpsc::SyncSender<anyhow::Result<()>>,
    stop: Arc<AtomicBool>,
    meter: Arc<LevelMeter>,
) {
    let (raw_tx, raw_rx) = std_mpsc::channel::<Vec<f32>>();
    let opened = open_input(raw_tx).and_then(|(stream, rate)| {
        let rs = StreamResampler::new(rate, STT_RATE)?;
        stream.play().context("starting the microphone")?;
        Ok((stream, rs))
    });
    let far = FarEnd::default();
    let _speakers = Speakers::listen(far.clone());
    let mut cleaner = Cleaner::new(far);
    let (stream, mut rs) = match opened {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    while !stop.load(Ordering::SeqCst) {
        match raw_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                let out = cleaner.push(&rs.push(&chunk));
                if !out.is_empty() {
                    meter.push_mic(&out);
                    if tx.send(out).is_err() {
                        meter.clear_mic();
                        return;
                    }
                }
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(stream);
    meter.clear_mic();
    let mut tail = Vec::new();
    while let Ok(chunk) = raw_rx.try_recv() {
        tail.extend(cleaner.push(&rs.push(&chunk)));
    }
    tail.extend(cleaner.push(&rs.finish()));
    tail.extend(cleaner.finish());
    if !tail.is_empty() {
        let _ = tx.send(tail);
    }
}

/// the stream pushes device-rate mono chunks into `raw`
fn open_input(raw: std_mpsc::Sender<Vec<f32>>) -> anyhow::Result<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let dev = host
        .default_input_device()
        .ok_or_else(|| anyhow!("no input device"))?;
    let cfg = dev.default_input_config().context("input device config")?;
    let (rate, ch, fmt) = (cfg.sample_rate(), cfg.channels(), cfg.sample_format());
    let scfg: StreamConfig = cfg.into();
    let err = |e: cpal::Error| warn!(error = %e, "microphone stream error");
    let stream = match fmt {
        SampleFormat::F32 => dev.build_input_stream::<f32, _, _>(
            scfg,
            move |d: &[f32], _: &cpal::InputCallbackInfo| {
                let _ = raw.send(downmix(d, ch));
            },
            err,
            None,
        ),
        SampleFormat::I16 => dev.build_input_stream::<i16, _, _>(
            scfg,
            move |d: &[i16], _: &cpal::InputCallbackInfo| {
                let f: Vec<f32> = d.iter().map(|&s| s as f32 / 32768.0).collect();
                let _ = raw.send(downmix(&f, ch));
            },
            err,
            None,
        ),
        other => bail!("unsupported microphone sample format {other}"),
    }
    .context("opening the microphone")?;
    Ok((stream, rate))
}

fn open_output(meter: Arc<LevelMeter>) -> anyhow::Result<Output> {
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let broken = Arc::new(AtomicBool::new(false));
    let (keep_tx, keep_rx) = std_mpsc::channel::<()>();
    let (ready_tx, ready_rx) = std_mpsc::sync_channel(1);
    let (q, b) = (queue.clone(), broken.clone());
    std::thread::Builder::new()
        .name("voice-playback".into())
        .spawn(move || match build_output(q, b, meter) {
            Ok((stream, rate)) => {
                let _ = ready_tx.send(Ok(rate));
                // blocks until the Output is dropped
                let _ = keep_rx.recv();
                drop(stream);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })?;
    let rate = ready_rx
        .recv()
        .map_err(|_| anyhow!("playback thread died"))??;
    Ok(Output {
        queue,
        rate,
        broken,
        _keep: keep_tx,
    })
}

fn build_output(
    queue: Arc<Mutex<VecDeque<f32>>>,
    broken: Arc<AtomicBool>,
    meter: Arc<LevelMeter>,
) -> anyhow::Result<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let dev = host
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
    let scfg: StreamConfig = cfg.into();
    let err = move |e: cpal::Error| {
        warn!(error = %e, "speaker stream error");
        broken.store(true, Ordering::SeqCst);
    };
    // the callback never blocks: a contended queue plays one buffer of silence
    let mut lp = 0.0f32;
    let mut block: Vec<f32> = Vec::new();
    let mut next = move |frames: usize, put: &mut dyn FnMut(usize, f32)| {
        let mut q = queue.try_lock().ok();
        // reused between callbacks: no allocation once it has grown
        block.clear();
        for i in 0..frames {
            let s = q.as_mut().and_then(|q| q.pop_front()).unwrap_or(0.0);
            put(i, s);
            block.push(s);
        }
        meter.push_out(&block, rate, &mut lp);
    };
    let stream = match fmt {
        SampleFormat::F32 => dev.build_output_stream::<f32, _, _>(
            scfg,
            move |d: &mut [f32], _: &cpal::OutputCallbackInfo| {
                next(d.len() / ch, &mut |i, s| d[i * ch..(i + 1) * ch].fill(s));
            },
            err,
            None,
        ),
        SampleFormat::I16 => dev.build_output_stream::<i16, _, _>(
            scfg,
            move |d: &mut [i16], _: &cpal::OutputCallbackInfo| {
                next(d.len() / ch, &mut |i, s| {
                    d[i * ch..(i + 1) * ch].fill((s.clamp(-1.0, 1.0) * 32767.0) as i16)
                });
            },
            err,
            None,
        ),
        other => bail!("unsupported speaker sample format {other}"),
    }
    .context("opening the speaker")?;
    stream.play().context("starting the speaker")?;
    Ok((stream, rate))
}
