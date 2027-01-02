# Guide

How each part of Vynkor Desktop behaves, and the same from a terminal.

## Packages

The .deb and the AppImage are built on Ubuntu 22.04 (`.github/workflows/release.yml`, `packaging/`) and run on
it and newer. A build that was not installed from a package adds its own menu entry
(`~/.local/share/applications/io.github.vynkor_core.Vynkor.desktop` + icon) on start and
removes it once a package's entry exists. The entry runs `vynkor-desktop open`: it shows
the window, starting the app first when it is not running.

## Updates

Half a minute after the start and then twice a day the app reads
`https://dl.vynkor.win/desktop/updates.json`, downloads a newer version into
`<data_dir>/desktop/updates` and says that it is ready. It installs only after **Install and
restart**, on the window's note, in the menu of the device card or in
Settings, General; there the automatic part can be turned off too. Nothing about the computer is sent. From a terminal: `vynkor-desktop ctl update`,
`ctl update check`, `ctl update install`.

- AppImage: the file is replaced where it lies.
- .deb: the system asks for the password (`pkexec`) and starts
  `/usr/lib/vynkor-desktop/install-update` as root. It checks the signature, the version and
  the package again on a copy only root can reach, then `apt-get` installs that copy.
- macOS: `Vynkor.app` is replaced and opened again. Without an Apple certificate macOS then asks
  for the permissions again.
- Anything else, such as a build from source, only says that there is a new version.

The list holds the size and SHA-256 of each package and is signed with an Ed25519 key of its
own, which is on no server and not in CI; the plugin store has another one. A list with
another signature, a file that differs from it and an older version are refused.

To offer a release, publish the packages first (`packaging/publish-r2.sh`,
`packaging/macos/publish-r2.sh`), then run `packaging/publish-updates.sh <packages>` with the
same files on the computer that holds the key.

## Window

`vynkor-desktop open` (or **Open** in the tray menu) shows the app window: a circle that
follows the voice loop, the last reply and the navigation (a drawer, or a rail in a narrow window). Running `vynkor-desktop` again
while it is already serving does the same instead of failing. The window is a separate
binary, `vynkor-ui`, looked up next to `vynkor-desktop`; point `desktop.ui_binary` at it
otherwise. Closing the window only hides it; after 10 minutes hidden `vynkor-ui` saves its
state and exits, and the next `open` starts it again. Without a window nothing computes audio
levels.

The window follows the Material You theme live ([THEME.md](THEME.md)): edit `theme.json` or run
`vynkor-desktop theme set --seed '#RRGGBB'` and the colors change without a restart.

### Chats

The **Chats** screen lists the host's chats (voice and typed), opens one with its history,
searches them, starts a new chat, sends text to the chosen chat, asks before the agent runs a
tool (Allow / Deny) and deletes a chat. The host being unreachable shows the local copy with an
"Offline copy" badge; a message sent then stays in the input with a "Not sent" note. Typed chat
turns run next to the voice conversation without touching it. While the agent works the send
button turns into **Stop**: the turn ends as "Stopped" (needs the `agent` plugin 0.1.8+ with
`goal_cancel`; a tool call already sent still finishes on its plugin). `vynkor-desktop ctl chat
[--session ID] TEXT` does the same from a shell.

Under an answer are the plugins it came from, a name for each (at most three, then «+2»). Press
them to see what each one did; a plugin whose every call failed is red. Chats kept in the
`compact` form have no record of calls and show none.

### Devices

Under **Vynkor Cloud** the **Devices** screen also shows your cloud server and the other devices
signed in to your account. On a host it lists the paired devices with their grants, changes grants
(presets guest/user/owner or single grants; "Internet through this computer" is in no preset), revokes and removes them (both ask first), and
pairs a new device: pick a name and a preset, scan the QR code (or **Copy link**). The QR is single use and disappears when the device pairs or the ticket expires
(5 minutes). Devices are managed only on the host, the same way as `vyn device`; on a client
the screen shows the host, the state of the link and why it is down. The same from the
terminal: `vynkor-desktop ctl devices [pair NAME --preset P | grants ID ... | revoke ID | remove ID]`.
The pairing link is a secret: do not paste it anywhere you would not paste a password.

### Notifications from the host

A computer connected to a host also shows the host's notifications: reminders,
finished tasks and whatever plugins say through `notify`. They come within about
15 seconds while the connection is up. After a pause you get the last three and
how many more there were. Quiet ones, such as those during "do not disturb" on
the host, stay in the host's inbox. The host needs the `notify` plugin 0.1.4 or
newer.

## Push-to-talk hotkey

Hold the shortcut and talk, it records until you let go. Or tap it and talk: a pause of 1.2
seconds sends the phrase, and after the answer the app listens again, so the talk goes on
without the keyboard. Eight seconds of silence end it, and so does another tap. Escape in the window drops the recording or silences the answer.
The circle on
Home and the space bar there work the same way. Settings, Voice turns off the sending by a
pause and the listening after an answer (`desktop.voice.auto_stop`, `conversation`; the pause
is `auto_stop_ms`). A desktop that does not report the release of a key gets a plain switch:
one press starts, the next one stops. The default is
`SUPER+ALT+space`, on a Mac `SHIFT+ALT+space`. Change it in Settings, Shortcuts: click the
keys and press new ones. A change works at once, and the line under the keys says how it
went. The same setting is `desktop.hotkey.trigger` in the config; an empty text turns the
shortcut off.

How the key is taken depends on the desktop:

| Desktop | How | Hold to talk |
|---|---|---|
| Hyprland | the app binds the key itself and binds it again after each config reload | yes |
| KDE Plasma, GNOME 48 and later (Debian 13) | the `GlobalShortcuts` portal; the desktop may ask, and its keyboard settings have the last word | yes |
| GNOME before 48 (Ubuntu 22.04 and 24.04, Debian 12) on Wayland | a custom shortcut named «Talk to Vynkor» in GNOME's keyboard settings | no, a press starts and the next one stops |
| Any desktop on X11 | the app grabs the key | yes |
| Sway, niri and others without that portal | bind `vynkor-desktop ctl ptt toggle` yourself; Settings shows the exact command to copy | with `ctl ptt start` on the press and `ctl ptt stop` on the release |
| macOS | the launcher registers it; the menu bar turns it on or off | yes |

A key that your Hyprland config already has is never touched: if it is bound to
`global, io.github.vynkor_core.Vynkor:ptt` it works as before, otherwise Settings says
what holds it.

The portal identifies the app as `io.github.vynkor_core.Vynkor`. On the first
run the app writes a hidden `~/.local/share/applications/io.github.vynkor_core.Vynkor.desktop`,
because the portal will not accept an app id without one.

To try a desktop without the app: `cargo run -p vynkor-platform --example hotkey -- CTRL+F9`.

In the window: Ctrl+, opens the settings, Ctrl+N a new chat, Ctrl+1 to Ctrl+5 the screens
(⌘ on a Mac). They work in every keyboard layout.

## Plugins screen

The window's Plugins screen lists the plugins of this computer and, in the client
role, of the host, grouped by what they are for (`crates/app-ui/src/groups.rs`). A plugin
that works sits on a scalloped shape, any other on a plain tile. One that crashed or could
not start comes first under **Not running**, with the reason. A plugin you stop stays off,
also after a restart, until you start it; one that starts on demand still wakes when it is
called. A plugin's page has its state, start, stop and restart, what it can do and may use,
and the last 200 log lines. On the
host it needs the grants `plugins.view`, `plugins.logs` and `plugins.control`
(`vyn device grants <device_id> --add plugins.view`). The same from a terminal:

```
vynkor-desktop ctl plugins [--host] [logs ID | start|stop|restart ID]
```

A plugin that works with one of several services, such as web search, shows a card for each on its
page: paste the key, and it is used. The app knows none of these services. What choosing one means is
in the plugin's `config_schema` (`x-choices`), the names, words, links and order are in a signed file,
`https://dl.vynkor.win/desktop/choices/<list>.json`, looked at when the page is opened, once a day at
most; the last good copy is kept. Without the file the page has the plain form. The key stays on this
computer, in the settings of the plugin, and choosing a service lets plugins reach that service's
address. **Check** makes one real request. How it is wired is described in `crates/app-core/src/choices.rs`.

## Store

The **Store** screen is the signed plugin registry `vynm` uses, inside the app: every
plugin's name, description, category and tags, a search box (every word must match the
name, description, category or a tag), the same groups as filters, and three views: the
catalog, the installed plugins and the updates. Cards install and update in place;
replaced plugins show only when installed or searched for. **Install** downloads the
archive, checks its maintainer signature against the pinned key and its sha256, unpacks
it into `~/.local/lib/vyn/plugins/<slug>/` and writes `plugins.d/<slug>.yaml`; a plugin
that asks for permissions shows them first and installs only after **Allow**. **Update**
appears when the store has a newer version than the installed one; **Remove** (asks
first) deletes the drop-in, the files and the install record. A plugin whose drop-in the
store did not write shows as "Installed (not from the store)". After an install, update
or removal the kernel re-reads `plugins.d/` and starts, restarts or stops that plugin at
once. Only without a config file (nothing to re-read) a banner offers a restart.
**Start with the basics** shows while some are missing and installs the plugins a host needs (secrets, database, network, ai,
vector-db, agent, chats).

The store, the ledger and the drop-ins are the ones `vynm` uses, so the two always agree.
The registry is the config's `registry_url` / `marketplace_public_key` / `registries:`
(the same keys `vynm` reads), else the official one. The same from a terminal:

```
vynkor-desktop ctl store [search WORDS [--refresh] | install SLUG [--yes] | remove SLUG | base]
```

## First run

A start with no config writes one with a secret of its own (`jwt_secret`, mode 0600), and the
window opens by itself while there is setup to finish. The steps are the language of speech
(its speech models start downloading behind the next steps, see [Speech](#speech)) and of the window,
a few settings (theme, sounds, push to talk), whether Vynkor already runs on another computer or in
Vynkor Cloud, then

- **host**: the basics (the plugins the assistant needs, from the Store; the app restarts
  once to start them, **Skip** goes on without them), then the AI: a Vynkor account (sign-in in
  the browser), a cloud service (OpenAI, OpenRouter or any OpenAI-compatible URL with an API key and a model) or a local Ollama (models are found at
  `http://127.0.0.1:11434`, or another URL), then a test: the assistant is asked to reply
  with OK through the whole chain;
- **client**: paste the pairing link from the host's Devices screen. The ticket is traded
  for a device credential over a TLS connection pinned to the host's certificate, and the
  bridge is saved. From a shell: `vynkor-desktop join [--name NAME]` reads the link from
  stdin (never an argument: the process list would show it). Only an https/wss link is
  accepted (a cleartext one only for a loopback host), and only the certificate the link
  itself carries is pinned. The pin trusts any certificate that chains to the pinned
  file, for any host name, the same as the kernel bridge.

The wizard saves its step, so closing the window and starting again resumes where it was;
**Later** puts it off until the next step change. The cloud key is checked with a real
request before anything is saved; a wrong key leaves the config as it was and shows the
provider's own message. The key goes into the `ai` plugin's drop-in file (mode 0600) as
`VYNKOR_AI_KEY`: the secrets vault is per calling plugin, so the app cannot fill the
`ai` plugin's. The plugins read their environment when the kernel starts, so saving the AI
restarts the app (`ctl restart` does the same). The `ai`, `agent` (and for Ollama
`network`) plugins must be declared in `plugins.d/`; the wizard only edits their `env:`.
A client mirrors its local plugins to the host. One with none shares the built-in
`linux-desktop` (`mac-desktop` on a Mac): name, system and battery, read only.

## Settings

Settings open from the card with this computer's name at the bottom of the menu, or with
Ctrl+,. The same menu has the account, the light and dark mode, pairing a phone and a restart.

The account is on top of the list, with the e-mail and the credits left. Then the app:

- **General**: the window's language, sounds, where the assistant runs (this computer or
  another one), updates and versions
- **Appearance**: the theme, colors, sizes and the menu; what the assistant changed, with Undo
- **Home**: the Today column, the voice button and the blocks
- **Shortcuts**: push to talk, and the keys of the window

And the assistant:

- **Agents**: agents you call by name, see below
- **Voice**: the language of speech, recognition and reading aloud, each on this computer or through a server
- **About me and memory**: your name, what the agent should know, and what it remembers
- **Permissions**: what the assistant may do, see below
- **Automations**: the rules, a switch for each, when it last fired and why it does not; a rule is
  made in a conversation. **Allow the event** lets a rule react to an event it waits for. A
  rule that goes to the internet, plays sound or controls the home shows all it would do and waits
  for **Allow this rule**; after a change of the rule it asks again
- **Spending**: what the models cost
- **Reflex**: the small model for short commands. It is off; the page downloads it (560 MB) and turns it on

The settings of a plugin are on its own page in Plugins.

What the app
itself writes goes to `desktop.local.yaml` next to the main config and is laid over its
`desktop:` section (and the `bridge:` / `device_id` a pairing produced), so a hand-edited
main file keeps its comments; a broken local file is ignored with a warning. A new role
needs a restart: a banner says so, its button restarts the app, and it goes away when the
setting is put back. The voice, the shortcut and the appearance apply at once. Reading answers
out through a server needs its address (`desktop.voice.tts.base_url`); OpenAI itself is refused,
it shuts down its speech models on 2027-01-06. Recognition through OpenAI works and uses
`gpt-transcribe`; its key goes into the secrets vault as `voice_stt_key`. Skipping recognition when a recording holds no
speech is always on; `desktop.voice.vad: false` in the config turns it off.

**Spending** shows what the models cost today, in 7 and in 30 days, and which requests took the most.
It is counted on this computer by the `ai` plugin (0.1.12 or newer).

`vynkor-desktop ctl settings` prints what the screen shows (no secrets).

### Permissions

Every action of every installed plugin is set to one of three:

- **Allow**: the assistant does it right away
- **Ask**: it shows what it is going to do, with the values, and waits for a yes
- **Off**: it does not even know the action exists

At first the plugin's own word decides: harmless actions are allowed, the ones it marks as
risky or wants confirmed are asked about, critical ones are off and can only be set to Ask. A
plugin installed later gets its actions the same way. The question itself has **Always
allow**, which sets the action to Allow. The page also lists the latest requests and what
became of them.

The choices are in `assistant-access.json` next to the main config. The app writes
`AGENT_PLUGIN_ALLOWED_ACTIONS` in `plugins.d/agent.yaml` and the `requires_confirmation` marks
in the agent's tools file from it at every start, change and install, so do not edit them by
hand. A list written by hand before this existed is taken over once: what was not in it is off,
except the app's own actions (the look and the blocks). Only the computer that runs the
assistant can change permissions.

### Automations

The assistant can make a rule: when an event comes, do this. The `automations` plugin gets no
events until somebody allows them, so after it made a rule on a new event the assistant asks
to let automations react to it, by the event's name. On a yes the app writes the event in
`plugins.d/automations.yaml`, in `AUTOMATIONS_PLUGIN_EVENT_TYPES` and in `allowed_events`, and
the plugin starts anew. The question comes every time: this action has no **Allow** and no
**Always allow**. It takes the events of one plugin only, never all of them, and no other
plugin can call it. To take an event back, remove it in the settings of the plugin.

### Settings of the plugins

The assistant can read and change the settings of the installed plugins: "keep the weather for
ten minutes", "turn event reminders off". It asks every time and shows the old value and the
new one; if the old one is not true by then, nothing changes. After a yes the plugin starts
anew and the window offers **Undo** for a few seconds. Later ask the assistant to take it back.

It neither sees nor changes passwords, keys, tokens, addresses, paths, programs, lists of who
or what is allowed, and the choice of an online service; the settings of `agent`, `ai`,
`secrets`, `database`, `network`, `mcp` and `automations` are closed as a whole. Change those
yourself in Plugins. What the assistant may do at all is only in Permissions.

### Agents

The first one takes one step: Settings → Agents (or **By name** under the circle on Home, or Settings →
Voice), a name, **Turn on**. The switch under the circle on Home then says when the
assistant listens: **On press** or **By name**. The line under the greeting says which name it waits for.

An agent has a name, a character in your own words and a conversation of its own; what it may
do is the same for all. With **Answer to a name** on, say the name, hear a short sound and talk;
"Jarvis, what time is it" in one breath works too. After an answer it listens a little longer
without the name, then waits for the name again.

The names are looked for on this computer by the `speech` plugin (0.2.7 or later, from the
Store) with a model the app downloads for the speech language (English 17 MB, Russian 24 MB;
other languages get the English one, or the Russian one if they are written in Cyrillic). It
hears a name said in that language. Until a name is heard, no sound is kept or sent anywhere. If
the agent does not always answer, add spellings under **Also sounds like**. Names shorter than 4
letters are refused.

The microphone is cleaned of noise. On Linux the sound of the computer itself is taken out too,
which needs `parec` (`pulseaudio-utils`) or `pw-cat` (`pipewire-bin`).

### Speech

The free models run on this computer and follow the language (`desktop.voice.stt.language`).
They are downloaded from the sherpa-onnx releases into `<data_dir>/desktop/models`, checked
against a SHA-256 in the app (`crates/voice/src/models.rs`), and continued after a break.
Models of a language used before stay, so going back to it downloads nothing.

| Language | Recognition | Voice |
| --- | --- | --- |
| Russian | Zipformer, 57 MB | piper, 64 MB |
| English, German, French, Spanish, Italian, Polish | NeMo FastConformer, one for all, 101 MB | piper, 64 MB |
| Ukrainian | the same | Supertonic 3, 122 MB |
| Belarusian | the same | none |
| Portuguese | NeMo FastConformer, 101 MB | piper, 64 MB |
| Turkish | Omnilingual, 278 MB | Supertonic 3, 122 MB |
| Kazakh | Omnilingual, 278 MB | piper, 123 MB |
| Uzbek | Omnilingual, 278 MB | none |
| Chinese | SenseVoice, 155 MB | Kokoro, 140 MB |
| Japanese, Korean | SenseVoice, 155 MB | Supertonic 3, 122 MB |

Without a voice the answers come as notifications. **Detect the language** uses the model of
the second row. Your own model: `desktop.voice.stt.model_dir` with `model_type`
(`transducer`, `whisper`, `sense-voice`, `omnilingual`), `desktop.voice.tts.model_dir` with
`model_type` (`piper`, `kokoro`, `supertonic`). To judge a model:
`cargo run -p vynkor-voice-worker --example try_model`.
