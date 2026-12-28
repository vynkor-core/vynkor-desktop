# Vynkor Desktop

An assistant that runs on your own computer. Talk to it or write to it; it works
through plugins you choose, asks before it does something risky, and keeps your
chats on your machine. Run it on this computer, or connect to one that already
runs it at home or on a server.

[Website](https://vynkor.win) ·
[What's new](https://vynkor.win/changelog) ·
[FAQ](https://vynkor.win/faq) ·
[Report a problem](https://github.com/vynkor-core/vynkor-desktop/issues)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/home-dark.png">
  <img src="docs/img/home.png" alt="The home screen, drawn with sample data">
</picture>

## Install

**Linux** (x86_64, Ubuntu 22.04 and newer or anything as recent):

- [vynkor-desktop_amd64.deb](https://dl.vynkor.win/desktop/latest/vynkor-desktop_amd64.deb):
  `sudo apt install ./vynkor-desktop_amd64.deb`
- [Vynkor-x86_64.AppImage](https://dl.vynkor.win/desktop/latest/Vynkor-x86_64.AppImage):
  `chmod +x Vynkor-x86_64.AppImage`, then run it. On Ubuntu 24.04 and newer take the .deb:
  AppArmor there keeps an AppImage from sandboxing plugins, and they do not start
- [checksums](https://dl.vynkor.win/desktop/latest/SHA256SUMS)

**macOS 14.2 and newer** is a preview without a published build. Build and install
it with one command, no Apple certificate needed:
[packaging/macos/README.md](packaging/macos/README.md).

The window opens and walks through the setup: the role of this computer, the
basic plugins, then an AI. That can be Vynkor AI with an account, your own key
for an OpenAI-compatible service, or a local Ollama.

## What leaves your computer

- Your messages, with the context the assistant needs, go to the AI you chose.
  With Ollama on this computer they stay here.
- Speech is recognised and spoken on this computer unless you set a speech
  server in Settings. The speech models for your language are downloaded when you choose it.
- The plugin store is read from `dl.vynkor.win`. Every plugin's signature is
  checked before it is installed.
- Plugins you install talk to their own services, such as the weather one.
- An account is optional.

## Build

Stable Rust and `protoc`; the system packages are in
[CONTRIBUTING.md](CONTRIBUTING.md).

```sh
cargo build --workspace
./target/debug/vynkor-desktop open
```

## Documentation

[Guide](docs/GUIDE.md) · [Architecture](docs/ARCHITECTURE.md) ·
[Look](docs/LOOK.md) · [Theme](docs/THEME.md) ·
[Home screen blocks](docs/BLOCKS.md) · [Chat history](docs/HISTORY.md) ·
[Phones and the relay](docs/PAIRING_AND_CLOUD.md) ·
[Account](docs/ACCOUNT.md) · [Contributing](CONTRIBUTING.md) ·
[Security](SECURITY.md)

## Related

[vynkor](https://github.com/vynkor-core/vynkor), the kernel ·
[vynkor-plugins](https://github.com/vynkor-core/vynkor-plugins) ·
[Vynkor Orb](https://github.com/vynkor-core/vynkor-client-android), the Android app

## License

The source is licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE),
at your option. The published packages include GPL-3.0 parts and are distributed
as a whole under GPL-3.0, see [THIRD_PARTY.md](THIRD_PARTY.md).
