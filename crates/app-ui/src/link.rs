//! the connection to app-core: a subscription that survives app restarts, and
//! one-shot requests.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ipc_local::{read_msg, write_msg, Event, Request, Response};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::model::UiMsg;

const BACKOFF_MIN: Duration = Duration::from_millis(200);
const BACKOFF_MAX: Duration = Duration::from_secs(2);

/// `--socket`, else the same default as `vynkor-desktop`
pub fn socket_or_default(arg: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    arg.or_else(ipc_local::default_socket)
        .ok_or_else(|| anyhow::anyhow!("no private runtime directory — pass --socket"))
}

/// subscribes and forwards events; reconnects with a growing pause (200 ms up
/// to 2 s) whenever the connection fails or ends. Returns when `tx` is closed
pub async fn run_link(socket: PathBuf, tx: mpsc::Sender<UiMsg>) {
    let mut backoff = BACKOFF_MIN;
    loop {
        match subscribe(&socket).await {
            Ok(mut conn) => {
                backoff = BACKOFF_MIN;
                if tx.send(UiMsg::Connected(true)).await.is_err() {
                    return;
                }
                while let Ok(ev) = read_msg::<_, Event>(&mut conn).await {
                    if tx.send(UiMsg::Event(ev)).await.is_err() {
                        return;
                    }
                }
                if tx.send(UiMsg::Connected(false)).await.is_err() {
                    return;
                }
            }
            Err(_) => {
                // still down: say so once, not on every attempt
                if tx.send(UiMsg::Connected(false)).await.is_err() {
                    return;
                }
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

async fn subscribe(socket: &Path) -> io::Result<UnixStream> {
    let mut conn = UnixStream::connect(socket).await?;
    write_msg(&mut conn, &Request::Subscribe).await?;
    Ok(conn)
}

/// one request, one response
pub async fn request(socket: &Path, req: &Request) -> io::Result<Response> {
    let mut conn = UnixStream::connect(socket).await?;
    write_msg(&mut conn, req).await?;
    read_msg(&mut conn).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;
    use tokio::time::timeout;

    fn state(title: &str) -> Event {
        Event::State {
            role: "host".into(),
            health: "ok".into(),
            title: title.into(),
            body: String::new(),
            listening: false,
            voice: "idle".into(),
            last_reply: String::new(),
            host: String::new(),
            diagnosis: String::new(),
            first_run: false,
            onboarding: String::new(),
        }
    }

    async fn next(rx: &mut mpsc::Receiver<UiMsg>) -> UiMsg {
        timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a message in time")
            .expect("link alive")
    }

    /// accepts one subscriber, sends a state, hangs up
    async fn serve_once(l: UnixListener, title: &str) {
        let (mut c, _) = l.accept().await.unwrap();
        assert_eq!(
            read_msg::<_, Request>(&mut c).await.unwrap(),
            Request::Subscribe
        );
        write_msg(&mut c, &state(title)).await.unwrap();
    }

    #[tokio::test]
    async fn reconnects_after_server_restart() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("ctl.sock");
        let (tx, mut rx) = mpsc::channel(16);

        let first = UnixListener::bind(&sock).unwrap();
        tokio::spawn(run_link(sock.clone(), tx));
        serve_once(first, "one").await;
        assert_eq!(next(&mut rx).await, UiMsg::Connected(true));
        assert_eq!(next(&mut rx).await, UiMsg::Event(state("one")));
        assert_eq!(next(&mut rx).await, UiMsg::Connected(false));

        // the app is gone for a moment, then comes back on the same path
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_file(&sock).unwrap();
        let second = UnixListener::bind(&sock).unwrap();
        serve_once(second, "two").await;
        let mut saw = Vec::new();
        while saw.len() < 2 {
            match next(&mut rx).await {
                UiMsg::Connected(false) => {} // failed attempts while it was down
                m => saw.push(m),
            }
        }
        assert_eq!(
            saw,
            vec![UiMsg::Connected(true), UiMsg::Event(state("two"))]
        );
    }

    #[tokio::test]
    async fn request_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("ctl.sock");
        let l = UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let req: Request = read_msg(&mut c).await.unwrap();
            assert_eq!(req, Request::Ptt { start: true });
            write_msg(
                &mut c,
                &Response::Ok {
                    message: "listening".into(),
                },
            )
            .await
            .unwrap();
        });
        let r = request(&sock, &Request::Ptt { start: true }).await.unwrap();
        assert_eq!(
            r,
            Response::Ok {
                message: "listening".into()
            }
        );
    }
}
