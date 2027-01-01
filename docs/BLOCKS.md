# Widgets

A widget (a "block" in the code, the files and the assistant's actions) is a small card in the «Today» column of the home screen: the weather, the next
events, music controls, a photo, anything the assistant can draw from plugin data. The app loads
it while it runs (`slint-interpreter`), feeds it data, and keeps it in the app's colors, fonts and
sizes. When the theme, dark mode, text size or corners change, the blocks change with them.

There are three ways to get one:

- **Store → Widgets**: the ready-made ones as they look on home, added with one click.
  Settings → Home lists yours.
- **Ask the assistant**: "add the weather to home", "make a block with my tasks and how soon
  they are due", "put this photo on home". It writes the block, or starts from a preset and
  changes it.
- **The command line**: `vynkor-desktop block add weather`.

Every change goes into the look history: «Undo» in the snackbar, Settings → Appearance → «Changes by
the assistant» and `vynkor-desktop look undo` all work for blocks.

`crates/blocks/GUIDE.md` is the full reference for writing blocks. The assistant reads it with
`block_guide`. This page is the overview, with pictures.

## Ready-made widgets

| | |
|---|---|
| ![clock](img/blocks/clock.png) **clock**: a large clock and the date, right on the background | ![day](img/blocks/day.png) **day**: how much of the day is gone |
| ![weather](img/blocks/weather.png) **weather**: temperature, feels like, wind (weather plugin) | ![plans](img/blocks/plans.png) **plans**: today's next events with their times (calendar) |
| ![now-playing](img/blocks/now-playing.png) **now-playing**: track, cover and controls (media) | ![tasks](img/blocks/tasks.png) **tasks**: open tasks and when they are due (tasks) |
| ![battery](img/blocks/battery.png) **battery**: level and charging (system) | ![news](img/blocks/news.png) **news**: unread headlines (rss) |
| ![shortcuts](img/blocks/shortcuts.png) **shortcuts**: questions to ask with one click | ![photo](img/blocks/photo.png) **photo**: a picture of yours |
| ![forecast](img/blocks/forecast.png) **forecast**: five days ahead (weather) | ![next-event](img/blocks/next-event.png) **next-event**: the next event and how long until it (calendar) |
| ![notes](img/blocks/notes.png) **notes**: pinned and newest notes (notes) | ![computer](img/blocks/computer.png) **computer**: memory and disk (metrics) |
| ![sites](img/blocks/sites.png) **sites**: whether your websites answer (uptime) | |

In dark mode:

| | |
|---|---|
| ![weather dark](img/blocks/weather-dark.png) | ![plans dark](img/blocks/plans-dark.png) |
| ![now-playing dark](img/blocks/now-playing-dark.png) | ![tasks dark](img/blocks/tasks-dark.png) |

A widget whose plugin is not installed says so and offers to install it. A widget you or the
assistant made that wants data from the internet asks for your permission first (see
[Safety](#safety)).

### Your copy and the original

Adding one makes a copy in `~/.config/vynkor/blocks/<id>/`. It is yours: change it by hand or ask
the assistant. `origin.json` beside it remembers which original and version it came from.

| Your copy | When the original gets a new version |
|---|---|
| not changed | it is replaced by itself; «Undo» brings the old one back, and then it stays |
| changed | nothing happens to it. Settings → Home offers: let the assistant move your changes over, take the new one, or keep yours |

### Where the originals come from

They are in `crates/blocks/presets/<name>/` and come with the app: `block.slint` and `block.json`
as below, and `widget.json` with the version, what it is in both languages, and made-up data for
the preview. New ones and new versions can also come between releases: the app looks at
`https://dl.vynkor.win/desktop/widgets.json` twice a day, unless updates are turned off. The file
is signed with the update key (another purpose line than the list of updates), each widget goes
through the same checks as any other, and a widget for a newer app waits (`min_app`). Without the
internet the built-in ones stay.

To change an original: edit it, run `scripts/widget-history.py`, which raises its version, and merge.
`packaging/publish-widgets.sh` then offers it to every app.

## What a block is

A folder beside `look.json` (`~/.config/vynkor/blocks/<id>/`) with two files:

- `block.slint`: the look, a Slint component;
- `block.json`: the data it reads, its buttons, its card and its pictures.

The card `block:<id>` in `home.cards` puts it in «Today», or anywhere when the home screen is
[free](LOOK.md#the-free-home-screen). At most 8 blocks. «Today» scrolls when
they don't fit.

Here is the `plans` preset whole, as an example:

![plans](img/blocks/plans.png)

```json
{
  "title": {
    "en": "Plans",
    "ru": "Планы"
  },
  "sources": {
    "e": {
      "action": "event_upcoming",
      "params": {
        "limit": 4,
        "horizon_days": 1
      },
      "every": "5m"
    }
  },
  "fields": {
    "next-in": {
      "from": "e",
      "path": "/events/0/start_ms",
      "type": "time",
      "format": "relative"
    },
    "events": {
      "from": "e",
      "path": "/events",
      "type": "list",
      "item": {
        "title": "/title",
        "at": {
          "path": "/start_ms",
          "time": "%H:%M"
        }
      }
    }
  },
  "texts": {
    "name": {
      "en": "Plans",
      "ru": "Планы"
    },
    "free": {
      "en": "Nothing planned for today",
      "ru": "На сегодня ничего нет"
    },
    "nothing": {
      "en": "No answer from the calendar right now",
      "ru": "Календарь сейчас недоступен"
    }
  }
}
```

```slint
import { Head, Icons, Label, Caption, Divider } from "vynkor";

// the next events of the day: times come formatted from block.json
export component Block inherits Rectangle {
    in property <string> next-in;
    in property <[{title: string, at: string}]> events;
    in property <bool> loading;
    in property <string> error;
    in property <string> name;
    in property <string> free;
    in property <string> nothing;

    VerticalLayout {
        spacing: 10px;
        Head {
            icon: Icons.calendar-month;
            text: root.name;
            note: root.next-in;
        }
        if root.events.length == 0: Caption {
            text: root.loading ? "…" : root.error != "" ? root.nothing : root.free;
        }
        for e[i] in root.events: VerticalLayout {
            spacing: 10px;
            if i > 0: Divider { }
            HorizontalLayout {
                spacing: 12px;
                Caption {
                    text: e.at;
                    width: 44px;
                    vertical-alignment: center;
                }
                Label {
                    text: e.title;
                    wrap: no-wrap;
                    overflow: elide;
                    vertical-alignment: center;
                }
            }
        }
    }
}
```

Every field in `block.json` is an `in property` of the same name. The calendar answers with
`start_ms`, milliseconds since 1970, and the spec turns it into `10:00` for the list and
`in 25 min` for the note. The block itself never sees raw numbers. `texts` are its words in the
window's language; `title` and a button's `say` may be given per language too.

## Fitting the theme and the background

A block never hard-codes a color or a font size. It takes them from four globals the app keeps up
to date:

| Global | What it has |
|---|---|
| `Card` | colors that are right for the block's card: `ink` (text), `ink-soft` (secondary text), `bg`, `tile` (inner surface), `line`, `accent` and `on-accent`, and `style` |
| `Theme` | the whole palette: `primary`, `primary-container`, `secondary-container`, `tertiary-container` and their `on-` colors, `surface-container-*`, `outline`, `outline-variant`, `error`, `dark` |
| `Look` | text sizes (`text-display` … `text-caption`), corners (`r-card`, `r-tile`, `r-chip`), fonts (`font-display`, `font-body`), `anim` |
| `Icons` | the app's icons, `Icons.schedule`, `Icons.play-arrow`, … |

`block.json` picks the card behind the block with `"card"`. The library widgets (`Label`, `Big`,
`Caption`, `Icon`, `Chip`, `Progress`, `Divider`, `IconBtn`, `Btn`) take their colors from
`Card`, so the same code reads well on every card:

| `"card"` | Light | Dark | Use it for |
|---|---|---|---|
| `plain` (default) | ![plain](img/blocks/card-plain.png) | ![plain dark](img/blocks/card-plain-dark.png) | most blocks: the same quiet card as the rest of «Today» |
| `tonal` | ![tonal](img/blocks/card-tonal.png) | ![tonal dark](img/blocks/card-tonal-dark.png) | a block that should feel a little apart, like weather |
| `accent` | ![accent](img/blocks/card-accent.png) | ![accent dark](img/blocks/card-accent-dark.png) | the one block that should stand out |
| `outline` | ![outline](img/blocks/card-outline.png) | ![outline dark](img/blocks/card-outline-dark.png) | something light and airy |
| `none` | ![none](img/blocks/card-none.png) | ![none dark](img/blocks/card-none-dark.png) | a clock, a photo or buttons that sit right on the app background, no card or padding |

These are the same `battery` block on each card.

A few rules make a block look like it belongs:

- Text in `Card.ink`, secondary text in `Card.ink-soft`. The `Label`, `Caption` and `Big`
  widgets already do this.
- One highlight: `Card.accent` (a strong `Chip`, a filled `IconBtn`, the `Progress` bar), or a
  `Theme` container color paired with its `on-` color.
- Sizes from `Look`, so the user's text size and corners apply. For example, the clock is
  `Look.text-display * 1.7`.
- Use `Theme.dark ? … : …` only for things the palette can't express.
- Lay out with `VerticalLayout` and `HorizontalLayout`, not fixed positions. The block gets the
  column's width (about 300 to 420 px) and its own preferred height.

## Pictures

- **The user's picture**: `"images": {"photo": "photo.png"}` in `block.json` and an
  `in property <image> photo;` in the block. The file comes with `block_put`'s `files`, either
  `{"photo.png": {"path": "/home/me/Pictures/lake.png"}}` or `{"base64": "..."}`, or with
  `vynkor-desktop block add photo --image ~/Pictures/lake.png`. png, jpg or svg, at most 4 MB,
  6 per block.
- **Pictures in plugin data**: a field of `"type": "image"` loads a local file the answer names
  by absolute path or `file://` URL, like the cover of the playing track. Web addresses are not
  loaded: blocks don't use the network.

Pictures are stored once by content in `~/.config/vynkor/blocks/.images/`. `block.json` then
names the stored file, so «Undo» can bring an older picture back. Files that no block and no
history entry name are deleted.

The `Picture` widget shows a picture with rounded corners, cropped to fill (`fit: contain` to
show all of it).

## Data and buttons

**Sources** are read-only plugin actions with how often to call them (`"5m"`, `"2h"`; at least
1 minute, weather at least 10). A source used by several blocks is called once. A plugin that
fails or doesn't answer in 20 s is tried again after 1, 2, 4 … up to 30 minutes. The block
keeps its last values and gets `error`. A plugin that is not up yet, as right after a start, is
asked every 2 s for a minute first; until then the block is `loading`.

Allowed: `weather_now`, `weather_forecast`, `event_upcoming`, `event_list`, `task_list`,
`tasks_status`, `rss_articles`, `metrics_latest`, `sys_info`, `sys_battery`, `sys_volume`,
`sys_brightness`, `media_status`, `note_list`, `uptime_status`, `uptime_list`.

**Fields** take values out of the answers by JSON Pointer:

| type | Slint property | Notes |
|---|---|---|
| `text` | `string` | at most 2000 characters |
| `number` | `float` | also from a numeric string |
| `bool` | `bool` | also from `"true"` |
| `time` | `string` | ms or s since 1970, RFC 3339 or `YYYY-MM-DD`; `format` is a strftime pattern (default `%H:%M`) or `relative` (`in 15 min`, `5 min ago`) |
| `image` | `image` | an absolute path or `file://` URL |
| `list` + `item` | `[{<names>: string}]` | an item is a path, `{"path", "time"}` to format a time or `{"path", "round": true}`; an object of arrays (`/daily` of the forecast) counts as rows; at most 50 rows |

**Built-in inputs** any block may declare: `now-time` («14:05»), `now-date` («9 December»),
`weekday`, `status`, `last-reply`, `last-chat-title`, `error` (strings), `minute` (int, minutes
since midnight), `loading` (bool).

**Buttons** decide what `root.press("<name>")` does:

- `{"action": "media_play_pause"}` (or `media_play`, `media_pause`, `media_next`, `media_prev`);
- `{"say": "What do I have today?"}` sends the phrase to the assistant; add `"speak": true` to
  hear the answer, otherwise it only shows;
- `{"chat": "Tasks"}` opens the chat of that name; it is made with the first message. Add
  `"say"` to send a phrase into it;
- `{"open": "chats"}` opens a screen: `home`, `chats`, `plugins`, `store`, `devices`, `settings`,
  a page of the settings like `settings/voice`, or a plugin in the Store like `plugin/weather`;
- `{"refresh": true}` fetches the block's data now.

## Refreshing now

Data comes on the spec's schedule. To fetch now:

- a block's `refresh` button;
- the assistant's `block_refresh {id?}`;
- `vynkor-desktop block refresh [id]`;
- `kill -USR1 <pid of vynkor-desktop>`, which refreshes every block. It suits a hook or a
  script, for example after a sync.

A source is called at most once every 30 s this way, whatever asks.

## The assistant

| Action | Params | Does |
|---|---|---|
| `block_guide` | none | the full guide (`crates/blocks/GUIDE.md`): widgets, colors, card styles, pictures, times, examples |
| `block_presets` | none | the ready-made blocks |
| `block_add` | `preset`, optional `id`, `position`, `image`, `summary` | puts a preset on home |
| `block_sources` | none | allowed sources with a sample answer each, button kinds, built-ins |
| `block_list` | none | blocks: id, title, place in «Today», whether it works and why not |
| `block_get` | `id` | the block's code and spec |
| `block_put` | `id`, `slint`, `spec`, `summary`, optional `position`, `files` | checks and compiles, then writes it and puts the card in «Today» |
| `block_update` | `id`, optional `keep` | takes the new version of the original, or stays with the changed one |
| `block_refresh` | optional `id` | fetches now |
| `block_remove` | `id`, `summary` | removes the block and its card |

A mistake changes nothing. The error says `line:column: what is wrong`. When «Today» is hidden
(`home.layout` is `center`, or `home.today` is `hidden`), `block_put`, `block_add` and
`block_list` answer `"visible": false` with a `note` naming the key to change.

The app gives these actions to the agent by itself, and raises its `AGENT_PLUGIN_AI_MAX_TOKENS`
to 4096 and `AGENT_PLUGIN_MAX_STEPS` to 20, which a block needs. Settings → Permissions turns
them off. A widget whose plugin is not installed is put on Home with an **Install** button,
and the reply says so (`missing_plugin`). One that waits for the user's permission has
`needs_permission` in the reply; the assistant can't give it.
A full reference config with every desktop action is in
[`docs/config/agent.yaml`](config/agent.yaml).

## Commands

```sh
vynkor-desktop block presets                    # the ready-made blocks
vynkor-desktop block add weather                # put one on home
vynkor-desktop block add photo --image ~/Pictures/lake.png --position 0
vynkor-desktop block list                       # id, title, place, works or why not
vynkor-desktop block show <id>                  # spec and code
vynkor-desktop block refresh [id]               # fetch now (the app must run)
vynkor-desktop block rm <id>                    # remove; undo with `look undo`
```

## Safety

The code is at most 32 KB and the spec at most 8 KB. A block can't use `@image-url` and can import
only from `"vynkor"`. Both are checked when a block is written and again when it loads. Slint itself
can't reach files, the network or other programs: a block sees only its inputs and can only
call `press`. Buttons may run only the media actions above. Anything that changes data is a `say`
button, so the assistant's usual confirmations apply. A block that doesn't compile or crashes
while loading shows «Widget "<title>" isn't working» with the reason, **Remove**, and, when there
is an earlier version, **Bring back the previous one**.

The weather comes from the internet, and the `weather` plugin needs `PERMISSION_NETWORK` from
whoever asks. The kernel checks the app as a whole, so the app checks each widget
(`crates/blocks/src/access.rs`):

- a ready-made widget may make the requests of its original, also after its look was changed;
- any other widget shows **Allow** and **Remove** instead of its content, and no plugin is asked
  until you allow it. The permission is for that widget and those exact requests: another place or
  another action asks again. It is kept in `blocks/.allowed.json`.

On a paired computer the main one decides. Its kernel gives paired devices no
`PERMISSION_NETWORK`, so the weather widget says there that it has no permission.

## Building and pictures

`ComponentContainer` is experimental in Slint 1.19: `.cargo/config.toml` turns it on with
`SLINT_ENABLE_EXPERIMENTAL_FEATURES=component-container`. `slint-interpreter` is pinned to the
`slint` version.

To remake the pictures on this page:

```sh
cargo build -p app-ui --example ui_shot
python3 scripts/block-shots.py
```

`ui_shot --blocks weather,plans --card accent --dark --out home.png` renders any presets on home
with sample data.
