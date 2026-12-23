# Architecture

One program, `vynkor-desktop`, runs the Vynkor kernel inside itself. On a
**host** the kernel starts the plugins of this computer. As a **client** it keeps
a bridge to the kernel of another computer and offers it a few local plugins.

```
vynkor-desktop (app-core)          the kernel, tray, shortcut, setup, store
 ├─ plugins                        separate processes, started by the kernel
 ├─ vynkor-ui (app-ui)             the window; exits after 10 minutes hidden
 └─ vynkor-voice-worker            the speech engines; a crash there stays there
```

| Crate | What it does |
|---|---|
| `app-core` | the program: command line, kernel, link to the agent, chats and their local copy, devices, store, account, voice loop |
| `app-ui` | the window, drawn with Slint; `link` and `model` hold everything that is not drawing |
| `ipc-local` | messages between the program, its window and `vynkor-desktop ctl` over a local socket |
| `voice` | microphone → recognition → agent → speech → speaker |
| `voice-worker` | sherpa-onnx engines behind stdio, the only crate that links them |
| `platform` | tray, notifications, shortcut and paths of each system |
| `theme` | Material 3 colors from a file, a seed color or the system |
| `blocks` | home screen cards the assistant writes, and the checks on them |

The window never sees tokens or keys: it asks `app-core`, which holds them.
With the default speech engines the audio stays on the computer. With an
OpenAI-compatible speech server set in Settings, it goes to that server.

On a Mac an AppKit launcher owns the menu bar, the permissions and the shortcut,
see [packaging/macos/README.md](../packaging/macos/README.md).

More: [chat history](HISTORY.md) · [pairing a phone](PAIRING_AND_CLOUD.md) ·
[account](ACCOUNT.md) · [look](LOOK.md) · [theme](THEME.md) ·
[blocks](BLOCKS.md) · [languages](I18N.md)
