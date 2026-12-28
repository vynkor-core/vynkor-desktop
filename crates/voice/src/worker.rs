//! speech engines in a child process. The app links no onnxruntime: stt and
//! tts each run in a `vynkor-voice-worker`, spawned on first use and killed on
//! unload, so an idle app gives all model memory back to the os.
//!
//! Wire format, both ways: a tag byte, a u32 LE payload length, the payload.
//! Samples are f32 LE.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use anyhow::{anyhow, bail};

use crate::pcm::Pcm;
use crate::provider::{SttProvider, SttSession, TtsProvider};

// app -> worker
const START: u8 = b'S';
const FEED: u8 = b'F';
const FINISH: u8 = b'E';
const SYNTH: u8 = b'Y';
const ABORT: u8 = b'A';
// worker -> app
const OK: u8 = b'O';
const TEXT: u8 = b'T';
const PCM: u8 = b'P';
const DONE: u8 = b'D';
const ERROR: u8 = b'X';

/// 10 minutes of 48 kHz audio; anything bigger is a broken stream
const MAX_FRAME: usize = 128 << 20;

fn write_frame(w: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    w.write_all(&[tag])?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

fn read_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes"),
        ));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

fn samples_to_bytes(s: &[f32]) -> Vec<u8> {
    s.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn bytes_to_samples(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

fn text_of(payload: Vec<u8>) -> String {
    String::from_utf8_lossy(&payload).into_owned()
}

/// one live worker as the app sees it; dropping it ends the worker
pub struct Conn {
    child: Option<Child>,
    r: Box<dyn Read + Send>,
    w: Box<dyn Write + Send>,
}

impl Conn {
    /// any byte pipe pair (tests)
    pub fn new(r: impl Read + Send + 'static, w: impl Write + Send + 'static) -> Conn {
        Conn {
            child: None,
            r: Box::new(BufReader::new(r)),
            w: Box::new(BufWriter::new(w)),
        }
    }

    /// spawns `cmd` with piped stdin and stdout; stderr goes to the app's log
    pub fn spawn(cmd: &mut Command) -> io::Result<Conn> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let (Some(w), Some(r)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(io::Error::other("worker pipes missing"));
        };
        let mut c = Conn::new(r, w);
        c.child = Some(child);
        Ok(c)
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub type Spawn = Arc<dyn Fn() -> io::Result<Conn> + Send + Sync>;

/// a worker started on demand; an i/o error drops it, the next call respawns
struct Worker {
    name: &'static str,
    spawn: Spawn,
    conn: Mutex<Option<Conn>>,
}

impl Worker {
    fn new(name: &'static str, spawn: Spawn) -> Arc<Worker> {
        Arc::new(Worker {
            name,
            spawn,
            conn: Mutex::new(None),
        })
    }

    fn call<T>(&self, f: impl FnOnce(&mut Conn) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut slot = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            let c = (self.spawn)()
                .map_err(|e| anyhow!("could not start the {} worker: {e}", self.name))?;
            *slot = Some(c);
        }
        let conn = slot.as_mut().expect("just set");
        let r = f(conn);
        if let Err(e) = &r {
            if e.downcast_ref::<io::Error>().is_some() {
                *slot = None;
                return Err(anyhow!("the {} worker stopped: {e}", self.name));
            }
        }
        r
    }

    /// starts it, and it loads its model; a failure is told by the call that needs it
    fn warm(&self) {
        let _ = self.call(|_| Ok(()));
    }

    fn stop(&self) {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// the worker's answer to a request: `want` or its error message
fn expect(conn: &mut Conn, want: u8) -> anyhow::Result<Vec<u8>> {
    match read_frame(&mut conn.r)? {
        (t, p) if t == want => Ok(p),
        (ERROR, p) => bail!("{}", text_of(p)),
        (t, _) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected frame {:?}", t as char),
        )
        .into()),
    }
}

pub struct WorkerStt(Arc<Worker>);

impl WorkerStt {
    pub fn new(spawn: Spawn) -> WorkerStt {
        WorkerStt(Worker::new("speech recognition", spawn))
    }
}

impl SttProvider for WorkerStt {
    fn start(&self, language: &str) -> anyhow::Result<Box<dyn SttSession>> {
        self.0.call(|c| {
            write_frame(&mut c.w, START, language.as_bytes())?;
            expect(c, OK)
        })?;
        Ok(Box::new(WorkerSession {
            worker: self.0.clone(),
            samples: Vec::new(),
        }))
    }

    fn warm(&self) {
        self.0.warm();
    }

    fn unload(&self) {
        self.0.stop();
    }
}

/// buffers the utterance; it crosses to the worker once, on finish
struct WorkerSession {
    worker: Arc<Worker>,
    samples: Vec<f32>,
}

impl SttSession for WorkerSession {
    fn feed(&mut self, samples_16k: &[f32]) {
        self.samples.extend_from_slice(samples_16k);
    }

    fn finish(self: Box<Self>) -> anyhow::Result<String> {
        self.worker.call(|c| {
            write_frame(&mut c.w, FEED, &samples_to_bytes(&self.samples))?;
            write_frame(&mut c.w, FINISH, &[])?;
            Ok(text_of(expect(c, TEXT)?))
        })
    }
}

pub struct WorkerTts(Arc<Worker>);

impl WorkerTts {
    pub fn new(spawn: Spawn) -> WorkerTts {
        WorkerTts(Worker::new("speech synthesis", spawn))
    }
}

impl TtsProvider for WorkerTts {
    fn synthesize(&self, text: &str, sink: &mut dyn FnMut(Pcm) -> bool) -> anyhow::Result<()> {
        self.0.call(|c| {
            write_frame(&mut c.w, SYNTH, text.as_bytes())?;
            let mut aborted = false;
            loop {
                match read_frame(&mut c.r)? {
                    (PCM, p) if p.len() >= 4 => {
                        if aborted {
                            continue;
                        }
                        let pcm = Pcm {
                            sample_rate: u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
                            samples: bytes_to_samples(&p[4..]),
                        };
                        if !sink(pcm) {
                            // the worker stops after the sentence in flight; drain to DONE
                            aborted = true;
                            write_frame(&mut c.w, ABORT, &[])?;
                        }
                    }
                    (DONE, _) => return Ok(()),
                    (ERROR, p) => bail!("{}", text_of(p)),
                    (t, _) => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("unexpected frame {:?}", t as char),
                        )
                        .into())
                    }
                }
            }
        })
    }

    fn warm(&self) {
        self.0.warm();
    }

    fn unload(&self) {
        self.0.stop();
    }
}

/// the worker side of stt; returns when the app closes the pipe
pub fn serve_stt(stt: &dyn SttProvider, r: impl Read, w: impl Write) -> io::Result<()> {
    let (mut r, mut w) = (BufReader::new(r), BufWriter::new(w));
    let mut session: Option<Box<dyn SttSession>> = None;
    loop {
        let (tag, p) = match read_frame(&mut r) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        match tag {
            START => match stt.start(&text_of(p)) {
                Ok(s) => {
                    session = Some(s);
                    write_frame(&mut w, OK, &[])?;
                }
                Err(e) => write_frame(&mut w, ERROR, format!("{e:#}").as_bytes())?,
            },
            FEED => {
                if let Some(s) = session.as_mut() {
                    s.feed(&bytes_to_samples(&p));
                }
            }
            FINISH => match session.take().map(|s| s.finish()) {
                Some(Ok(t)) => write_frame(&mut w, TEXT, t.as_bytes())?,
                Some(Err(e)) => write_frame(&mut w, ERROR, format!("{e:#}").as_bytes())?,
                None => write_frame(&mut w, ERROR, b"no recognition in progress")?,
            },
            t => write_frame(
                &mut w,
                ERROR,
                format!("unknown request {:?}", t as char).as_bytes(),
            )?,
        }
    }
}

/// the worker side of tts; an abort is read while a synthesis runs
pub fn serve_tts(
    tts: &dyn TtsProvider,
    r: impl Read + Send + 'static,
    w: impl Write,
) -> io::Result<()> {
    let mut w = BufWriter::new(w);
    let abort = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = abort.clone();
    std::thread::spawn(move || {
        let mut r = BufReader::new(r);
        loop {
            match read_frame(&mut r) {
                Ok((ABORT, _)) => flag.store(true, Ordering::SeqCst),
                Ok(f) => {
                    if tx.send(Ok(f)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            }
        }
    });
    loop {
        let (tag, p) = match rx.recv() {
            Ok(Ok(f)) => f,
            Ok(Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Ok(Err(e)) => return Err(e),
            Err(_) => return Ok(()),
        };
        if tag != SYNTH {
            write_frame(
                &mut w,
                ERROR,
                format!("unknown request {:?}", tag as char).as_bytes(),
            )?;
            continue;
        }
        // an abort sent before this request was meant for the previous one
        abort.store(false, Ordering::SeqCst);
        let mut write_err = None;
        let r = tts.synthesize(&text_of(p), &mut |pcm| {
            if abort.load(Ordering::SeqCst) {
                return false;
            }
            let mut payload = pcm.sample_rate.to_le_bytes().to_vec();
            payload.extend(samples_to_bytes(&pcm.samples));
            match write_frame(&mut w, PCM, &payload) {
                Ok(()) => true,
                Err(e) => {
                    write_err = Some(e);
                    false
                }
            }
        });
        if let Some(e) = write_err {
            return Err(e);
        }
        match r {
            Ok(()) => write_frame(&mut w, DONE, &[])?,
            Err(e) => write_frame(&mut w, ERROR, format!("{e:#}").as_bytes())?,
        }
    }
}
