//! Try the push-to-talk shortcut on a desktop, without the app:
//! `cargo run -p vynkor-platform --example hotkey -- CTRL+F9`. It prints how the
//! shortcut is doing and each press and release; a line on stdin is a new shortcut.

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let first = std::env::args().nth(1);
    let (tx, rx) = watch::channel(first.unwrap_or(platform::trigger::DEFAULT.into()));
    let toggle = ["ctl", "ptt", "toggle"].map(String::from).to_vec();
    let mut hotkey = platform::native().hotkey(rx, toggle);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut typing = true;
    loop {
        tokio::select! {
            Ok(()) = hotkey.status.changed() => println!("{:?}", *hotkey.status.borrow_and_update()),
            Some(e) = hotkey.events.recv() => println!("{e:?}"),
            line = lines.next_line(), if typing => match line {
                Ok(Some(l)) => {
                    let _ = tx.send(l.trim().to_string());
                }
                _ => typing = false,
            },
            else => return,
        }
    }
}
