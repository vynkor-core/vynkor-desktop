//! `look.json` to the Slint `Look` global, and the palette a preset brings (pure; the
//! setters live in main.rs).

use theme::{Density, Look, Mode, Origin, Palette, Preset, Rgb, Scheme};

/// the type scale at `text_scale` 1.0, px: display, title, heading, body, small, caption
const TYPE: [f32; 6] = [34.0, 24.0, 18.0, 15.0, 13.0, 12.5];
/// the grid unit and the list/nav row height at normal density, px
const PAD: f32 = 4.0;
const ROW: f32 = 52.0;
/// radii at `radius` 1.0, px: sheet, card, tile, chip
const RADII: [f32; 4] = [32.0, 24.0, 16.0, 20.0];
const ANIM_MS: i64 = 180;

/// what the Slint `Look` global gets: ready values, so screens never compute them
#[derive(Debug, Clone, PartialEq)]
pub struct LookValues {
    pub preset: String,
    pub text_scale: f32,
    pub density: String,
    pub radius: f32,
    pub text_display: f32,
    pub text_title: f32,
    pub text_heading: f32,
    pub text_body: f32,
    pub text_small: f32,
    pub text_caption: f32,
    pub pad: f32,
    pub row: f32,
    pub r_sheet: f32,
    pub r_card: f32,
    pub r_tile: f32,
    pub r_chip: f32,
    pub nav: String,
    pub home_layout: String,
    pub today: String,
    pub orb: String,
    pub cards: Vec<String>,
    /// `home.places` as JSON text
    pub places: String,
    pub anim_ms: i64,
    pub sounds: bool,
}

pub fn look_values(l: &Look) -> LookValues {
    let t = |i: usize| TYPE[i] * l.text_scale;
    let d = match l.density {
        Density::Compact => 0.8,
        Density::Normal => 1.0,
        Density::Comfy => 1.2,
    };
    let r = |i: usize| RADII[i] * l.radius;
    LookValues {
        preset: l.preset.as_str().into(),
        text_scale: l.text_scale,
        density: l.density.as_str().into(),
        radius: l.radius,
        text_display: t(0),
        text_title: t(1),
        text_heading: t(2),
        text_body: t(3),
        text_small: t(4),
        text_caption: t(5),
        pad: PAD * d,
        row: ROW * d,
        r_sheet: r(0),
        r_card: r(1),
        r_tile: r(2),
        r_chip: r(3),
        nav: l.nav.as_str().into(),
        home_layout: l.home_layout.as_str().into(),
        today: l.today.as_str().into(),
        orb: l.orb.as_str().into(),
        cards: l.cards.iter().map(|c| c.as_str().to_string()).collect(),
        places: theme::grid::to_json(&l.places).to_string(),
        anim_ms: if l.animations { ANIM_MS } else { 0 },
        sounds: l.sounds,
    }
}

/// «Night»'s seed: its light scheme is generated from it
const NIGHT_SEED: Rgb = Rgb(0x4A, 0x5A, 0xB0);
/// «Night»'s dark values (mockup B)
const NIGHT_DARK: [(&str, u32); 18] = [
    ("primary", 0xBAC3FF),
    ("onPrimary", 0x18287A),
    ("primaryContainer", 0x34429A),
    ("onPrimaryContainer", 0xDEE0FF),
    ("secondary", 0xC3C5DD),
    ("secondaryContainer", 0x434659),
    ("onSecondaryContainer", 0xDFE1F9),
    ("tertiary", 0xE6BAD7),
    ("tertiaryContainer", 0x5D3C55),
    ("onTertiaryContainer", 0xFFD7F1),
    ("surface", 0x121318),
    ("surfaceContainerLow", 0x1A1B21),
    ("surfaceContainer", 0x1F1F25),
    ("surfaceContainerHigh", 0x292A2F),
    ("surfaceContainerHighest", 0x34343A),
    ("onSurface", 0xE3E1E9),
    ("onSurfaceVariant", 0xC6C5D0),
    ("outlineVariant", 0x46464F),
];

fn night_dark() -> Scheme {
    let mut s = theme::scheme_from_seed(NIGHT_SEED, true);
    for (name, v) in NIGHT_DARK {
        if let Some(k) = theme::TOKENS.iter().copied().find(|t| *t == name) {
            s.tokens
                .insert(k, Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8));
        }
    }
    for (k, from) in [("background", "surface"), ("onBackground", "onSurface")] {
        if let Some(c) = s.get(from) {
            s.tokens.insert(k, c);
        }
    }
    s
}

/// the palette to show: a preset's own colors apply only when `theme.json` sets none.
/// «Night» is dark unless the file asks for light.
pub fn effective_palette(p: &Palette, l: &Look) -> Palette {
    if l.preset != Preset::Night || p.origin == Origin::File {
        return p.clone();
    }
    Palette {
        light: theme::scheme_from_seed(NIGHT_SEED, false),
        dark: night_dark(),
        dark_active: p.mode != Mode::Light,
        mode: p.mode,
        origin: p.origin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme::{Density, Look, NoSystem, Origin, Preset, Rgb};

    fn builtin() -> theme::Palette {
        theme::resolve(std::path::Path::new("/nonexistent/theme.json"), &NoSystem)
    }

    #[test]
    fn berry_values() {
        let v = look_values(&Look::default());
        assert_eq!(v.text_display, 34.0);
        assert_eq!(v.text_title, 24.0);
        assert_eq!(v.text_heading, 18.0);
        assert_eq!(v.text_body, 15.0);
        assert_eq!(v.text_small, 13.0);
        assert_eq!(v.text_caption, 12.5);
        assert_eq!(v.pad, 4.0);
        assert_eq!(v.row, 52.0);
        assert_eq!(
            (v.r_sheet, v.r_card, v.r_tile, v.r_chip),
            (32.0, 24.0, 16.0, 20.0)
        );
        assert_eq!(v.anim_ms, 180);
        assert_eq!(v.nav, "auto");
        assert_eq!((v.preset.as_str(), v.density.as_str()), ("berry", "normal"));
        assert_eq!(v.home_layout, "split");
        assert_eq!(v.today, "right");
        assert_eq!(v.orb, "cookie");
        assert_eq!(v.cards, vec!["suggest", "reply", "last_chat", "link"]);
    }

    #[test]
    fn scale_and_density() {
        let l = Look {
            text_scale: 1.2,
            density: Density::Comfy,
            radius: 0.5,
            ..Look::default()
        };
        let v = look_values(&l);
        assert!((v.text_body - 18.0).abs() < 1e-4);
        assert!((v.pad - 4.8).abs() < 1e-4);
        assert!((v.row - 62.4).abs() < 1e-4);
        assert_eq!(v.r_sheet, 16.0);
        let v = look_values(&Look {
            density: Density::Compact,
            ..Look::default()
        });
        assert!((v.pad - 3.2).abs() < 1e-4);
    }

    #[test]
    fn animations_off_is_zero() {
        let v = look_values(&Look {
            animations: false,
            ..Look::default()
        });
        assert_eq!(v.anim_ms, 0);
        assert!(look_values(&Look::default()).sounds);
        let v = look_values(&Look {
            sounds: false,
            ..Look::default()
        });
        assert!(!v.sounds);
    }

    #[test]
    fn berry_keeps_palette() {
        let p = builtin();
        assert_eq!(effective_palette(&p, &Look::default()), p);
    }

    #[test]
    fn night_preset_paints_indigo_dark() {
        let p = effective_palette(&builtin(), &Look::preset(Preset::Night));
        assert!(p.dark_active);
        assert_eq!(p.dark.get("primary"), Some(Rgb(0xBA, 0xC3, 0xFF)));
        assert_eq!(p.dark.get("surface"), Some(Rgb(0x12, 0x13, 0x18)));
        assert_eq!(p.dark.tokens.len(), 27);
        assert_eq!(p.light.tokens.len(), 27);
    }

    #[test]
    fn night_respects_light_mode_from_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("theme.json");
        std::fs::write(&f, r#"{"mode":"light"}"#).unwrap();
        let p = theme::resolve(&f, &NoSystem);
        let p = effective_palette(&p, &Look::preset(Preset::Night));
        assert!(!p.dark_active);
    }

    #[test]
    fn night_preset_keeps_user_palette() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("theme.json");
        std::fs::write(&f, r##"{"seed":"#FF0000"}"##).unwrap();
        let p = theme::resolve(&f, &NoSystem);
        assert_eq!(p.origin, Origin::File);
        assert_eq!(effective_palette(&p, &Look::preset(Preset::Night)), p);
    }
}
