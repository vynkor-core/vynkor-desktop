# Contributing

Thanks for looking. For anything larger than a fix, open an issue first.

## Where things live

| Change | Place |
|---|---|
| the window, tray, voice, setup, store screens | this repository, see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| plugin supervision, permissions, `vyn` | [vynkor](https://github.com/vynkor-core/vynkor) |
| what the assistant can do | [vynkor-plugins](https://github.com/vynkor-core/vynkor-plugins) |
| installing plugins, signatures, `vynm` | [vynkor-manager](https://github.com/vynkor-core/vynkor-manager) |

## Setup

Stable Rust and `protoc`. On Debian and Ubuntu also:

```sh
sudo apt install pkg-config protobuf-compiler libdbus-1-dev libasound2-dev \
  libfontconfig1-dev libxkbcommon-dev libwayland-dev libx11-dev
```

macOS: [packaging/macos/README.md](packaging/macos/README.md).

## Before a pull request

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
```

- Branch from `main`, open the pull request into `main`. Merges are squashed.
- New behavior comes with a test. A change you can see comes with a picture:
  `cargo run -p app-ui --example ui_shot -- --screen 1 --out chats.png` draws a
  screen with sample data, without a running app.
- Every text of the window is `@tr("…")` with a Russian translation, see
  [docs/I18N.md](docs/I18N.md).
- Conventional commits: `feat(voice): …`, `fix(store): …`, `docs: …`.
- Comments are short and say why, the code already says what.

## Security problems

Never in a public issue, see [SECURITY.md](SECURITY.md).

## License

By contributing you agree that your work is licensed under
[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at the user's option.
