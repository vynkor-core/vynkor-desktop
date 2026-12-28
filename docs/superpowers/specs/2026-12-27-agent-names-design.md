# Calling agents by name

**Intent.** Say a name the person chose ("Джарвис"), hear a short sound, talk. Any name, and
several agents, each with its own. Nothing but the name wakes them. Works over noise and music,
and does not hear the computer's own sound.

**Not now.** Different permissions, voices or models per agent in the window (`ai` can be set in
the file); names in languages other than Russian and English (they get
the English model, untested); interrupting a spoken answer by name.

## Approaches

1. **The `speech` plugin looks for names, the app does the rest** (chosen). The plugin already
   owns speech on the kernel's side; the app already has the microphone, the talk and the sound.
2. Everything in the app's voice worker: no plugin needed, but other clients cannot use it.
3. Everything in the plugin, recording and talk included: a second voice loop beside the app's.

For the search itself: a streaming recognizer that is given the names as text. Ready-made wake
word engines were tried or read up on and do not fit: one trained model per word, English
pronunciation (0 of 18 Russian phrases), or a licence that forbids selling.

## How it works

- `voice::clean`: echo cancelling and noise suppression on every capture. On Linux the reference
  is what the speakers play (`parec`, or `pw-cat`); on a Mac there is none, only noise suppression.
- `app-core::ears`: while the voice loop rests and the mode is on, sends the cleaned sound (not
  the silence) to `speech` as a `names` stream and waits for `plugin.speech.stt_name_heard`.
- On a name: `VoiceCmd::Wake` hands the same microphone to the voice loop with what was said since
  the name, so "Джарвис, привет" works in one breath. Silence ends the talk quietly.
- `app-core::assistants`: the list in `desktop.local.yaml`. Each agent has its own chat session;
  its name and character go with every turn as `persona` (agent plugin 0.1.11 and later).
- Needs `speech` 0.2.7 or later. The app downloads the model for the speech language
  (English 17 MB, Russian 24 MB) and tells the plugin where it
  is (`STT_PLUGIN_NAMES_MODEL_DIR`), unless the person set a model of their own.

## Decisions

- Off until the person turns it on. Until a name is heard, sound stays on this computer.
- The search pauses while the agent listens, thinks or speaks.
- After an answer it listens a little without the name, as a tap does.
- The model follows the speech language: each hears names said in its own language only (the Russian
  one heard 0 of 24 English phrases). A name in the other alphabet is respelled.
- The plugin looks for every split of a name into the model's pieces: with one split the English
  model heard no "Jarvis" at all, with all of them 9 of 9.
- A name has at least 4 letters: shorter ones are heard inside other words.
