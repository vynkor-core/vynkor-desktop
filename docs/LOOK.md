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
| `home.layout` | `split`, `center`, `free` | orb on the left with the «Today» column, orb in the middle, or everything where you put it |
| `home.today` | `right`, `left`, `hidden` | where the «Today» column goes |
| `home.cards` | list of `suggest`, `reply`, `last_chat`, `link`, `block:<id>` | which «Today» cards show, in order; `block:<id>` is a widget ([BLOCKS.md](BLOCKS.md)) |
| `home.places` | name → `[x, y, w, h]` | who stands where when the layout is `free`, see below |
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

## The free home screen

The button beside the greeting starts moving things: drag one to move it, pull any side or
corner to resize it, then «Done». «Fill the gaps» lets everything grow into the room around it. «Cancel» or Escape leaves everything as it was, «Start over» goes back to
the two columns. Settings → Home → «Free» turns the layout on as well.

The screen is a grid of 12×12 cells. `home.places` says who stands where:

```json
{"home": {"layout": "free", "places": {
  "hello": [0, 0, 7, 2], "orb": [0, 2, 7, 10], "block:clock": [7, 0, 5, 2]
}}}
```

- Names: `hello` (the greeting and the status), `orb`, and the cards of `home.cards`; `link` has no
  place, the status says the same.
- Nothing stands on anything else. What is under a dragged or growing thing steps aside, smaller
  if need be, and comes back when the thing moves on. `look set` and the assistant get an error.
- At least 2×2 cells, the orb 3×4.
- No card is cut. The lines of the grid give way: a row whose card needs more takes it from rows
  with room to spare, as little as possible. When the rows have none, the neighbours step aside,
  and only when there is no way at all a card scrolls. `home.places` stays as it was put.
- A card with nothing to show now (no last answer yet) leaves its room to its neighbours.
- A card without a place (a new widget) takes free room, smaller if need be. When there is none, it
  is not shown, and Settings → Home says so.
- In a window under 760×480 the usual layout shows instead.

The rules are in `crates/theme/src/grid.rs`; the window and the assistant share them.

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

The app registers as the `desktop` plugin and declares these actions the agent can call:

| Action | Params | Does |
|---|---|---|
| `look_get` | none | the resolved look plus `mode` and `accent` |
| `look_change` | `summary` (required), any of `preset`, `set` (key → value), `mode`, `accent` | checks everything, then writes `look.json` / `theme.json` |
| `home_get` | none | the home screen as a text map of the grid, every place, the biggest free ones |
| `home_arrange` | `places` (name → `[x, y, w, h]`), `tidy`, `summary`, `preview` | moves and resizes; the unnamed stay. `tidy` fills the holes. With `preview` nothing changes, the reply is the map as it would be |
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
- The app gives these actions to the agent by itself; Settings → Permissions turns them off or
  makes the assistant ask first.
- Changes made in Settings or with `look set` are not in the history.
- Widgets, pieces of interface the assistant writes for «Today», have their own actions:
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
