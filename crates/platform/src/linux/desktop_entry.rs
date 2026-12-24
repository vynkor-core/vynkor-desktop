//! the app's menu entry: `<APP_ID>.desktop` + icon in $XDG_DATA_HOME, so a
//! build that was not installed from a package still shows up in the app
//! menu (and the GlobalShortcuts portal can resolve the app id). A package
//! (deb) ships its own entry; then ours steps aside.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use tracing::info;

use super::APP_ID;

/// the icon, also installed by the packages (packaging/)
pub const ICON_SVG: &str = include_str!("../../../../packaging/io.github.vynkor_core.Vynkor.svg");

/// marks an entry this module wrote; a hand-edited one keeps no marker
const MARK: &str = "X-Vynkor-Generated=true";

/// write or refresh the user entry and icon; remove ours when a package
/// installed one (a user entry would hide it)
pub fn ensure_desktop_entry() -> anyhow::Result<()> {
    let data = data_home()?;
    let path = data.join("applications").join(format!("{APP_ID}.desktop"));
    let current = std::fs::read_to_string(&path).ok();
    if packaged_entry_exists(&data_dirs()) {
        if current.as_deref().is_some_and(is_ours) {
            std::fs::remove_file(&path)?;
            info!(path = %path.display(), "removed the user menu entry: a package installed one");
        }
        return Ok(());
    }
    let want = desktop_entry(&launcher_exe()?);
    match current {
        Some(cur) if cur == want || !is_ours(&cur) => {}
        _ => {
            std::fs::create_dir_all(path.parent().expect("has a parent"))?;
            std::fs::write(&path, &want).with_context(|| format!("writing {}", path.display()))?;
            info!(path = %path.display(), "menu entry written");
        }
    }
    let icon = data
        .join("icons/hicolor/scalable/apps")
        .join(format!("{APP_ID}.svg"));
    if std::fs::read_to_string(&icon).ok().as_deref() != Some(ICON_SVG) {
        std::fs::create_dir_all(icon.parent().expect("has a parent"))?;
        std::fs::write(&icon, ICON_SVG).with_context(|| format!("writing {}", icon.display()))?;
    }
    Ok(())
}

fn data_home() -> anyhow::Result<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))
        .ok_or_else(|| anyhow!("neither XDG_DATA_HOME nor HOME is set"))
}

fn data_dirs() -> Vec<PathBuf> {
    let v = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    v.split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

fn packaged_entry_exists(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| {
        d.join("applications")
            .join(format!("{APP_ID}.desktop"))
            .is_file()
    })
}

/// an AppImage runs from a mount that is gone after exit: point at the
/// image itself
pub(super) fn launcher_exe() -> anyhow::Result<PathBuf> {
    if let Some(img) = std::env::var_os("APPIMAGE").map(PathBuf::from) {
        if img.is_file() {
            return Ok(img);
        }
    }
    Ok(std::env::current_exe()?)
}

/// ours: marked, or the hidden stub earlier versions wrote for the portal
fn is_ours(s: &str) -> bool {
    s.contains(MARK)
        || (s.starts_with("[Desktop Entry]\nType=Application\nName=Vynkor\nExec=")
            && s.contains("NoDisplay=true"))
}

pub fn desktop_entry(exe: &Path) -> String {
    // Exec quoting: " ` $ \ get a backslash inside double quotes, and the
    // string-value escaping doubles every backslash on top of that
    let mut quoted = String::from('"');
    for c in exe.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str(r"\\\\"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Vynkor\n\
         GenericName=Voice assistant\n\
         GenericName[ru]=Голосовой ассистент\n\
         Comment=Talk to your assistant and manage its plugins\n\
         Comment[ru]=Общайтесь с ассистентом и управляйте плагинами\n\
         Exec={quoted} open\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Utility;\n\
         Keywords=assistant;voice;ai;plugins;\n\
         StartupNotify=true\n\
         StartupWMClass=io.github.vynkor_core.Vynkor\n\
         {MARK}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_is_quoted_and_opens_the_window() {
        let e = desktop_entry(Path::new("/opt/my apps/v\\yn$1"));
        assert!(e.contains(r#"Exec="/opt/my apps/v\\\\yn\\$1" open"#), "{e}");
        assert!(!e.contains("NoDisplay"));
        assert!(is_ours(&e));
    }

    #[test]
    fn the_old_hidden_stub_is_ours_a_hand_edit_is_not() {
        let old = "[Desktop Entry]\nType=Application\nName=Vynkor\nExec=\"/x/vynkor-desktop\"\nNoDisplay=true\n";
        assert!(is_ours(old));
        assert!(!is_ours(
            "[Desktop Entry]\nType=Application\nName=My Vynkor\nExec=vynkor-desktop open\n"
        ));
    }

    #[test]
    fn a_packaged_entry_is_found_in_the_data_dirs() {
        let d = tempfile::tempdir().unwrap();
        assert!(!packaged_entry_exists(&[d.path().into()]));
        std::fs::create_dir_all(d.path().join("applications")).unwrap();
        std::fs::write(d.path().join(format!("applications/{APP_ID}.desktop")), "x").unwrap();
        assert!(packaged_entry_exists(&[
            PathBuf::from("/nonexistent"),
            d.path().into()
        ]));
    }

    #[test]
    fn the_icon_is_an_svg() {
        assert!(ICON_SVG.trim_start().starts_with("<svg"));
    }
}
