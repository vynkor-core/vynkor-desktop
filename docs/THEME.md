# Theme

vynkor-desktop uses a Material 3 palette (light and dark). The first available source wins:

1. `~/.config/vynkor/theme.json` (the file below)
2. a seed set with `vynkor-desktop theme set --seed '#RRGGBB'` (this writes `theme.json`)
3. the system accent color (`org.freedesktop.appearance` `accent-color` portal setting)
4. the built-in «Berry» palette (seed `#8A4A68` with hand-tuned light and dark values)

Light or dark follows the portal `color-scheme` setting unless `theme.json` sets `mode`.
The file is watched: changes show up immediately, no restart.

Settings → Appearance → Theme sets the mode and the seed from the app (it writes `theme.json` the
same way). The «Night» look brings its own dark palette, used only while `theme.json` does
not set colors.

## Commands

```
vynkor-desktop theme set --seed '#RRGGBB'   # palette generated from one color
vynkor-desktop theme set --file palette.json # use a palette file (validated first)
vynkor-desktop theme set --reset             # remove theme.json
vynkor-desktop theme show                    # origin and main tokens
```

`$VYNKOR_THEME_FILE` overrides the file location (testing, unusual setups).

Sizes, navigation and layout are in [`look.json`](LOOK.md).

## theme.json

```json
{
  "mode": "system",
  "seed": "#6750A4",
  "light": { "primary": "#6750A4", "onPrimary": "#FFFFFF" },
  "dark":  { "primary": "#D0BCFF", "onPrimary": "#381E72" }
}
```

All keys are optional. `mode` is `light`, `dark` or `system`. Colors are `#RRGGBB`.
Tokens missing from `light`/`dark` are generated from `seed` (or from the system accent,
or the built-in seed). Unknown tokens and keys are ignored with a warning. A file that is
not valid JSON (or has a bad color) is skipped; while the app runs, the previous palette stays.

Tokens: `primary`, `onPrimary`, `primaryContainer`, `onPrimaryContainer`, `secondary`,
`onSecondary`, `secondaryContainer`, `onSecondaryContainer`, `tertiary`, `onTertiary`,
`tertiaryContainer`, `onTertiaryContainer`, `error`, `onError`, `surface`, `onSurface`,
`surfaceVariant`, `onSurfaceVariant`, `surfaceContainerLowest`, `surfaceContainerLow`,
`surfaceContainer`, `surfaceContainerHigh`, `surfaceContainerHighest`, `outline`,
`outlineVariant`, `background`, `onBackground`.

A file written for an older version without the five `tertiaryContainer`/`surfaceContainer*`
tokens still works: the missing ones are generated from the seed.

## matugen

`~/.config/matugen/config.toml`:

```toml
[templates.vynkor]
input_path = "~/.config/matugen/templates/vynkor.json"
output_path = "~/.config/vynkor/theme.json"
```

`~/.config/matugen/templates/vynkor.json`:

```json
{
  "mode": "{{mode}}",
  "light": {
    "primary": "{{colors.primary.light.hex}}",
    "onPrimary": "{{colors.on_primary.light.hex}}",
    "primaryContainer": "{{colors.primary_container.light.hex}}",
    "onPrimaryContainer": "{{colors.on_primary_container.light.hex}}",
    "secondary": "{{colors.secondary.light.hex}}",
    "onSecondary": "{{colors.on_secondary.light.hex}}",
    "secondaryContainer": "{{colors.secondary_container.light.hex}}",
    "onSecondaryContainer": "{{colors.on_secondary_container.light.hex}}",
    "tertiary": "{{colors.tertiary.light.hex}}",
    "onTertiary": "{{colors.on_tertiary.light.hex}}",
    "tertiaryContainer": "{{colors.tertiary_container.light.hex}}",
    "onTertiaryContainer": "{{colors.on_tertiary_container.light.hex}}",
    "error": "{{colors.error.light.hex}}",
    "onError": "{{colors.on_error.light.hex}}",
    "surface": "{{colors.surface.light.hex}}",
    "onSurface": "{{colors.on_surface.light.hex}}",
    "surfaceVariant": "{{colors.surface_variant.light.hex}}",
    "onSurfaceVariant": "{{colors.on_surface_variant.light.hex}}",
    "surfaceContainerLowest": "{{colors.surface_container_lowest.light.hex}}",
    "surfaceContainerLow": "{{colors.surface_container_low.light.hex}}",
    "surfaceContainer": "{{colors.surface_container.light.hex}}",
    "surfaceContainerHigh": "{{colors.surface_container_high.light.hex}}",
    "surfaceContainerHighest": "{{colors.surface_container_highest.light.hex}}",
    "outline": "{{colors.outline.light.hex}}",
    "outlineVariant": "{{colors.outline_variant.light.hex}}",
    "background": "{{colors.background.light.hex}}",
    "onBackground": "{{colors.on_background.light.hex}}"
  },
  "dark": {
    "primary": "{{colors.primary.dark.hex}}",
    "onPrimary": "{{colors.on_primary.dark.hex}}",
    "primaryContainer": "{{colors.primary_container.dark.hex}}",
    "onPrimaryContainer": "{{colors.on_primary_container.dark.hex}}",
    "secondary": "{{colors.secondary.dark.hex}}",
    "onSecondary": "{{colors.on_secondary.dark.hex}}",
    "secondaryContainer": "{{colors.secondary_container.dark.hex}}",
    "onSecondaryContainer": "{{colors.on_secondary_container.dark.hex}}",
    "tertiary": "{{colors.tertiary.dark.hex}}",
    "onTertiary": "{{colors.on_tertiary.dark.hex}}",
    "tertiaryContainer": "{{colors.tertiary_container.dark.hex}}",
    "onTertiaryContainer": "{{colors.on_tertiary_container.dark.hex}}",
    "error": "{{colors.error.dark.hex}}",
    "onError": "{{colors.on_error.dark.hex}}",
    "surface": "{{colors.surface.dark.hex}}",
    "onSurface": "{{colors.on_surface.dark.hex}}",
    "surfaceVariant": "{{colors.surface_variant.dark.hex}}",
    "onSurfaceVariant": "{{colors.on_surface_variant.dark.hex}}",
    "surfaceContainerLowest": "{{colors.surface_container_lowest.dark.hex}}",
    "surfaceContainerLow": "{{colors.surface_container_low.dark.hex}}",
    "surfaceContainer": "{{colors.surface_container.dark.hex}}",
    "surfaceContainerHigh": "{{colors.surface_container_high.dark.hex}}",
    "surfaceContainerHighest": "{{colors.surface_container_highest.dark.hex}}",
    "outline": "{{colors.outline.dark.hex}}",
    "outlineVariant": "{{colors.outline_variant.dark.hex}}",
    "background": "{{colors.background.dark.hex}}",
    "onBackground": "{{colors.on_background.dark.hex}}"
  }
}
```

If your matugen version has no `{{mode}}` variable, drop that line (light/dark then follows
the system).

## pywal

pywal gives one accent, so use it as a seed:

```
wal -i wall.jpg && vynkor-desktop theme set --seed "$(jq -r .colors.color4 ~/.cache/wal/colors.json)"
```
