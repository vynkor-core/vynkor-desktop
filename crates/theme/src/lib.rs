//! Material 3 theme for vynkor-desktop: palette from `theme.json`, a seed, the
//! desktop portal or the built-in seed; no UI dependencies.

pub mod grid;
pub mod look;
pub mod look_change;
pub mod look_edit;
pub mod palette;
pub mod source;

pub use look::{
    config_look_path, parse_look, read_look, valid_block_id, Card, Density, HomeLayout, Look,
    LookFile, LookState, Nav, Orb, Preset, TodaySide,
};
pub use palette::{
    builtin_scheme, scheme_from_seed, Origin, Palette, Rgb, Scheme, BUILTIN_SEED, TOKENS,
};
pub use source::{
    config_theme_path, parse_theme, read_theme, resolve, resolve_state, FileState, Mode, NoSystem,
    SystemAppearance, ThemeFile,
};

pub mod watch;
pub use watch::{watch, watch_look};

#[cfg(all(feature = "portal", target_os = "linux"))]
pub mod portal;
#[cfg(all(feature = "portal", target_os = "linux"))]
pub use portal::PortalAppearance;

#[cfg(target_os = "macos")]
mod macos;

/// The native OS appearance source, with a no-system fallback.
pub async fn system_appearance() -> std::sync::Arc<dyn SystemAppearance> {
    #[cfg(target_os = "macos")]
    return macos::MacAppearance::start().await;
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(all(feature = "portal", target_os = "linux"))]
        if let Ok(Some(portal)) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            PortalAppearance::connect(),
        )
        .await
        {
            return portal;
        }
        std::sync::Arc::new(NoSystem)
    }
}
