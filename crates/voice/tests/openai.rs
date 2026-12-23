//! the OpenAI-compatible providers against an in-process HTTP/1.1 mock.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use voice::openai::{KeySource, NoKey};
use voice::openai_stt::OpenAiStt;
use voice::openai_tts::OpenAiTts;
use voice::wav::pcm_to_wav;
use voice::{Pcm, SttProvider, TtsProvider};

#[derive(Clone, Debug)]
struct Req {
    path: String,
    /// lowercased names
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

struct Res {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

type Handler = Arc<dyn Fn(&Req) -> Res + Send + Sync>;

/// serves `handler` on a free port; returns the base url and every request seen
async fn mock(
    handler: impl Fn(&Req) -> Res + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<Req>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (h, s): (Handler, _) = (Arc::new(handler), seen.clone());
    tokio::spawn(async move {
        loop {
            let (conn, _) = listener.accept().await.unwrap();
            let (h, s) = (h.clone(), s.clone());
            tokio::spawn(async move {
                let mut conn = BufReader::new(conn);
                // keep-alive: one request after another on the same connection
                while let Some(req) = read_req(&mut conn).await {
                    let res = h(&req);
                    s.lock().unwrap().push(req);
                    let ct = match res.content_type {
                        "" => String::new(),
                        t => format!("content-type: {t}\r\n"),
                    };
                    let head = format!(
                        "HTTP/1.1 {} X\r\n{ct}content-length: {}\r\n\r\n",
                        res.status,
                        res.body.len()
                    );
                    let w = conn.get_mut();
                    if w.write_all(head.as_bytes()).await.is_err()
                        || w.write_all(&res.body).await.is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    (url, seen)
}

async fn read_req(r: &mut BufReader<tokio::net::TcpStream>) -> Option<Req> {
    let mut line = String::new();
    if r.read_line(&mut line).await.ok()? == 0 {
        return None;
    }
    let path = line.split_whitespace().nth(1)?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).await.ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        let (n, v) = h.split_once(':')?;
        headers.push((n.trim().to_ascii_lowercase(), v.trim().to_string()));
    }
    let len: usize = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .map_or(0, |(_, v)| v.parse().unwrap());
    let mut body = vec![0; len];
    r.read_exact(&mut body).await.ok()?;
    Some(Req {
        path,
        headers,
        body,
    })
}

fn ok_json(v: serde_json::Value) -> Res {
    Res {
        status: 200,
        content_type: "application/json",
        body: v.to_string().into_bytes(),
    }
}

fn wav(rate: u32, n: usize) -> Res {
    Res {
        status: 200,
        content_type: "audio/wav",
        body: pcm_to_wav(&Pcm {
            sample_rate: rate,
            samples: vec![0.25; n],
        }),
    }
}

/// hands out keys in order; the last one sticks. Counts refreshes
struct Keys {
    keys: Vec<&'static str>,
    next: AtomicUsize,
    refreshes: AtomicUsize,
}

impl Keys {
    fn new(keys: &[&'static str]) -> Arc<Keys> {
        Arc::new(Keys {
            keys: keys.to_vec(),
            next: AtomicUsize::new(0),
            refreshes: AtomicUsize::new(0),
        })
    }
}

impl KeySource for Keys {
    fn key(&self, refresh: bool) -> anyhow::Result<Option<String>> {
        if refresh {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            self.next.fetch_add(1, Ordering::SeqCst);
        }
        let i = self.next.load(Ordering::SeqCst).min(self.keys.len() - 1);
        Ok(Some(self.keys[i].to_string()))
    }
}

/// the providers block: run them where the app does, off the async workers
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap()
}

fn transcribe(stt: Arc<OpenAiStt>, samples: Vec<f32>) -> anyhow::Result<String> {
    let mut s = stt.start("ru")?;
    s.feed(&samples[..samples.len() / 2]);
    s.feed(&samples[samples.len() / 2..]);
    s.finish()
}

#[tokio::test(flavor = "multi_thread")]
async fn stt_posts_wav_and_returns_text() {
    let (url, seen) = mock(|_| ok_json(serde_json::json!({"text": "  какая погода  "}))).await;
    let stt = Arc::new(OpenAiStt::new(
        &format!("{url}/"),
        "whisper-1",
        Keys::new(&["k1"]),
    ));
    let text = blocking(move || transcribe(stt, vec![0.1; 1600]))
        .await
        .unwrap();
    assert_eq!(text, "какая погода");

    let req = seen.lock().unwrap()[0].clone();
    assert_eq!(req.path, "/v1/audio/transcriptions");
    assert_eq!(req.header("authorization"), Some("Bearer k1"));
    assert!(req
        .header("content-type")
        .is_some_and(|c| c.starts_with("multipart/form-data; boundary=")));
    let body = req.body_text();
    for field in [
        "name=\"model\"\r\n\r\nwhisper-1",
        "name=\"language\"\r\n\r\nru",
        "name=\"response_format\"\r\n\r\njson",
        "name=\"file\"; filename=\"audio.wav\"",
        "content-type: audio/wav",
    ] {
        assert!(
            body.to_lowercase().contains(&field.to_lowercase()),
            "{field} in {body:.400}"
        );
    }
    // the whole utterance, both feeds, as 16 kHz 16-bit mono
    let at = req.body.windows(4).position(|w| w == b"RIFF").unwrap();
    let wav = &req.body[at..];
    assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
    assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 3200);
}

#[tokio::test(flavor = "multi_thread")]
async fn stt_sends_a_language_list_to_the_openai_model() {
    let (url, seen) = mock(|_| ok_json(serde_json::json!({"text": "ok"}))).await;
    let stt = Arc::new(OpenAiStt::new(&url, "gpt-transcribe", Keys::new(&["k1"])));
    blocking(move || transcribe(stt, vec![0.1; 1600]))
        .await
        .unwrap();
    let body = seen.lock().unwrap()[0].body_text();
    assert!(
        body.contains("name=\"languages[]\"\r\n\r\nru"),
        "{body:.400}"
    );
    assert!(!body.contains("name=\"language\""), "{body:.400}");
}

#[tokio::test(flavor = "multi_thread")]
async fn tts_returns_pcm_per_sentence() {
    let (url, seen) = mock(|r| {
        let input = serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["input"]
            .as_str()
            .unwrap()
            .to_string();
        // a length per sentence, so order shows
        wav(24_000, input.chars().count())
    })
    .await;
    let tts = OpenAiTts::new(&url, "tts-1", "alloy", Keys::new(&["k1"]));
    let got = blocking(move || {
        let mut got = Vec::new();
        tts.synthesize("Привет. Как дела?", &mut |p| {
            got.push(p);
            true
        })
        .map(|_| got)
    })
    .await
    .unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].sample_rate, 24_000);
    assert_eq!(
        (got[0].samples.len(), got[1].samples.len()),
        ("Привет.".chars().count(), "Как дела?".chars().count())
    );

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].path, "/v1/audio/speech");
    let body: serde_json::Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(body["model"], "tts-1");
    assert_eq!(body["voice"], "alloy");
    assert_eq!(body["response_format"], "wav");
}

#[tokio::test(flavor = "multi_thread")]
async fn tts_stops_requesting_once_the_sink_says_stop() {
    let (url, seen) = mock(|_| wav(24_000, 10)).await;
    let tts = OpenAiTts::new(&url, "tts-1", "alloy", Arc::new(NoKey));
    blocking(move || tts.synthesize("Раз. Два. Три.", &mut |_| false))
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_refetches_key_once() {
    let unauthorized = || Res {
        status: 401,
        content_type: "application/json",
        body: br#"{"error":{"message":"Incorrect API key provided: sk-...old"}}"#.to_vec(),
    };
    let (url, seen) = mock(move |r| match r.header("authorization") {
        Some("Bearer new") => ok_json(serde_json::json!({"text": "ok"})),
        _ => unauthorized(),
    })
    .await;
    // the cached key is stale; the refreshed one works
    let keys = Keys::new(&["old", "new"]);
    let stt = Arc::new(OpenAiStt::new(&url, "whisper-1", keys.clone()));
    let s = stt.clone();
    assert_eq!(
        blocking(move || transcribe(s, vec![0.0; 10]))
            .await
            .unwrap(),
        "ok"
    );
    assert_eq!(keys.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(seen.lock().unwrap().len(), 2);

    // a key that stays wrong: one retry, then the error names endpoint and status
    let keys = Keys::new(&["old", "still-old"]);
    let stt = Arc::new(OpenAiStt::new(&url, "whisper-1", keys.clone()));
    let e = blocking(move || transcribe(stt, vec![0.0; 10]))
        .await
        .unwrap_err();
    let e = format!("{e:#}");
    assert_eq!(
        e,
        format!("stt openai: POST {url}/audio/transcriptions → 401 Unauthorized")
    );
    assert_eq!(keys.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn server_errors_quote_the_message() {
    let (url, _) = mock(|_| Res {
        status: 404,
        content_type: "application/json",
        body: br#"{"error":{"message":"The model `tts-9` does not exist"}}"#.to_vec(),
    })
    .await;
    let tts = OpenAiTts::new(&url, "tts-9", "alloy", Arc::new(NoKey));
    let e = blocking(move || tts.synthesize("Привет.", &mut |_| true))
        .await
        .unwrap_err();
    assert_eq!(
        format!("{e:#}"),
        format!(
            "tts openai: POST {url}/audio/speech → 404 Not Found: The model `tts-9` does not exist"
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_refused_fails_fast() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/v1");
    let stt = Arc::new(OpenAiStt::new(&url, "whisper-1", Arc::new(NoKey)));
    let t = Instant::now();
    let e = blocking(move || transcribe(stt, vec![0.0; 10]))
        .await
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert_eq!(
        format!("{e:#}"),
        format!("stt openai: POST {url}/audio/transcriptions → could not connect")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_key_sends_no_auth_header() {
    let (url, seen) = mock(|_| wav(16_000, 4)).await;
    let tts = OpenAiTts::new(&url, "tts-1", "alloy", Arc::new(NoKey));
    blocking(move || tts.synthesize("Привет.", &mut |_| true))
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("authorization"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn non_wav_response_is_rejected() {
    let (url, _) = mock(|_| Res {
        status: 200,
        content_type: "audio/mpeg",
        body: b"ID3\x04\x00 not pcm".to_vec(),
    })
    .await;
    let tts = OpenAiTts::new(&url, "tts-1", "alloy", Arc::new(NoKey));
    let mut played = 0;
    let e = blocking(move || {
        tts.synthesize("Привет.", &mut |_| {
            played += 1;
            true
        })
        .map(|_| played)
    })
    .await
    .unwrap_err();
    assert_eq!(
        format!("{e:#}"),
        "tts openai: expected audio/wav, the server sent audio/mpeg"
    );

    // no content type at all: the bytes themselves must be a WAV
    let (url, _) = mock(|_| Res {
        status: 200,
        content_type: "",
        body: b"ID3\x04\x00 not pcm".to_vec(),
    })
    .await;
    let tts = OpenAiTts::new(&url, "tts-1", "alloy", Arc::new(NoKey));
    let e = blocking(move || tts.synthesize("Привет.", &mut |_| true))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("not a WAV file"), "{e:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn debug_redacts_key() {
    let (url, _) = mock(|_| ok_json(serde_json::json!({"text": "ok"}))).await;
    let stt = Arc::new(OpenAiStt::new(
        &url,
        "whisper-1",
        Keys::new(&["sk-secret-1"]),
    ));
    let tts = OpenAiTts::new(&url, "tts-1", "alloy", Keys::new(&["sk-secret-1"]));
    let s = stt.clone();
    blocking(move || transcribe(s, vec![0.0; 10]))
        .await
        .unwrap();
    let shown = format!("{stt:?} {tts:?}");
    assert!(!shown.contains("sk-secret"), "{shown}");
    assert!(shown.contains(&url), "{shown}");
}
