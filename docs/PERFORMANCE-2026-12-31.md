# Desktop idle rendering · 2026-12-31

Branch `perf/desktop-idle-orb`, baseline `847c907` (0.4.1).

## Goal

Keep speech feedback and controls responsive while reducing the cost of a visible but idle window. The release benchmark on the welcome page used 27.2% of one logical CPU with animations and 3.25% without them. The setup illustration is static. The animated Home orb remains underneath the opaque wizard.

## Plan

1. Measure unchanged and patched UI binaries built with identical settings, using the same app-core, renderer, language, resolution and disposable profile. Check the welcome page and idle Home separately.
2. Skip orb updates behind the wizard and on other screens. Limit idle movement to about 12 frames per second, preserving animation phase. Refresh immediately after navigation, style changes and speech transitions. Keep the 16 ms event loop, approvals, voice input and device polling unchanged.
3. Test frame scheduling, hidden windows, reduced motion, both orb styles and speech. Compare screenshots, CPU and proportional memory. Target less than 5% of one CPU on the release welcome page and at least 50% less CPU on idle Home.
4. If measurements warrant it, profile card allocation and polling separately. Check voice latency with real audio and repeat on macOS before changing platform defaults.

## First implementation and findings

The 16 ms window loop still drains IPC, processes controls, and handles approvals. Only the orb uses a separate clock. Inactive frames are at least 80 ms apart. With reduced motion enabled, the idle orb draws once. Hiding Home resets the clock. Listening, speaking and the first quiet frame are never throttled. Switching between the sphere and cookie also invalidates the previous frame.

The two UI binaries were built locally with the same dev profile. The command was `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --offline --locked -j 5 -p app-ui --bin vynkor-ui`. Each binary ran beside the same 0.4.1 release core and voice worker. The machine was an i7-4770HQ with eight logical CPUs running Linux. Each run used a fresh HOME, a separate D-Bus session, headless Cage at 1280 × 720, Russian locale, and `SLINT_BACKEND=winit-femtovg`. Default animations remained enabled.

Measure the UI process only. Let the welcome page settle for six seconds, sample CPU over six seconds, record PSS, select Later, wait two seconds and repeat the six-second sample on Home. Open Chats and return to Home. Repeat in the order below. CPU is expressed as a percentage of one logical CPU. PSS is in MiB.

| Run | Welcome CPU | Home CPU | Welcome PSS | Home PSS |
|---|---:|---:|---:|---:|
| Baseline 1 | 64.8% | 54.3% | 146.0 | 146.3 |
| Patched 1 | 6.7% | 19.3% | 147.2 | 147.4 |
| Patched 2 | 6.2% | 15.3% | 146.3 | 146.6 |
| Baseline 2 | 58.5% | 44.2% | 147.7 | 147.9 |

Mean UI CPU fell from 61.65% to 6.45% on Welcome (−89.5%) and from 49.25% to 17.30% on Home (−64.9%). Memory was effectively unchanged. The welcome and chat screenshots had identical hashes across all four runs. Home displayed the orb before and after visiting Chats.

The Home reduction exceeded the relative target. The release welcome target remains unverified. These are short dev-build samples and should only be compared within this table. Verify release CPU, battery impact, both themes on a physical display, and microphone response on hardware before shipping.

## Second pass · cards, widgets and background activity

- Home keeps the filtered order until the configured cards or the presence of a connection, reply or recent chat changes. Updating the latest chat title still works when the order stays the same. The free layout parses the saved layout once per pass.
- The block list is read once per scan. Slot metadata is checked after a scan, a card change or new block data. Live values are applied directly. Built-in time and theme updates keep their 500 ms cadence.
- The widget shelf builds previews incrementally. It refreshes the catalog on entry, language changes and the existing two-second rescan. Search still filters on each query change. Leaving the shelf drops its compiled preview cache and Slint factories. The plugin catalog also drops its duplicate comparison snapshot when leaving Store.
- Account polling reads the sign-in state directly. Balance and usage formatting runs on replies, language changes and at most once per clock second otherwise. Connection and busy indicators update immediately. Closed setup and settings panels skip their own view construction.
- A hidden chat no longer asks for history every ten seconds. Returning to Chats or Home triggers a refresh. The event subscription, approval handling, listening cues and ten-minute window unload deadline remain active.

### Functional checks

A local test socket served the same saved Chats screen to both binaries. After closing the window through a private Wayland compositor, the baseline sent one history request in 12 seconds and none within one second of restoration. The patched UI sent zero requests while hidden and one history request after Show. Injected state and level events exercised idle, listening and speaking on Home. This verifies rendering and IPC, without recording audio or invoking an AI provider.

The four binary tests and 160 library tests passed with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --offline --locked -j 1 -p app-ui --lib --bin vynkor-ui` (targets run separately). Formatting and whitespace checks passed. In four consecutive Widgets → Chats cycles the patched dev UI ended each visit to Chats at 192202, 192187, 192253 and 192270 KiB PSS. This short run shows a plateau. It cannot establish a long-term leak rate or a memory saving.

### Release comparison · 31 December 2026

The baseline was the published Linux 0.4.1 UI extracted from the verified AppImage. The candidate included both passes and was built with `cargo build --release --locked --offline -j 4 -p app-ui --bin vynkor-ui`. Core and voice worker came from that same AppImage in every run. The published binary was stripped and produced in a different build environment. Interpret small differences cautiously. This comparison measures the combined change and does not isolate each optimization.

On the same Linux setup as above, start the app with a fresh profile, wait four seconds, then navigate through Welcome → Later → Home → Store → Widgets → Chats → Widgets → Chats → hide → restore → Home. Allow two seconds to settle before each sample, plus two more for the first widget load. Sample only vynkor-ui for five seconds per visible screen and eleven seconds hidden. Take PSS at the end of each interval. Inspect the screenshots to confirm the requested screens. Use the order published, local, local, published.

| Screen | Published CPU | Candidate CPU | Published PSS (MiB) | Candidate PSS (MiB) |
|---|---:|---:|---:|---:|
| Welcome | 29.9% | 1.9% | 93.15 | 93.95 |
| Home | 19.2% | 4.4% | 93.40 | 94.25 |
| Widgets | 81.1% | 2.4% | 133.95 | 134.30 |
| Chats after Widgets | 2.3% | 1.2% | 138.00 | 134.40 |
| Hidden | 0.85% | 0.80% | 136.70 | 134.20 |

Both release CPU goals passed on this host. Welcome used 93.6% less UI CPU, Home 77.1% less and Widgets 97.0% less. Welcome and Chats each had identical screenshot hashes across all runs. The window reopened on Chats and returned to Home in all four runs. Hidden CPU was similar. PSS rose slightly on the first three screens and fell by 3.6 MiB on Chats after Widgets. Two samples per build do not establish a general memory improvement.

Before shipping, repeat on physical Linux and macOS displays, check dark mode, measure microphone-to-feedback latency, and test sustained battery use. The first-run missing action after skipping setup remains a separate issue.
