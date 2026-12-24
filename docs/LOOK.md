# Look

`~/.config/vynkor/look.json` changes how vynkor-desktop is laid out: text size, spacing,
corner radii, the navigation, the home screen and the voice orb. Colors stay in
[`theme.json`](THEME.md). The file is watched: changes show up immediately, no restart.
`$VYNKOR_LOOK_FILE` overrides the location.

## look.json

```json
{
  "preset": "berry",
  "text_scale": 1.0,
  "density": "normal",
  "radius": 1.0,
  "nav": "auto",
  "home": {
    "layout": "split",
    "today": "right",
    "cards": ["suggest", "reply", "last_chat", "link"]
  },
  "orb": "cookie",
  "animations": true,
  "sounds": true
}
```

All keys are optional; missing keys come from the preset.

| Key | Values | What it changes |
|---|---|---|
| `preset` | `berry`, `night` | a ready-made look; the other keys apply on top of it |
| `text_scale` | 0.85–1.3 | every text size |
| `density` | `compact`, `normal`, `comfy` | spacing and row heights (×0.8 / 1 / 1.2) |
| `radius` | 0.5–1.5 | every corner radius |
| `nav` | `auto`, `drawer`, `rail`, `dock` | side drawer, icon rail or a floating dock at the bottom; `auto` is a drawer on wide windows and a rail on narrow ones |
| `home.layout` | `split`, `center` | orb on the left with the «Today» column, or orb in the middle |
| `home.today` | `right`, `left`, `hidden` | where the «Today» column goes |
| `home.cards` | list of `suggest`, `reply`, `last_chat`, `link`, `block:<id>` | which «Today» cards show, in order; `block:<id>` is a free block ([BLOCKS.md](BLOCKS.md)) |
| `orb` | `cookie`, `sphere` | the scalloped orb with a mic button, or a glowing sphere with rings |
| `animations` | `true`, `false` | motion: screens and dialogs rise into place, new chat messages slide in, the navigation pill slides, the thinking dots pulse, the orb breathes |
| `sounds` | `true`, `false` | short sounds: listening starts and stops, a message sent, an answer, an error, a device paired or a plugin installed |

Presets:

- `berry` (default): `auto` navigation, split home, cookie orb, the built-in «Berry» colors.
- `night`: dock, centered home without the «Today» column, sphere orb, dark indigo colors.
  Its colors apply only when `theme.json` sets none (no seed, no tokens); with
  `"mode": "light"` in `theme.json` it shows a light indigo scheme.

Values out of range are clamped; unknown keys, unknown cards and values of the wrong type are
skipped with a warning in the log, the rest of the file still applies. A file that is not a
JSON object is skipped; while the app runs, the previous look stays.

## Commands

```
vynkor-desktop look set text_scale 1.15     # one key, validated before writing
vynkor-desktop look set home.today left
vynkor-desktop look set home.cards reply,last_chat
vynkor-desktop look preset night            # the file becomes just this preset
vynkor-desktop look show                    # every resolved key
vynkor-desktop look reset                   # remove look.json
vynkor-desktop look history                 # the assistant's changes, newest first
vynkor-desktop look undo                    # undo the assistant's last change
```

## In the app

Settings → Appearance and → Home edit this file: the ready-made looks («Berry», «Night»), text size, spacing
and corners, the navigation, the home layout, animations and sounds. Its Theme block (light, dark or
system, and the accent) writes [`theme.json`](THEME.md). Changing one control keeps the rest of the file, hand-edited keys too;
picking a ready-made look replaces the file with that look. «Reset the appearance» removes it and `theme.json`.

## The assistant

The app registers as the `desktop` plugin and declares three actions the agent can call:

| Action | Params | Does |
|---|---|---|
| `look_get` | none | the resolved look plus `mode` and `accent` |
| `look_change` | `summary` (required), any of `preset`, `set` (key → value), `mode`, `accent` | checks everything, then writes `look.json` / `theme.json` |
| `look_undo` | none | puts back the files as they were before the last change |

Example `look_change`:

```json
{"summary": "Bigger text, dock", "set": {"text_scale": 1.2, "nav": "dock"}, "mode": "dark"}
```

- A bad key or value fails the whole call; nothing is written.
- Each change is stored with the files as they were before it, in `look-history.json` beside
  `look.json` (20 newest).
- The window shows «Look changed: <summary>» with **Undo** for 8 seconds. Settings → Appearance →
  «Changes by the assistant» lists the last 8; undoing an older one also undoes the newer ones.
- The agent only sees actions on its allowlist: add `look_get,look_change,look_undo` to
  `AGENT_PLUGIN_ALLOWED_ACTIONS` in the agent's config.
- Changes made in Settings or with `look set` are not in the history.
- Free blocks, pieces of interface the assistant writes for «Today», have their own actions:
  see [BLOCKS.md](BLOCKS.md). Their changes share this history and «Undo».

## Errors

Screens show a failure as a card: what happened, what to do, and the raw text under
«Details». `humanize_error` (`crates/app-ui/src/humanize.rs`) sorts the raw text into a few
known cases — the app is not running, the core is down, not allowed, no connection — and
keeps a plain sentence from the core as it is. Anything else gets a general line with the
raw text under «Details».

## Motion and sound

Motion is short (about 200 ms) and only answers something: a screen or dialog opening, a
new message, the selection moving. With `"animations": false` everything appears at once.

Sounds are made in the app (no sound files), quiet next to speech, and play only on events:
the assistant starts or stops listening, a message goes out, an answer or an error comes
back, a device pairs, a plugin installs. The speaker opens on the first sound and closes after
a few quiet seconds.
