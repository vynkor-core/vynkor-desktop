//! manual check: tray icon cycles its colours and a notification pops up.
//! `cargo run -p vynkor-platform --example notify`

use std::time::Duration;

use platform::Health;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();
    let p = platform::native();
    p.notify(
        "Host unreachable",
        "sample connection-loss notification",
        true,
    );
    for h in [Health::Connecting, Health::Ok, Health::Down] {
        p.set_tray(h, &format!("{h:?}"));
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    p.notify(
        "Connection restored",
        "replaces the previous notification",
        false,
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
}
