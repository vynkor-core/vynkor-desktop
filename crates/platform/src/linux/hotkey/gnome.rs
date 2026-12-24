//! GNOME before 48 has no GlobalShortcuts portal. What it does have is «custom
//! shortcuts», the list in Settings, Keyboard: a key and a command. The command
//! runs on the press only, so this shortcut starts and stops instead of being held.

use anyhow::{bail, Context};
use tokio::process::Command;
use tokio::sync::watch;

use super::{shell_line, Ctx};
use crate::trigger::Trigger;
use crate::HotkeyState;

const LIST: &str = "org.gnome.settings-daemon.plugins.media-keys";
const KEY: &str = "custom-keybindings";
const ENTRY: &str =
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/vynkor/";
const PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/vynkor/";

/// Ubuntu's session is `ubuntu:GNOME`
pub(super) fn is_gnome(desktop: Option<&str>) -> bool {
    desktop.is_some_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("gnome")))
}

pub(super) async fn run(trigger: &Trigger, ctx: &Ctx, changed: &mut watch::Receiver<String>) {
    match write(trigger, &shell_line(&ctx.toggle)).await {
        Ok(()) => ctx.set(HotkeyState::TapOnly, &trigger.to_string(), ""),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "no custom shortcut in GNOME's settings");
            ctx.manual();
        }
    }
    tokio::select! {
        _ = changed.changed() => {}
        _ = ctx.tx.closed() => {}
    }
}

/// takes our entry out again: the shortcut was turned off, or the portal has it now
pub(super) async fn remove() {
    let Ok(list) = gsettings(&["get", LIST, KEY]).await else {
        return;
    };
    if let Some(next) = without(&list) {
        let _ = gsettings(&["set", LIST, KEY, &next]).await;
        let _ = gsettings(&["reset-recursively", ENTRY]).await;
    }
}

async fn write(trigger: &Trigger, command: &str) -> anyhow::Result<()> {
    let list = gsettings(&["get", LIST, KEY]).await?;
    for (key, value) in [
        ("name", "Talk to Vynkor"),
        ("command", command),
        ("binding", &trigger.gtk()),
    ] {
        gsettings(&["set", ENTRY, key, &quoted(value)]).await?;
    }
    // listed last, so GNOME never reads half an entry
    if let Some(next) = with(&list) {
        gsettings(&["set", LIST, KEY, &next]).await?;
    }
    Ok(())
}

async fn gsettings(args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("gsettings")
        .args(args)
        .output()
        .await
        .context("running gsettings")?;
    if !out.status.success() {
        bail!(
            "gsettings {}: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// a GVariant string
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\\', r"\\").replace('\'', r"\'"))
}

/// the paths in `@as []` or `['/a/', '/b/']`
fn paths(list: &str) -> Vec<&str> {
    list.split('\'').skip(1).step_by(2).collect()
}

fn printed(paths: &[&str]) -> String {
    let all: Vec<String> = paths.iter().map(|p| format!("'{p}'")).collect();
    format!("[{}]", all.join(", "))
}

/// None: it is there already
fn with(list: &str) -> Option<String> {
    let mut p = paths(list);
    if p.contains(&PATH) {
        return None;
    }
    p.push(PATH);
    Some(printed(&p))
}

/// None: it is not there
fn without(list: &str) -> Option<String> {
    let mut p = paths(list);
    let before = p.len();
    p.retain(|x| *x != PATH);
    (p.len() < before).then(|| printed(&p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_shortcuts_in_the_list_stay() {
        assert_eq!(with("@as []").unwrap(), format!("['{PATH}']"));
        let mine = "['/a/custom0/', '/a/custom1/']";
        let both = with(mine).unwrap();
        assert_eq!(both, format!("['/a/custom0/', '/a/custom1/', '{PATH}']"));
        assert_eq!(with(&both), None);
        assert_eq!(without(&both).unwrap(), mine);
        assert_eq!(without(mine), None);
        assert_eq!(without(&format!("['{PATH}']")).unwrap(), "[]");
    }

    #[test]
    fn gnome_is_recognised() {
        for yes in ["GNOME", "ubuntu:GNOME", "GNOME-Classic:GNOME"] {
            assert!(is_gnome(Some(yes)), "{yes}");
        }
        assert!(!is_gnome(Some("KDE")));
        assert!(!is_gnome(None));
    }

    #[test]
    fn values_are_quoted_for_gsettings() {
        assert_eq!(quoted(r"'/a b/x' ctl"), r"'\'/a b/x\' ctl'");
    }
}
