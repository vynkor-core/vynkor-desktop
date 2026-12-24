# Vynkor Desktop on macOS

The preview connects to an existing Vynkor host or runs a local host. It uses
the same Rust core, Slint window and voice worker as Desktop on Linux.

`Vynkor.app` starts a small AppKit launcher (`launcher/*.swift`) that owns what
macOS ties to an app bundle: the menu bar, the setup and permissions windows,
pairing links, notifications, the login item and the global shortcut. The Rust
core is its child. The core reports the connection state and the chosen
shortcut as `@vynkor {json}` lines on stdout; the launcher calls it through
`vynkor-desktop ctl`. Everything else the core prints goes to
`~/Library/Logs/Vynkor/desktop.log`.

## Install without an Apple certificate

On the Mac, in a clone of this repository:

```sh
bash packaging/macos/install.sh
```

It checks the tools, builds, puts `Vynkor.app` into Applications and opens it.
Run it again to update: it quits the running app and replaces it, your data in
`~/Library/Application Support/vynkor` stays. macOS then asks for the
permissions again, because without a certificate they belong to one exact build.

To hand builds to others, run

```sh
bash packaging/macos/release.sh
```

It builds for Apple Silicon and Intel, leaves one archive on the Desktop,
`Vynkor-<version>-macos.zip`, with both zips, both disk images, the installer
and checksums, and installs the build for this Mac. `--native` skips the other
architecture, `--no-install` the installation.

To publish, unpack that archive and run `publish-r2.sh <its folder>`. People
then install it with

```sh
curl -fsSL https://dl.vynkor.win/desktop/macos/install.sh | bash
```

Files from `curl` carry no quarantine mark, so Gatekeeper lets the app start. A
disk image from a browser does carry it: after dragging the app, run
`xattr -dr com.apple.quarantine /Applications/Vynkor.app`. A Homebrew cask sets
the mark too, and the official cask repository takes only notarized apps.

An installed app updates itself from the next version on, see "Updates" in
[docs/GUIDE.md](../../docs/GUIDE.md). It gets a new version once
`packaging/publish-updates.sh` has signed it.

## Build and package on a Mac

Extract the Desktop source on the Mac. Install Xcode Command Line Tools
with `xcode-select --install`, stable Rust, Python 3.9 or later, and
`protoc` (for example `brew install protobuf`). Use a native Terminal on
Apple Silicon. Run the script from the Desktop source folder.

```sh
bash packaging/macos/build.sh
open dist/macos/Vynkor.app
```

It builds the Rust core, Slint UI and Sherpa voice worker, checks that the
packaged executables can start, and writes an ad-hoc-signed `Vynkor.app`, a zip
and a disk image for this architecture to `dist/macos`. Finder lays out the
disk image, so macOS may ask to let Terminal control it; after a refusal the
image is plain but works. Add `--test` to run workspace tests before the
release build and `--arch x86_64` or `--arch arm64` to build for the other kind
of Mac. The paths of the person who builds are kept out of the programs. Pass
another output directory to preserve earlier builds, for
example `bash packaging/macos/build.sh "$HOME/Desktop/Vynkor-preview"`. The
manual **macOS preview** workflow runs the same script with tests on Apple
Silicon and Intel. The first build needs network access for Cargo dependencies
and the native Sherpa runtime.

`snapshot.sh <directory>` compiles only the launcher and draws its windows into
PNG files, light and dark, in both languages. `assets.sh` redraws the icon and
the disk image background from their SVG sources (needs `rsvg-convert`).

An ad-hoc signature changes with every build, and macOS then asks for the
permissions again. A Developer ID signature keeps them.

For distributable builds, set `VYNKOR_MAC_SIGN_IDENTITY` to a Developer ID
Application signing identity. The packaging script signs the inner executables,
the window and the outer app. On a release Mac with a notarytool keychain
profile, use `notarize.sh Vynkor.app profile Vynkor.dmg` (or a `.zip`). The
preview workflow does not perform notarization or publish artifacts.

## Desktop voice

With the default Sherpa settings, the Desktop core starts downloading the
Russian Zipformer model for speech recognition and the Russian Piper Denis
voice for speech synthesis when it starts and the models are missing.
These model archives are shared across platforms. The native component is
the bundled voice worker, which links the Sherpa runtime for the current
Mac architecture. Build time fetches that runtime; the app downloads the
models at runtime. With the default config the model cache is under
`~/Library/Application Support/vynkor/data/desktop/models`.

The microphone button and menu-bar shortcut use the Desktop voice path.
A voice conversation also needs a configured agent on the current host.
The separately installed host voice plugins have their own compatibility
and model configuration.

## First launch and smoke tests

- Open Vynkor.app from Finder on a clean account. On the host, use Devices
  to create and copy a single-use link. Paste it in Vynkor on the Mac or open
  the link directly; an opened link fills the form and waits for a click. Check that a bad or expired ticket gives a retryable
  error and that pairing writes no host credentials before acceptance.
- Open the app a second time from Finder and from the menu bar. Verify
  that the same window opens. Send a chat message, approve a task, restart,
  then verify history and reconnect after sleep and network changes.
- Click the microphone, grant permission, say a short phrase and verify
  transcription and playback. Cancel a recording and verify no agent turn
  starts. Repeat with permission denied and with the default audio device changed.
- Hold **⇧⌥Space** to talk, or tap it to start and again to stop. Change it in
  Settings, turn it off in the menu bar. A combination another app holds is
  reported when you turn it on; the microphone button always works.
- Open **Permissions…** in the menu bar. Allow, refuse and revoke each one and
  check that the window follows. Exercise an app notification, such as a
  microphone failure, with permission granted and denied. Check dark mode, the
  system accent colour, Quit and startup again. The menu remains available when
  the Desktop window is closed.

## Local host preview

- In the first window, or later under **How This Mac Is Used…**, choose **Run on
  this Mac**. Complete base
  plugin installation and AI setup. The default gateway binds to loopback.
  To connect another device, configure an accessible TLS endpoint or the
  private relay as appropriate for the host. Verify the selected route and
  certificate on the phone.
- Use **Open at Login** to opt into the macOS login item. At logout or quit
  the launcher stops its core; check login, quit and restart on a real Mac.
- Install a task reminder with a deadline a few minutes ahead, restart before
  the deadline and check delivery and inbox. Verify that a completed task
  does not fire. Confirm that plugin updates preserve the Store ledger and
  that rollback can restore an earlier package.
- With the matching Mac plugin preview installed, test clipboard round trips
  with TextEdit, launching an app by bundle ID, and restoring an allowlisted
  file from Finder Trash. The clipboard and Trash providers use the Desktop
  launcher in the signed app.
- The Store uses the architecture-specific signed registry. The host preview
  needs a compatible registry to finish setup. It refuses archive installs
  with a foreign executable before replacing the installed tree.
- Local host plugins run with the signed-in user's privileges on macOS.
  The Linux sandbox is unavailable there. Review plugin permissions and use
  packages from the signed Store. A client can still manage host plugins
  with the appropriate device grants.

The bundle targets macOS 13 at compile time. Confirm the runtime minimum on
actual hardware, including the downloaded voice models and linked Sherpa
runtime. Native forwarding of remote task notifications to a separate
macOS client remains open.

Not available on a Mac: the Vynkor Relay connector with its "connect this
phone?" question, and the plugin sandbox.
