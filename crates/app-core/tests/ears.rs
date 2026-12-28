//! an assistant is called by name: a real kernel in between, the `speech` plugin faked, or
//! the real one with a recording (ignored, needs files)
mod support;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::assistants::{Assistant, AssistantsConfig};
use app_core::config::AppRole;
use app_core::ears::{called, Called, Ears, EarsState, Names, Problem};
use app_core::kernel::{kernel_config, KernelHandle};
use support::{kernel, loaded, secret, token};
use tokio::sync::{mpsc, watch, Notify};
use voice::audio::{AudioIo, CaptureHandle};
use voice::{Pcm, VoiceCmd, VoicePhase};
use vynkor_sdk::proto::{envelope, ActionResponse, ActionStatus, Envelope, PluginManifest};
use vynkor_sdk::VynkorClient;

const WAIT: Duration = Duration::from_secs(20);

/// each capture plays the next recording at the speed of life, then silence
#[derive(Default)]
struct Recordings {
    next: Mutex<VecDeque<Vec<f32>>>,
    played: Mutex<usize>,
}

impl AudioIo for Recordings {
    fn start_capture(&self) -> anyhow::Result<CaptureHandle> {
        let pcm = self.next.lock().unwrap().pop_front().unwrap_or_default();
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let mut chunks = pcm.chunks(160).map(<[f32]>::to_vec);
            loop {
                let c = chunks.next().unwrap_or_else(|| vec![0.0; 160]);
                if tx.send(c).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Ok(CaptureHandle::new(rx, || {}))
    }
    fn play(&self, _: Pcm) -> anyhow::Result<()> {
        *self.played.lock().unwrap() += 1;
        Ok(())
    }
    fn stop_playback(&self) {}
    fn playback_idle(&self) -> bool {
        true
    }
}

/// says it heard the first name once a second of sound is in; `old`: knows no names
async fn fake_speech(socket: String, secret: String, old: bool, sent: Arc<Mutex<Vec<String>>>) {
    let mac = vynkor::auth::plugin_key::plugin_mac_secret(secret.as_bytes(), "speech");
    let mut c = VynkorClient::connect_with_secret(&socket, mac.as_bytes())
        .await
        .unwrap();
    let manifest = PluginManifest {
        actions: vec!["stt_listen_start".into(), "stt_listen_stop".into()],
        permissions: vec![
            "PERMISSION_IPC_SEND".into(),
            "PERMISSION_EVENT_PUBLISH".into(),
            "PERMISSION_AUDIO_STREAM".into(),
        ],
        ..Default::default()
    };
    c.register_with_token("speech", manifest, &token(&secret, "speech"))
        .await
        .unwrap();
    let (mut name, mut bytes) = (String::new(), 0);
    while let Ok(env) = c.recv().await {
        match env.payload {
            Some(envelope::Payload::ActionRequest(r)) => {
                let p: serde_json::Value = serde_json::from_slice(&r.params_json).unwrap();
                sent.lock().unwrap().push(r.action.clone());
                if let Some(n) = p["names"][0]["id"].as_str() {
                    name = n.into();
                }
                let mut data = serde_json::json!({"stream_id": p["stream_id"]});
                if !old {
                    data["names"] = true.into();
                }
                let reply = Envelope {
                    payload: Some(envelope::Payload::ActionResponse(ActionResponse {
                        action_id: r.action_id,
                        status: ActionStatus::ActionOk as i32,
                        data_json: data.to_string().into_bytes(),
                        error: String::new(),
                    })),
                    ..Default::default()
                };
                c.send("kernel", reply).await.unwrap();
            }
            Some(envelope::Payload::AudioStreamChunk(a)) => {
                let before = bytes;
                bytes += a.data.len();
                if before < 32_000 && bytes >= 32_000 {
                    let heard = serde_json::json!({
                        "stream_id": a.stream_id, "name": name, "at_ms": bytes / 32,
                    });
                    c.publish_event("stt_name_heard", heard.to_string().as_bytes(), 5_000)
                        .await
                        .unwrap();
                }
            }
            _ => {}
        }
    }
}

struct Stand {
    kernel: KernelHandle,
    cmds: mpsc::Receiver<VoiceCmd>,
    phase: watch::Sender<VoicePhase>,
    called: Called,
    state: watch::Receiver<EarsState>,
    audio: Arc<Recordings>,
    assistants: watch::Sender<AssistantsConfig>,
    secret: String,
}

fn jarvis() -> AssistantsConfig {
    let name = |en: &str, ru: &str| if language() == "ru" { ru } else { en }.to_string();
    AssistantsConfig {
        listen: true,
        list: vec![
            Assistant {
                id: "j".into(),
                name: name("Jarvis", "Джарвис"),
                ..Default::default()
            },
            Assistant {
                id: "f".into(),
                name: name("Friday", "Пятница"),
                ..Default::default()
            },
        ],
    }
}

/// `binary`: the real plugin, run by the kernel
async fn stand(dir: &Path, binary: Option<&str>, model: &Path, sound: Vec<Vec<f32>>) -> Stand {
    let secret = secret();
    let plugins = dir.join("plugins.d");
    std::fs::create_dir_all(&plugins).unwrap();
    let def = format!(
        "id: speech\nbinary: {}\nenv:\n  - STT_PLUGIN_NAMES_MODEL_DIR={}\n",
        binary.unwrap_or("/bin/true"),
        model.display()
    );
    std::fs::write(plugins.join("speech.yaml"), def).unwrap();
    let main = dir.join("config.yaml");
    std::fs::write(&main, format!("data_dir: {}\n", dir.join("data").display())).unwrap();
    // the model is "downloaded"
    let models_root = dir.join("models");
    let spec = voice::models::names_for(&language());
    std::fs::create_dir_all(models_root.join("names").join(spec.name)).unwrap();

    let mut kcfg = kernel(dir, &secret);
    if binary.is_some() {
        kcfg.plugins = app_core::config::load(&main).unwrap().kernel.plugins;
    }
    let cfg = loaded(kcfg, AppRole::Host);
    let kernel = KernelHandle::start(&cfg).await.unwrap();
    let link = AgentLink::spawn(
        kernel.socket_path.clone(),
        LinkAuth::from_kernel(&kernel_config(&cfg)),
        kernel.status.clone(),
    );
    let (cmds_tx, cmds) = mpsc::channel(4);
    let (phase, phase_rx) = watch::channel(VoicePhase::Idle);
    let (assistants, assistants_rx) = watch::channel(jarvis());
    let state = Arc::new(watch::channel(EarsState::Off).0);
    let state_rx = state.subscribe();
    let called = Called::default();
    let audio = Arc::new(Recordings {
        next: Mutex::new(sound.into()),
        ..Default::default()
    });
    let ears = Ears {
        link,
        audio: audio.clone(),
        cmds: cmds_tx,
        phase: phase_rx,
        called: called.clone(),
        models_root,
        model: spec,
        names: Names {
            assistants: assistants_rx,
            state,
            config: main,
            reload: Arc::new(Notify::new()),
            no_beep: Arc::new(|| false),
        },
    };
    tokio::spawn(ears.run());
    Stand {
        kernel,
        cmds,
        phase,
        called,
        state: state_rx,
        audio,
        assistants,
        secret,
    }
}

/// of the recordings
fn language() -> String {
    std::env::var("NAMES_LANG").unwrap_or_else(|_| "en".into())
}

fn loud(secs: usize) -> Vec<f32> {
    (0..16_000 * secs)
        .map(|i| 0.1 * (i as f32 * 0.1).sin())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_starts_a_talk_with_that_assistant() {
    let d = tempfile::tempdir().unwrap();
    let mut s = stand(d.path(), None, d.path(), vec![loud(3), loud(1)]).await;
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (sock, key) = (s.kernel.socket_path.clone(), s.secret.clone());
    tokio::spawn(fake_speech(sock, key, false, sent.clone()));
    let woken = tokio::time::timeout(WAIT, s.cmds.recv()).await.unwrap();
    let Some(VoiceCmd::Wake { mut mic, before }) = woken else {
        panic!("not a wake");
    };
    // what was said since the name, and the same microphone goes on
    assert!(before.len() >= 16 * 250, "{}", before.len());
    assert!(mic.chunks.recv().await.is_some());
    assert_eq!(called(&s.called).unwrap().id, "j");
    // the talk: a beep, and no search until it is over
    s.phase.send_replace(VoicePhase::Listening);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(*s.audio.played.lock().unwrap(), 1);
    assert_eq!(s.audio.next.lock().unwrap().len(), 1);
    s.phase.send_replace(VoicePhase::Idle);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(called(&s.called), None);
    assert!(s.audio.next.lock().unwrap().is_empty(), "listens again");
    // turned off: the plugin is told to stop
    s.assistants.send_modify(|a| a.listen = false);
    let off = s.state.wait_for(|x| *x == EarsState::Off);
    tokio::time::timeout(WAIT, off).await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let last = sent.lock().unwrap().last().cloned();
    assert_eq!(last.as_deref(), Some("stt_listen_stop"));
    s.kernel.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_speech_plugin_is_told_apart() {
    let d = tempfile::tempdir().unwrap();
    let mut s = stand(d.path(), None, d.path(), vec![]).await;
    let (sock, key) = (s.kernel.socket_path.clone(), s.secret.clone());
    let sent = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(fake_speech(sock, key, true, sent.clone()));
    let old = EarsState::Failed(Problem::OldPlugin);
    let seen = s.state.wait_for(|x| *x == old);
    tokio::time::timeout(WAIT, seen).await.unwrap().unwrap();
    // nobody can change the settings any more: it still waits between the tries
    drop(s.assistants);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let tries = sent.lock().unwrap().len();
    assert!(tries <= 4, "{tries} calls in a second");
    s.kernel.stop().await.unwrap();
}

/// SPEECH_BIN, NAMES_MODEL, NAMES_LANG (en if unset), CALLS (16 kHz mono 16-bit wav files with a name, `:`-separated,
/// each `path=id` or `path=` when nobody is called)
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_real_plugin_hears_the_recordings() {
    let _ = tracing_subscriber::fmt().with_env_filter("info").try_init();
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
    let (bin, model) = (var("SPEECH_BIN"), var("NAMES_MODEL"));
    let mut wrong = 0;
    for call in var("CALLS").split(':') {
        let (path, id) = call.split_once('=').unwrap();
        let raw = std::fs::read(path).unwrap();
        let pcm: Vec<f32> = raw[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        let secs = pcm.len() as f32 / 16_000.0;
        let d = tempfile::tempdir().unwrap();
        let mut s = stand(d.path(), Some(&bin), Path::new(&model), vec![pcm]).await;
        let ready = s.state.wait_for(|x| *x == EarsState::Waiting);
        tokio::time::timeout(WAIT, ready).await.unwrap().unwrap();
        let wait = Duration::from_secs_f32(secs + 3.0);
        let got = tokio::time::timeout(wait, s.cmds.recv()).await;
        let who = called(&s.called).map(|a| a.id).unwrap_or_default();
        let kept = match got {
            Ok(Some(VoiceCmd::Wake { before, .. })) => before.len() / 16,
            _ => 0,
        };
        let ok = who == id;
        println!(
            "{path}: `{who}`, kept {kept} ms, {}",
            if ok { "ok" } else { "WRONG" }
        );
        wrong += usize::from(!ok);
        s.kernel.stop().await.unwrap();
    }
    assert_eq!(wrong, 0);
}
