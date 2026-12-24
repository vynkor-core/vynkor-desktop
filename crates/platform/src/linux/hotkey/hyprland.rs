//! Hyprland. Its portal takes the shortcut and ignores the key, so the app binds
//! the key itself over the compositor's socket, and again after each reload of
//! the config, which drops binds made at runtime. A key the user's config holds
//! already is never touched.

use std::path::PathBuf;

use anyhow::{bail, Context};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

use super::portal::{self, PTT_ID};
use super::{shell_line, Ctx};
use crate::linux::APP_ID;
use crate::trigger::Trigger;
use crate::HotkeyState;

/// how our own binds are told from the user's
const MARK: &str = "Talk to Vynkor (set in Vynkor)";

pub(super) async fn run(trigger: &Trigger, ctx: &Ctx, changed: &mut watch::Receiver<String>) {
    if portal::available().await {
        // the portal session reports the key, the bind below fires it
        let action = Action::Global(format!("{APP_ID}:{PTT_ID}"));
        tokio::select! {
            () = portal::keep_session(PTT_ID, trigger, ctx, None) => {}
            () = keep_bound(trigger, ctx, &action) => {}
            _ = changed.changed() => {}
        }
    } else {
        let action = Action::Exec(shell_line(&ctx.toggle));
        tokio::select! {
            () = keep_bound(trigger, ctx, &action) => {}
            _ = changed.changed() => {}
            _ = ctx.tx.closed() => {}
        }
    }
    if let Err(e) = unbind_ours().await {
        tracing::warn!(error = %format!("{e:#}"), "the old key stays bound until Hyprland reloads");
    }
}

enum Action {
    Global(String),
    /// no portal: a command, on the press only
    Exec(String),
}

/// never returns
async fn keep_bound(trigger: &Trigger, ctx: &Ctx, action: &Action) {
    loop {
        // connected first, so a reload right after the bind is not missed
        let events = UnixStream::connect(socket(".socket2.sock")).await;
        match bind(trigger, action).await {
            Ok(Bound::Ours) => {
                let state = match action {
                    Action::Global(_) => HotkeyState::Active,
                    Action::Exec(_) => HotkeyState::TapOnly,
                };
                ctx.set(state, &trigger.to_string(), "");
            }
            Ok(Bound::InConfig) => ctx.set(HotkeyState::InConfig, &trigger.to_string(), ""),
            Ok(Bound::Taken(by)) => ctx.set(HotkeyState::Taken, "", &by),
            Err(e) => ctx.set(HotkeyState::Failed, "", &format!("{e:#}")),
        }
        if let Ok(events) = events {
            let mut lines = BufReader::new(events).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if l.starts_with("configreloaded>>") {
                    break;
                }
            }
        }
        // the reload is over; or the socket is gone and must not be hammered
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

#[derive(Debug, PartialEq)]
enum Bound {
    Ours,
    /// the user's config has this key on a global shortcut: that is the way the
    /// guide used to describe, and a second bind would fire twice
    InConfig,
    Taken(String),
}

#[derive(Debug, Clone, serde::Deserialize)]
struct Bind {
    modmask: u64,
    #[serde(default)]
    submap: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    dispatcher: String,
}

/// who holds the key now, our own binds aside
fn holder(binds: &[Bind], t: &Trigger) -> Option<Bound> {
    let same = |b: &&Bind| {
        b.modmask == t.modmask()
            && b.submap.is_empty()
            && b.description != MARK
            && b.key.eq_ignore_ascii_case(&t.keysym())
    };
    let b = binds.iter().find(same)?;
    // `global`, or `HL.Dispatcher(global)` with a Lua config
    Some(if b.dispatcher.contains("global") {
        Bound::InConfig
    } else if b.description.is_empty() {
        Bound::Taken(b.dispatcher.clone())
    } else {
        Bound::Taken(b.description.clone())
    })
}

async fn bind(trigger: &Trigger, action: &Action) -> anyhow::Result<Bound> {
    unbind_ours().await?;
    if let Some(held) = holder(&binds().await?, trigger) {
        return Ok(held);
    }
    let command = match (lua().await, action) {
        (true, Action::Global(name)) => format!(
            "eval hl.bind({}, hl.dsp.global({}), {{ description = {} }})",
            lua_str(&trigger.hypr_lua()),
            lua_str(name),
            lua_str(MARK)
        ),
        (true, Action::Exec(cmd)) => format!(
            "eval hl.bind({}, hl.dsp.exec_cmd({}), {{ description = {} }})",
            lua_str(&trigger.hypr_lua()),
            lua_str(cmd),
            lua_str(MARK)
        ),
        (false, Action::Global(name)) => {
            format!(
                "keyword bindd {}, {MARK}, global, {name}",
                trigger.hypr_conf()
            )
        }
        (false, Action::Exec(cmd)) => {
            format!("keyword bindd {}, {MARK}, exec, {cmd}", trigger.hypr_conf())
        }
    };
    command_ok(&command).await?;
    Ok(Bound::Ours)
}

/// also those a crashed run left behind
async fn unbind_ours() -> anyhow::Result<()> {
    let ours: Vec<Bind> = binds()
        .await?
        .into_iter()
        .filter(|b| b.description == MARK)
        .collect();
    if ours.is_empty() {
        return Ok(());
    }
    let lua = lua().await;
    for b in ours {
        let names: Vec<&str> = [(64, "SUPER"), (4, "CTRL"), (8, "ALT"), (1, "SHIFT")]
            .into_iter()
            .filter(|(bit, _)| b.modmask & bit != 0)
            .map(|(_, n)| n)
            .collect();
        let command = if lua {
            let keys: Vec<&str> = names.into_iter().chain([b.key.as_str()]).collect();
            format!("eval hl.unbind({})", lua_str(&keys.join(" + ")))
        } else {
            format!("keyword unbind {}, {}", names.join(" "), b.key)
        };
        command_ok(&command).await?;
    }
    Ok(())
}

fn lua_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', r"\\").replace('"', "\\\""))
}

/// the config is Lua; versions that cannot say so only know the old syntax
async fn lua() -> bool {
    let status = request("j/status").await.unwrap_or_default();
    serde_json::from_str::<serde_json::Value>(&status).is_ok_and(|v| v["configProvider"] == "lua")
}

async fn binds() -> anyhow::Result<Vec<Bind>> {
    serde_json::from_str(&request("j/binds").await?).context("reading Hyprland's binds")
}

async fn command_ok(command: &str) -> anyhow::Result<()> {
    let reply = request(command).await?;
    if reply.trim() != "ok" {
        bail!("Hyprland: {}", reply.trim());
    }
    Ok(())
}

fn socket(name: &str) -> PathBuf {
    let var = |k| std::env::var_os(k).unwrap_or_default();
    PathBuf::from(var("XDG_RUNTIME_DIR"))
        .join("hypr")
        .join(var("HYPRLAND_INSTANCE_SIGNATURE"))
        .join(name)
}

async fn request(command: &str) -> anyhow::Result<String> {
    let exchange = async {
        let mut s = UnixStream::connect(socket(".socket.sock")).await?;
        s.write_all(command.as_bytes()).await?;
        let mut reply = String::new();
        s.read_to_string(&mut reply).await?;
        std::io::Result::Ok(reply)
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), exchange)
        .await
        .context("Hyprland does not answer")?
        .context("talking to Hyprland")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(modmask: u64, key: &str, dispatcher: &str, description: &str) -> Bind {
        Bind {
            modmask,
            submap: String::new(),
            key: key.into(),
            description: description.into(),
            dispatcher: dispatcher.into(),
        }
    }

    #[test]
    fn a_key_in_the_users_config_is_left_alone() {
        let t = Trigger::parse("CTRL+SUPER+space").unwrap();
        let other = b(64, "SPACE", "exec", "");
        assert_eq!(holder(std::slice::from_ref(&other), &t), None);
        let lua = b(68, "space", "HL.Dispatcher(global)", "");
        assert_eq!(holder(&[other, lua], &t), Some(Bound::InConfig));
        let menu = b(68, "SPACE", "exec", "App menu");
        assert_eq!(holder(&[menu], &t), Some(Bound::Taken("App menu".into())));
        // our own is no obstacle, nor is a bind in a submap
        assert_eq!(holder(&[b(68, "space", "global", MARK)], &t), None);
        let mut sub = b(68, "space", "exec", "");
        sub.submap = "resize".into();
        assert_eq!(holder(&[sub], &t), None);
    }

    #[test]
    fn lua_strings_cannot_break_out() {
        assert_eq!(lua_str(r#"a"b\"#), r#""a\"b\\""#);
    }
}
