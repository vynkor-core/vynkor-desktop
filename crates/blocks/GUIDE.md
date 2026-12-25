# Writing widgets for the Vynkor desktop app

The user calls them widgets («виджеты»); say so too. In the action names and files they are
"blocks". A widget is a small card in the «Today» column of the desktop app's home
screen. You write it: a Slint component (`slint`) and a JSON spec (`spec`) that
says what data it reads and what its buttons do. Every change goes into the
look history, so the user can undo it with one click. Read this once, then use
`block_sources` to see real data before you write paths.

## The quickest way: a preset

`block_presets` lists ready-made widgets, `block_add {"preset": "weather"}` puts
a copy of one on home; photo needs `"image": "/abs/path.png"`. The copy is the
user's: `block_get` it and `block_put` a changed one when the user wants
something a little different. Prefer this over writing from nothing.

A copy nobody changed follows new versions of its original by itself. A changed
one is left alone; `block_list` then says `original.new_version`. To update it and
keep the changes: `block_get` gives the user's code and `new_version`; move the
changes into the new code, `block_put` it, then `block_update {id, keep: true}`.
`block_update {id}` takes the new version and drops the changes. It also brings the
original back when the user no longer wants the changes: no need to remove and add.

## The workflow

1. `block_list`: what is there; it also says whether «Today» is on screen
   (`"visible": false` + `note` when the home layout hides it; tell the user
   or change the look key the note names).
2. `block_sources`: which plugin actions a block may read, how often, and a
   sample answer for each. Write JSON Pointer paths against these samples.
3. `block_put {id, slint, spec, summary, position?, files?}`. On a mistake
   nothing changes and the error says `line:column: what is wrong`; fix and
   call again. Keep `id` stable when changing a block: same id replaces it in
   place.
4. `block_refresh {id?}` fetches the block's data now (after the user says
   "update the weather", or when you changed a plugin's data).
5. `block_remove {id, summary}` takes it away. `look_undo` undoes any change.

## The Slint side

```slint
import { Theme, Look, Card, Label, Big, Caption, Tile, Chip, Progress,
         Divider, Picture, Icon, IconBtn, Btn, Icons } from "vynkor";

export component Block inherits Rectangle {
    in property <float> temp;            // a field from the spec
    in property <string> now-time;       // a built-in input
    callback press(string);              // only when the spec has buttons
    VerticalLayout {
        spacing: 8px;
        Big { text: round(root.temp) + "°"; }
        Caption { text: "at " + root.now-time; }
        Btn { text: "Plan"; tonal: true; clicked => { root.press("plan"); } }
    }
}
```

Rules:

- The header is exactly `export component Block inherits Rectangle {`.
- Do not set `background` on the root. The card behind the block is chosen
  with the spec's `"card"` (below); for an inner colored area use a
  `Rectangle` or `Tile` inside.
- The only import is from `"vynkor"`. No `@image-url`, no other files, at
  most 32 KB. The block gets the width of the «Today» column (about 300 to
  420 px) and its own preferred height: lay it out with layouts, not fixed
  x/y, and let text elide (`wrap: no-wrap; overflow: elide;`).
- Inputs are `in property` with the spec's field names and these types:
  text and time → `string`, number → `float`, bool → `bool`,
  image → `image`, list → `[{<item names>: string}]`. A picture from
  `images` → `image`.
- Built-in inputs any block may declare (no spec needed): `now-time`
  (`"14:05"`), `now-date` (`"9 December"`), `weekday` (`"Wednesday"`) as
  string; `minute` (int, minutes since midnight); `status`, `last-reply`,
  `last-chat-title`, `error` (string); `loading` (bool, true until the first
  answers came). `error` is not empty when a source failed: show a calm
  fallback, not the raw text.
- Buttons call `root.press("<button name>")`.

### Fitting the theme and the background

The block follows the app: when the user changes the theme, dark mode, text
size or corners, the block changes with it. Never hard-code colors or font
sizes; use these globals:

- `Card`: colors that are right for the block's card. Use these first.
  - `Card.ink`: main text and icons.
  - `Card.ink-soft`: secondary text, captions, quiet icons.
  - `Card.bg`: the card's fill (transparent for `outline` and `none`).
  - `Card.tile`: an inner surface one step away from bg.
  - `Card.line`: thin lines.
  - `Card.accent` and `Card.on-accent`: a highlight and the text on it.
  - `Card.style`: the card's name, if a block wants to differ per style.
- `Theme`: the whole app palette (`primary`, `on-primary`,
  `primary-container`, `secondary-container`, `tertiary-container`,
  `on-tertiary-container`, `surface`, `on-surface`, `on-surface-variant`,
  `surface-container-low` ... `-highest`, `outline`, `outline-variant`,
  `error`, `dark` (bool), ...). Use it for a deliberate splash of color, and
  pair every container with its `on-` color.
- `Look`: sizes from the user's look. Text: `text-display`, `text-title`,
  `text-heading`, `text-body`, `text-small`, `text-caption`. Corners:
  `r-card`, `r-tile`, `r-chip`. Fonts: `font-display`, `font-body`.
  `anim` (duration for animations; 0 when the user turned them off), `pad`.

The card around the block, from the spec's `"card"`:

| card | looks like | use for |
|---|---|---|
| `plain` (default) | the quiet card every «Today» card has | most blocks |
| `tonal` | a soft secondary color | one block that belongs together, like weather |
| `accent` | the primary container color | the one block that should stand out |
| `outline` | no fill, a thin line | light, airy blocks |
| `none` | nothing: no fill, no padding | a clock, a photo or buttons that sit right on the app background |

With `none` the block is on the app background itself; `Card.ink` is then the
background's text color, so text still reads.

### Library components

- `Label`: body text, wraps. `Big`: a number or headline in the display font.
  `Caption`: small secondary text. All take `Card.ink` colors by default.
- `Tile`: an inner rounded surface (put a layout inside, give it
  `height: inner.preferred-height`).
- `Chip { text; icon; strong; }`: a short label in a pill; `strong` uses the
  accent.
- `Progress { value: 0.0..1.0; }`: a bar.
- `Divider { }`: a thin line between rows.
- `Head { icon: Icons.<name>; text; note; }`: the first row of a widget, what it
  is and a quiet note at the right (a count, a time). Every ready-made list has it.
- `Picture { source; fit; }`: a picture with rounded corners, `cover` by
  default, 140 px high unless you set `height`.
- `Icon { source: Icons.<name>; }`: 20 px, tinted `Card.ink-soft`;
  set `colorize` to change.
- `IconBtn { icon: Icons.<name>; filled; clicked => {...} }`: a round icon
  button.
- `Btn { text; filled; tonal; clicked => {...} }`: a text button.
- Icons: ac-unit (snow), add, arrow-back, battery, bolt, calendar-month, chat, check,
  check-circle, chevron-right, close, cloud, computer, dark-mode, delete,
  devices, download, error, event, expand-more, extension, graphic-eq, home, image,
  info, language (a globe), lightbulb, light-mode, link, mail, memory, mic, more-vert, palette, pause,
  play-arrow, qr-code-2, rainy, refresh, rss-feed, schedule, search, send,
  settings, skip-next, skip-previous, smartphone, sticky-note-2, stop, store, storefront,
  tune, update, warning, wifi-off.

## The spec

```json
{
  "title": "Plans",
  "card": "plain",
  "sources": {
    "e": { "action": "event_upcoming", "params": { "limit": 4 }, "every": "5m" }
  },
  "fields": {
    "next":    { "from": "e", "path": "/events/0/title", "type": "text" },
    "next-in": { "from": "e", "path": "/events/0/start_ms", "type": "time", "format": "relative" },
    "events":  { "from": "e", "path": "/events", "type": "list",
                 "item": { "title": "/title", "at": { "path": "/start_ms", "time": "%H:%M" } } }
  },
  "images": { "logo": "logo.png" },
  "texts": { "empty": { "en": "Nothing planned", "ru": "Ничего нет" } },
  "buttons": {
    "plan":    { "say": "What do I have today?" },
    "read":    { "say": "Read me my plans", "speak": true },
    "toggle":  { "action": "media_play_pause" },
    "chats":   { "open": "chats" },
    "update":  { "refresh": true }
  }
}
```

- `title`: 1 to 60 characters, shown in Settings and when the block breaks.
- `texts` (optional): name → a text, or one per language; the block gets the one for
  the window's language as `in property <string>`. `title` and `say` may be given per
  language the same way. For the user's own widget plain texts in their language do.
- `sources`: name → a read-only plugin action from `block_sources`, its
  params, and how often (`"5m"`, `"2h"`; at least 1 minute, weather at least
  10). Blocks that read the same action with the same params share one call.
- `fields`: name → `from` a source, `path` (a JSON Pointer into its answer,
  `""` for the whole answer) and `type`:
  - `text`, `number`, `bool`;
  - `time`: a moment (ms or s since 1970, or an RFC 3339 / `YYYY-MM-DD`
    string), written in local time by `format`: a strftime pattern (default
    `"%H:%M"`; `"%a %d %b"` → `Wed 09 Dec`) or `"relative"` (`now`,
    `in 15 min`, `in 2 h 30 min`, `5 min ago`, `in 3 days`). Relative times
    stay current;
  - `image`: a local picture the answer names (an absolute path or a
    `file://` URL, like a track's cover); web addresses are not loaded;
  - `list`: an array; `item` maps names to paths inside each element, or to
    `{"path": ..., "time": <format>}` to write a time, `{"path": ..., "round": true}`
    for a number without its fraction. An object of arrays, like the forecast's
    `/daily`, counts as rows too. Every item is a string: compare it as one, and round
    here, `to-float()` depends on the user's decimal sign. At most 50 rows.
- `images`: name → a picture file. Give the picture in `block_put`'s `files`:
  `"files": {"logo.png": {"path": "/home/user/Pictures/logo.png"}}` or
  `{"base64": "<png, jpg or svg bytes>"}`. png, jpg or svg, at most 4 MB,
  6 per block. The app keeps it; `block_get` then shows a stored name like
  `"3f9a0c1b2d4e5f60.png"`, which you can keep as is when you change the block
  (no need to send the file again).
- `buttons`: name → exactly one of
  - `{"action": "media_play_pause"}` (or media_play, media_pause,
    media_next, media_prev): runs at once;
  - `{"say": "..."}`: sends the phrase to you as if the user said it;
    the answer shows in the app and is spoken only with `"speak": true`;
  - `{"chat": "Tasks"}`: opens the chat of that name. You do not have to make it first:
    when there is none, the button opens an empty one, and it gets the name with the
    first message. With `"say"` the phrase is sent into that chat:
    `{"chat": "Tasks", "say": "What is left for today?"}`. Good for a widget about one
    thing (tasks, sport, a project): its talk stays in one place;
  - `{"open": "chats"}`: home, chats, plugins, store, devices, settings, one page of the
    settings (`settings/voice`; also general, look, home, permissions, shortcuts, account)
    or a plugin in the Store (`plugin/weather`);
  - `{"refresh": true}`: fetches this block's sources now.
  Anything that changes data (a task, an event, a message) is a `say` button:
  you then do it with the user's confirmation as usual.

## Patterns

A row with an icon, text and a value at the right:

```slint
HorizontalLayout {
    spacing: 10px;
    VerticalLayout { alignment: center; Icon { source: Icons.battery; } }
    Label { text: "Battery"; vertical-alignment: center; }
    Caption { text: round(root.percent) + "%"; horizontal-alignment: right; vertical-alignment: center; }
}
```

A list with dividers and an empty state:

```slint
if root.events.length == 0: Caption { text: root.loading ? "Loading…" : "Nothing planned"; }
for e[i] in root.events: VerticalLayout {
    spacing: 8px;
    if i > 0: Divider { }
    HorizontalLayout {
        spacing: 12px;
        Caption { text: e.at; width: 44px; }
        Label { text: e.title; wrap: no-wrap; overflow: elide; }
    }
}
```

A picture with text on top, readable on any picture:

```slint
Rectangle {
    height: 160px;
    Picture { source: root.photo; height: parent.height; }
    Rectangle {
        y: parent.height - self.height;
        height: 48px;
        border-radius: Look.r-tile;
        background: @linear-gradient(0deg, #000000a0 0%, #00000000 100%);
        Label { x: 12px; text: "Lake, June"; color: white; vertical-alignment: center; }
    }
}
```

Something only in dark mode: `Theme.dark ? ... : ...`.

## Taste

- One idea per block. A short title row, one big value or a short list,
  one or two buttons at most.
- Use the user's language for every text in the block.
- Prefer `Card.*` colors; reach for `Theme.primary` or a container color for
  one highlight, not more.
- Show a calm empty and loading state (`loading`, empty lists, `error`).
- The user may have a free home screen, where a widget stands anywhere and in any size: `home_get`
  shows it as a map, `home_arrange` moves and resizes (try `preview` first). So the widget must look
  right both narrow and wide: elide or wrap texts, no fixed widths.
- Do not repeat what the app already shows on home (the greeting, the orb).
- Up to 8 blocks; ask before replacing the user's existing ones.
