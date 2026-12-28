#!/usr/bin/env bash
# Put Vynkor into Applications on this Mac, without an Apple certificate.
#
#   bash packaging/macos/install.sh              build this source, install it
#   bash packaging/macos/install.sh --file X.zip install a finished build
#   bash install.sh                              next to finished builds, as in
#                                                the archive of release.sh
#   curl -fsSL https://dl.vynkor.win/desktop/macos/install.sh | bash
#                                                download the published build
#
# macOS blocks an app without a notarization only when it carries the
# quarantine mark. Browsers and Homebrew casks set it, curl and a local build
# do not, so this is the way in. Runs with the bash 3.2 of macOS.
set -euo pipefail

bundle_id=io.github.vynkor-core.Vynkor
base=${VYNKOR_DOWNLOADS:-https://dl.vynkor.win/desktop/macos/latest}
work=""
staged=""

say() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
cleanup() {
  [[ -z "$work" ]] || rm -rf "$work"
  [[ -z "$staged" ]] || rm -rf "$staged"
}

check_mac() {
  [[ $(uname -s) == Darwin ]] || die "This installs Vynkor on a Mac."
  [[ $(sysctl -n sysctl.proc_translated 2>/dev/null || true) != 1 ]] ||
    die "This Terminal runs under Rosetta. Open a native one and try again."
  local major minor
  IFS=. read -r major minor _ < <(sw_vers -productVersion)
  (( major > 14 || (major == 14 && ${minor:-0} >= 2) )) || die "Vynkor needs macOS 14.2 or later."
  case $(uname -m) in
    arm64|x86_64) arch=$(uname -m) ;;
    *) die "Unsupported Mac." ;;
  esac
}

build_tools() {
  if ! xcode-select -p >/dev/null 2>&1; then
    xcode-select --install || true
    die "Finish installing Apple's tools in the window that opened, then run this again."
  fi
  # a Rust installed a moment ago is not in PATH of this Terminal yet
  [[ ! -d "$HOME/.cargo/bin" ]] || export PATH="$HOME/.cargo/bin:$PATH"
  command -v cargo >/dev/null ||
    die "Rust is missing. Install it with: curl --proto '=https' -sSf https://sh.rustup.rs | sh"
  if [[ -z ${PROTOC:-} ]] && ! command -v protoc >/dev/null; then
    command -v brew >/dev/null ||
      die "protoc is missing. Install Homebrew (https://brew.sh), then run: brew install protobuf"
    say "Installing protoc with Homebrew"
    brew install protobuf
  fi
}

quit_running() {
  local app=$1 try
  running() { pgrep -f "$app/Contents/" >/dev/null 2>&1; }
  running || return 0
  say "Quitting the running Vynkor"
  pkill -TERM -f "$app/Contents/MacOS/VynkorLauncher" || true
  for try in $(seq 1 25); do
    running || return 0
    sleep 1
  done
  die "Vynkor is still running. Quit it from the menu bar and try again."
}

put_in_place() {
  local new=$1 folder=/Applications app old
  codesign --verify --deep --strict "$new" || die "The app is damaged: its signature does not match."
  lipo "$new/Contents/MacOS/vynkor-desktop" -verify_arch "$arch" || die "This build is for another kind of Mac."
  if [[ ! -w $folder ]]; then
    folder="$HOME/Applications"
    mkdir -p "$folder"
  fi
  app="$folder/Vynkor.app"
  # copy first: a full disk must not cost the version that works
  staged="$folder/.Vynkor-new-$$.app"
  ditto "$new" "$staged"
  xattr -dr com.apple.quarantine "$staged" 2>/dev/null || true
  quit_running "$app"
  if [[ -e $app ]]; then
    old="$work/previous.app"
    mv "$app" "$old"
    mv "$staged" "$app" || { mv "$old" "$app"; die "Could not replace $app."; }
    # Permissions belong to one exact build when there is no certificate. The
    # old entries would show as allowed in System Settings and not work.
    if codesign -dv "$app" 2>&1 | grep -q '^Signature=adhoc'; then
      tccutil reset All "$bundle_id" >/dev/null 2>&1 || true
      say "macOS will ask for the permissions again: this is a new build"
    fi
  else
    mv "$staged" "$app"
  fi
  staged=""
  say "Installed $app"
  open "$app"
}

main() {
  local file="" here="" zip expected actual
  case ${1:-} in
    "") ;;
    --file) file=${2:-}; [[ -f $file ]] || die "No such file: $file" ;;
    *) die "Usage: install.sh [--file Vynkor.zip]" ;;
  esac
  check_mac
  work=$(mktemp -d)
  trap cleanup EXIT
  # piped from curl there is no script file, so nothing to build
  if [[ -n ${BASH_SOURCE[0]:-} && -f ${BASH_SOURCE[0]} ]]; then
    here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
  fi

  if [[ -z $file && -n $here && ! -f $here/build.sh ]]; then
    for zip in "$here"/Vynkor-*-macos-"$arch".zip; do
      [[ ! -f $zip ]] || file=$zip
    done
  fi
  if [[ -z $file && -n $here && -f $here/build.sh ]]; then
    build_tools
    say "Building Vynkor, the first time takes a while"
    VYNKOR_MAC_SKIP_DMG=1 bash "$here/build.sh" "$work/build"
    put_in_place "$work/build/Vynkor.app"
    return
  fi

  if [[ -z $file ]]; then
    zip="Vynkor-macos-$arch.zip"
    say "Downloading $zip"
    curl -fL --proto '=https' --progress-bar "$base/$zip" -o "$work/$zip" ||
      die "There is no published build for this Mac ($arch) yet."
    curl -fsSL --proto '=https' "$base/$zip.sha256" -o "$work/sha256" || die "The checksum is missing."
    expected=$(cut -d' ' -f1 "$work/sha256")
    actual=$(shasum -a 256 "$work/$zip" | cut -d' ' -f1)
    [[ -n $expected && $expected == "$actual" ]] || die "The download is damaged. Try again."
    file="$work/$zip"
  fi
  mkdir "$work/unpacked"
  ditto -x -k "$file" "$work/unpacked"
  [[ -d $work/unpacked/Vynkor.app ]] || die "There is no Vynkor.app in $file."
  put_in_place "$work/unpacked/Vynkor.app"
}

# the whole script is read before anything runs, also through a pipe
main "$@"
