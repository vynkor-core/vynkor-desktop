//! Material 3 tokens and their generation from a seed color.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use material_colors::color::Rgb as McRgb;
use material_colors::hct::Hct;
use material_colors::scheme::variant::SchemeTonalSpot;
use material_colors::scheme::Scheme as McScheme;

/// the seed used when nothing else says otherwise («Berry»); the built-in scheme is
/// this seed's scheme with the hand-tuned values of `builtin_scheme` on top
pub const BUILTIN_SEED: Rgb = Rgb(0x8A, 0x4A, 0x68);

/// token names, camelCase as in Material 3
pub const TOKENS: [&str; 27] = [
    "primary",
    "onPrimary",
    "primaryContainer",
    "onPrimaryContainer",
    "secondary",
    "onSecondary",
    "secondaryContainer",
    "onSecondaryContainer",
    "tertiary",
    "onTertiary",
    "tertiaryContainer",
    "onTertiaryContainer",
    "error",
    "onError",
    "surface",
    "onSurface",
    "surfaceVariant",
    "onSurfaceVariant",
    "surfaceContainerLowest",
    "surfaceContainerLow",
    "surfaceContainer",
    "surfaceContainerHigh",
    "surfaceContainerHighest",
    "outline",
    "outlineVariant",
    "background",
    "onBackground",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
}

impl FromStr for Rgb {
    type Err = String;

    /// exactly `#RRGGBB`
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("'{s}' is not a color, expected #RRGGBB");
        let hex = s.strip_prefix('#').ok_or_else(bad)?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let p = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
        Ok(Rgb(p(0)?, p(2)?, p(4)?))
    }
}

/// one color scheme (light or dark): token name to color
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scheme {
    pub tokens: BTreeMap<&'static str, Rgb>,
}

impl Scheme {
    pub fn get(&self, token: &str) -> Option<Rgb> {
        self.tokens.get(token).copied()
    }
}

/// canonical `&'static str` for a token name, `None` when unknown
pub fn token_name(name: &str) -> Option<&'static str> {
    TOKENS.iter().copied().find(|t| *t == name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// `theme.json` (its seed or its tokens)
    File,
    /// the system accent through the desktop portal
    Portal,
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub light: Scheme,
    pub dark: Scheme,
    /// which of the two schemes to show now
    pub dark_active: bool,
    /// what `theme.json` says about light and dark (`System` without a file)
    pub mode: crate::source::Mode,
    pub origin: Origin,
}

impl Palette {
    pub fn active(&self) -> &Scheme {
        if self.dark_active {
            &self.dark
        } else {
            &self.light
        }
    }
}

fn mc(c: McRgb) -> Rgb {
    Rgb(c.red, c.green, c.blue)
}

/// Material 3 scheme (TonalSpot) from a seed color
pub fn scheme_from_seed(seed: Rgb, dark: bool) -> Scheme {
    let hct = Hct::new(McRgb::new(seed.0, seed.1, seed.2));
    let s: McScheme = SchemeTonalSpot::new(hct, dark, None).scheme.into();
    let pairs = [
        ("primary", s.primary),
        ("onPrimary", s.on_primary),
        ("primaryContainer", s.primary_container),
        ("onPrimaryContainer", s.on_primary_container),
        ("secondary", s.secondary),
        ("onSecondary", s.on_secondary),
        ("secondaryContainer", s.secondary_container),
        ("onSecondaryContainer", s.on_secondary_container),
        ("tertiary", s.tertiary),
        ("onTertiary", s.on_tertiary),
        ("tertiaryContainer", s.tertiary_container),
        ("onTertiaryContainer", s.on_tertiary_container),
        ("error", s.error),
        ("onError", s.on_error),
        ("surface", s.surface),
        ("onSurface", s.on_surface),
        ("surfaceVariant", s.surface_variant),
        ("onSurfaceVariant", s.on_surface_variant),
        ("surfaceContainerLowest", s.surface_container_lowest),
        ("surfaceContainerLow", s.surface_container_low),
        ("surfaceContainer", s.surface_container),
        ("surfaceContainerHigh", s.surface_container_high),
        ("surfaceContainerHighest", s.surface_container_highest),
        ("outline", s.outline),
        ("outlineVariant", s.outline_variant),
        ("background", s.background),
        ("onBackground", s.on_background),
    ];
    Scheme {
        tokens: pairs.into_iter().map(|(k, v)| (k, mc(v))).collect(),
    }
}

/// hand-tuned «Berry» values: (token, light, dark)
const BERRY: [(&str, u32, u32); 21] = [
    ("primary", 0x8A4A68, 0xFFB0CF),
    ("onPrimary", 0xFFFFFF, 0x541D3B),
    ("primaryContainer", 0xFADCE9, 0x6F3352),
    ("onPrimaryContainer", 0x390725, 0xFADCE9),
    ("secondary", 0x715764, 0xDFBDCC),
    ("secondaryContainer", 0xF5DFE9, 0x503844),
    ("onSecondaryContainer", 0x29151F, 0xF5DFE9),
    ("tertiary", 0x7F553A, 0xF2BB9A),
    ("tertiaryContainer", 0xFFE1D1, 0x613E2E),
    ("onTertiaryContainer", 0x311302, 0xFFE1D1),
    ("surface", 0xFFFCFD, 0x1B181A),
    ("onSurface", 0x261F23, 0xF3ECEF),
    ("surfaceContainerLowest", 0xFFFFFF, 0x151315),
    ("surfaceContainerLow", 0xF8F3F5, 0x252124),
    ("surfaceContainer", 0xF2ECEF, 0x151315),
    ("surfaceContainerHigh", 0xF0E7EB, 0x312A2E),
    ("surfaceContainerHighest", 0xE9DFE4, 0x3B3237),
    ("onSurfaceVariant", 0x574B51, 0xD9CBD1),
    ("outlineVariant", 0xD9CBD1, 0x574B51),
    ("background", 0xFFFCFD, 0x1B181A),
    ("onBackground", 0x261F23, 0xF3ECEF),
];

fn hex(v: u32) -> Rgb {
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// the built-in «Berry» scheme: generated from `BUILTIN_SEED`, then the tuned values
pub fn builtin_scheme(dark: bool) -> Scheme {
    let mut s = scheme_from_seed(BUILTIN_SEED, dark);
    for (name, light, dk) in BERRY {
        if let Some(t) = token_name(name) {
            s.tokens.insert(t, hex(if dark { dk } else { light }));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_scheme_has_all_27_tokens() {
        for dark in [false, true] {
            let s = scheme_from_seed(BUILTIN_SEED, dark);
            assert_eq!(s.tokens.len(), 27);
            assert!(TOKENS.iter().all(|t| s.get(t).is_some()));
        }
    }

    #[test]
    fn builtin_is_berry() {
        let l = builtin_scheme(false);
        let d = builtin_scheme(true);
        assert_eq!(l.get("primary"), Some(Rgb(0x8A, 0x4A, 0x68)));
        assert_eq!(l.get("tertiaryContainer"), Some(Rgb(0xFF, 0xE1, 0xD1)));
        assert_eq!(l.get("surfaceContainerLow"), Some(Rgb(0xF8, 0xF3, 0xF5)));
        assert_eq!(d.get("primary"), Some(Rgb(0xFF, 0xB0, 0xCF)));
        assert_eq!(d.get("surface"), Some(Rgb(0x1B, 0x18, 0x1A)));
        assert_eq!(
            d.get("surfaceContainerHighest"),
            Some(Rgb(0x3B, 0x32, 0x37))
        );
        assert_eq!(l.tokens.len(), 27);
        assert_eq!(d.tokens.len(), 27);
    }
}
