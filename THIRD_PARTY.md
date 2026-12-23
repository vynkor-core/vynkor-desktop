# Third-party software

The source in this repository is licensed under MIT or Apache-2.0, at your
option. The published programs also contain software by others, some of it
under the GNU General Public License, version 3. **The packages (.deb,
AppImage, Mac app) are therefore distributed as a whole under GPL-3.0.** Their
source is this repository at the tag of the release, with the Rust dependencies
pinned in `Cargo.lock`. The voice engines are not built here: `sherpa-onnx-sys`
links the prebuilt libraries of the
[sherpa-onnx release](https://github.com/k2-fsa/sherpa-onnx/releases) with the
same version number, and their source is in that project and its dependencies.

| Part | Where | License |
|---|---|---|
| [Slint](https://slint.dev) | the window | GPL-3.0-only, one of the licenses it offers |
| [eSpeak NG](https://github.com/espeak-ng/espeak-ng) | the voice worker | GPL-3.0-or-later |
| [piper-phonemize](https://github.com/rhasspy/piper-phonemize) | the voice worker | MIT |
| [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx), kaldi-decoder, kaldi-native-fbank, OpenFst, simple-sentencepiece | the voice worker | Apache-2.0 |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime) | the voice worker | MIT |
| [KISS FFT](https://github.com/mborgerding/kissfft) | the voice worker | BSD-3-Clause |
| [PortAudio](https://www.portaudio.com) | the voice worker | MIT |
| Onest and Unbounded | fonts of the window | OFL-1.1 |
| Material Symbols | icons of the window | Apache-2.0 |
| Rust crates | everywhere | listed in the file each package carries |

`scripts/third-party.py` writes that file with all the texts. It is
`/usr/share/doc/vynkor-desktop/copyright` in the .deb and the AppImage and
`Contents/Resources/ThirdPartyLicenses.txt` in the Mac app.

The voice models are not part of the packages. The app downloads them from the
sherpa-onnx releases on first use; each archive carries its own terms.
