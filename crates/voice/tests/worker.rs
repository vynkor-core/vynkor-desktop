//! the worker protocol end to end over real pipes, with fake engines on the
//! worker side.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use voice::worker::{serve_stt, serve_tts, Conn, Spawn, WorkerStt, WorkerTts};
use voice::{Pcm, SttProvider, SttSession, TtsProvider};

/// every sample any session was fed
type Fed = Arc<Mutex<Vec<f32>>>;

#[derive(Default)]
struct FakeStt {
    fed: Fed,
    fail_start: bool,
}

struct FakeSession(Fed, String);

impl SttProvider for FakeStt {
    fn start(&self, language: &str) -> anyhow::Result<Box<dyn SttSession>> {
        if self.fail_start {
            anyhow::bail!("missing required model file: /m/encoder.onnx");
        }
        Ok(Box::new(FakeSession(
            self.fed.clone(),
            language.to_string(),
        )))
    }
    fn unload(&self) {}
}

impl SttSession for FakeSession {
    fn feed(&mut self, samples_16k: &[f32]) {
        self.0.lock().unwrap().extend_from_slice(samples_16k);
    }
    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        let n = self.0.lock().unwrap().len();
        Ok(format!("{} {n}", self.1))
    }
}

/// a worker thread per spawn; counts spawns
fn spawner<E: Send + Sync + 'static>(
    engine: Arc<E>,
    serve: fn(&E, std::io::PipeReader, std::io::PipeWriter),
) -> (Spawn, Arc<AtomicUsize>) {
    let spawns = Arc::new(AtomicUsize::new(0));
    let n = spawns.clone();
    let spawn: Spawn = Arc::new(move || {
        n.fetch_add(1, Ordering::SeqCst);
        let (app_r, worker_w) = std::io::pipe()?;
        let (worker_r, app_w) = std::io::pipe()?;
        let e = engine.clone();
        std::thread::spawn(move || serve(&e, worker_r, worker_w));
        Ok(Conn::new(app_r, app_w))
    });
    (spawn, spawns)
}

fn stt_worker(stt: Arc<FakeStt>) -> (WorkerStt, Arc<AtomicUsize>) {
    let (spawn, n) = spawner(stt, |e, r, w| {
        let _ = serve_stt(e, r, w);
    });
    (WorkerStt::new(spawn), n)
}

#[test]
fn stt_round_trip_and_respawn_after_unload() {
    let fake = Arc::new(FakeStt::default());
    let (stt, spawns) = stt_worker(fake.clone());
    let mut s = stt.start("ru").unwrap();
    s.feed(&[0.5; 100]);
    s.feed(&[-0.25; 60]);
    assert_eq!(s.finish().unwrap(), "ru 160");
    assert_eq!(fake.fed.lock().unwrap()[100], -0.25, "samples cross intact");
    // a second turn reuses the worker
    let s = stt.start("en").unwrap();
    assert_eq!(s.finish().unwrap(), "en 160");
    assert_eq!(spawns.load(Ordering::SeqCst), 1);
    stt.unload();
    let _ = stt.start("ru").unwrap();
    assert_eq!(spawns.load(Ordering::SeqCst), 2, "unload ends the worker");
}

#[test]
fn stt_engine_errors_come_back_as_errors() {
    let (stt, spawns) = stt_worker(Arc::new(FakeStt {
        fail_start: true,
        ..Default::default()
    }));
    let e = stt.start("ru").err().expect("must fail");
    assert!(
        format!("{e:#}").contains("missing required model file"),
        "{e:#}"
    );
    // an engine error keeps the worker; only a broken pipe drops it
    let _ = stt.start("ru");
    assert_eq!(spawns.load(Ordering::SeqCst), 1);
}

#[test]
fn a_dead_worker_is_an_error_then_respawned() {
    let spawns = Arc::new(AtomicUsize::new(0));
    let n = spawns.clone();
    let spawn: Spawn = Arc::new(move || {
        n.fetch_add(1, Ordering::SeqCst);
        // the worker hangs up at once
        let (app_r, worker_w) = std::io::pipe()?;
        let (_worker_r, app_w) = std::io::pipe()?;
        drop(worker_w);
        Ok(Conn::new(app_r, app_w))
    });
    let stt = WorkerStt::new(spawn);
    let e = stt.start("ru").err().expect("must fail");
    assert!(format!("{e:#}").contains("worker stopped"), "{e:#}");
    let _ = stt.start("ru");
    assert_eq!(spawns.load(Ordering::SeqCst), 2);
}

#[test]
fn a_failing_spawn_is_named() {
    let spawn: Spawn = Arc::new(|| Err(std::io::Error::other("no such file")));
    let e = WorkerTts::new(spawn)
        .synthesize("x", &mut |_| true)
        .unwrap_err();
    assert!(
        format!("{e:#}").contains("could not start the speech synthesis worker"),
        "{e:#}"
    );
}

/// one pcm per word; counts how many it made
#[derive(Default)]
struct FakeTts {
    made: AtomicUsize,
    /// no pause between words: they are all in the pipe before an abort lands
    fast: bool,
}

impl TtsProvider for FakeTts {
    fn synthesize(&self, text: &str, sink: &mut dyn FnMut(Pcm) -> bool) -> anyhow::Result<()> {
        if text == "fail" {
            anyhow::bail!("synthesis failed");
        }
        for (i, _) in text.split_whitespace().enumerate() {
            self.made.fetch_add(1, Ordering::SeqCst);
            let pcm = Pcm {
                sample_rate: 22_050,
                samples: vec![i as f32; 10],
            };
            if !sink(pcm) {
                break;
            }
            if !self.fast {
                // give an abort time to arrive before the next sentence
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        Ok(())
    }
    fn unload(&self) {}
}

fn tts_worker(tts: Arc<FakeTts>) -> (WorkerTts, Arc<AtomicUsize>) {
    let (spawn, n) = spawner(tts, |e, r, w| {
        let _ = serve_tts(e, r, w);
    });
    (WorkerTts::new(spawn), n)
}

#[test]
fn tts_streams_sentences_in_order() {
    let (tts, _) = tts_worker(Arc::new(FakeTts::default()));
    let mut got = Vec::new();
    tts.synthesize("a b c", &mut |p| {
        got.push(p);
        true
    })
    .unwrap();
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|p| p.sample_rate == 22_050));
    assert_eq!(got[2].samples, vec![2.0; 10]);
    let e = tts.synthesize("fail", &mut |_| true).unwrap_err();
    assert!(format!("{e:#}").contains("synthesis failed"), "{e:#}");
}

#[test]
fn tts_abort_stops_the_worker_and_keeps_the_stream_in_sync() {
    let fake = Arc::new(FakeTts::default());
    let (tts, spawns) = tts_worker(fake.clone());
    let mut seen = 0;
    tts.synthesize("a b c d e f g h", &mut |_| {
        seen += 1;
        false
    })
    .unwrap();
    assert_eq!(seen, 1, "nothing reaches the sink after it said stop");
    assert!(
        fake.made.load(Ordering::SeqCst) < 8,
        "the worker stopped early"
    );
    // the next request is not aborted by the old abort
    let mut got = 0;
    tts.synthesize("a b", &mut |_| {
        got += 1;
        true
    })
    .unwrap();
    assert_eq!(got, 2);
    assert_eq!(spawns.load(Ordering::SeqCst), 1);
}

#[test]
fn sentences_already_sent_are_dropped_after_stop() {
    let (tts, _) = tts_worker(Arc::new(FakeTts {
        fast: true,
        ..Default::default()
    }));
    let mut seen = 0;
    tts.synthesize(&"w ".repeat(50), &mut |_| {
        seen += 1;
        false
    })
    .unwrap();
    assert_eq!(seen, 1);
}
