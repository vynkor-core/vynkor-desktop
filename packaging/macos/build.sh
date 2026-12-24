#!/usr/bin/env bash
# Build and package Vynkor Desktop on a Mac, for this Mac or with --arch for the
# other kind. release.sh runs it for both.
set -euo pipefail

usage() {
  printf 'Usage: bash %s [--test] [--arch arm64|x86_64] [output-directory]\n' "$0"
}

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

run_tests=false
arch=$(uname -m)
while [[ $# -gt 0 ]]; do
  case $1 in
    --help|-h) usage; exit 0 ;;
    --test) run_tests=true; shift ;;
    --arch) arch=${2:-}; shift; [[ $# -eq 0 ]] || shift ;;
    *) break ;;
  esac
done
if [[ $# -gt 1 || ${1:-} == -* ]]; then
  usage >&2
  exit 2
fi

[[ $(uname -s) == Darwin ]] || die "Run this script on the Mac that will use Vynkor."
if [[ $(sysctl -n sysctl.proc_translated 2>/dev/null || true) == 1 ]]; then
  die "This Terminal is running under Rosetta. Open a native Terminal and retry."
fi
case $arch in
  arm64) target=aarch64-apple-darwin ;;
  x86_64) target=x86_64-apple-darwin ;;
  *) die "Unsupported Mac architecture: $arch" ;;
esac
native=false
[[ $arch != "$(uname -m)" ]] || native=true
"$native" || ! "$run_tests" || die "Tests run only for the architecture of this Mac."

xcode-select -p >/dev/null 2>&1 ||
  die "Install Apple's tools with xcode-select --install, then run this script again."
xcrun --find swiftc >/dev/null 2>&1 && xcrun --sdk macosx --show-sdk-path >/dev/null 2>&1 ||
  die "The selected Xcode tools must provide swiftc and the macOS SDK."
command -v python3 >/dev/null && python3 -c 'import sys; sys.exit(sys.version_info < (3, 9))' ||
  die "Python 3.9 or later is required."
command -v cargo >/dev/null && command -v rustc >/dev/null ||
  die "Install stable Rust from https://rustup.rs and open a new Terminal."
if [[ -n ${PROTOC:-} ]]; then
  [[ -x "$PROTOC" && "$PROTOC" == /* ]] || die "Set PROTOC to the full path of a protoc executable."
else
  command -v protoc >/dev/null || die "Install protoc, for example with brew install protobuf."
fi

root=$(cd "$(dirname "$0")/../.." && pwd)
[[ -f "$root/Cargo.toml" && -f "$root/Cargo.lock" ]] ||
  die "Extract the entire Desktop source archive and run packaging/macos/build.sh from it."
out=${1:-"$root/dist/macos"}
mkdir -p "$out"
out=$(cd "$out" && pwd)

version=$(awk '/^\[workspace.package\]/{section=1;next} /^\[/{section=0} section && /^version/ {gsub(/"/,"",$3); print $3; exit}' "$root/Cargo.toml")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "Could not read the Desktop version from Cargo.toml."
if [[ -e "$out/Vynkor.app" || -L "$out/Vynkor.app" ]] || compgen -G "$out/Vynkor-$version-macos-$arch.*" >/dev/null; then
  die "Output already exists in $out. Pass a new output directory for this build."
fi

export CARGO_TARGET_DIR="$root/target/macos-local"
export MACOSX_DEPLOYMENT_TARGET=13.0
cd "$root"
host=$(rustc -vV | sed -n 's/^host: //p')
if "$native"; then
  [[ $host == "$target" ]] ||
    die "The Rust toolchain host is $host. Install the native $target toolchain."
else
  [[ -d $(rustc --print sysroot)/lib/rustlib/$target/lib ]] ||
    die "Rust cannot build for $arch yet. Run: rustup target add $target"
fi

# Panics and logs name their source file. Without this the app would carry the
# name of whoever built it. The last matching prefix wins.
unit=$(printf '\037')
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/build"
CARGO_ENCODED_RUSTFLAGS+="$unit--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
CARGO_ENCODED_RUSTFLAGS+="$unit--remap-path-prefix=$root=/vynkor"
export CARGO_ENCODED_RUSTFLAGS
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=/build"
export CXXFLAGS="${CXXFLAGS:-} -ffile-prefix-map=$HOME=/build"

if "$run_tests"; then
  cargo test --locked --workspace --target "$target"
fi

printf 'Building Vynkor Desktop for %s.\n' "$target"
cargo build --locked --release --target "$target" \
  -p app-core -p app-ui -p vynkor-voice-worker

bins="$CARGO_TARGET_DIR/$target/release"
for binary in vynkor-desktop vynkor-ui vynkor-voice-worker; do
  if LC_ALL=C grep -aqF "$HOME/" "$bins/$binary"; then
    printf 'Warning: %s still contains paths of %s.\n' "$binary" "$HOME" >&2
  fi
done
# Detect a missing native speech runtime before assembling the Finder bundle.
# A build for the other kind of Mac starts only where Rosetta is installed.
if "$native" || arch "-$arch" /usr/bin/true 2>/dev/null; then
  "$bins/vynkor-desktop" --version
  "$bins/vynkor-voice-worker" --help >/dev/null
else
  printf 'Not started here: this Mac cannot run %s programs.\n' "$arch"
fi
VYNKOR_MAC_ARCH=$arch bash "$root/packaging/macos/package.sh" "$bins" "$out" "$version"
printf 'App: %s\n' "$out/Vynkor.app"
