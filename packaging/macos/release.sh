#!/usr/bin/env bash
# Build everything for macOS and leave one file on the Desktop:
#
#   ~/Desktop/Vynkor-<version>-macos.zip
#     Vynkor-<version>-macos-arm64.zip, .dmg     Apple Silicon
#     Vynkor-<version>-macos-x86_64.zip, .dmg    Intel
#     install.sh, README.txt, SHA256SUMS
#
#   bash packaging/macos/release.sh [--native] [--no-install]
#
# --native builds only for this Mac. At the end the build for this Mac is
# installed and opened, unless --no-install is given.
set -euo pipefail

say() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

both=true
install=true
for option in "$@"; do
  case $option in
    --native) both=false ;;
    --no-install) install=false ;;
    *) die "Usage: release.sh [--native] [--no-install]" ;;
  esac
done

[[ $(uname -s) == Darwin ]] || die "Run this on a Mac."
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
[[ ! -d "$HOME/.cargo/bin" ]] || export PATH="$HOME/.cargo/bin:$PATH"
version=$(awk '/^\[workspace.package\]/{section=1;next} /^\[/{section=0} section && /^version/ {gsub(/"/,"",$3); print $3; exit}' "$root/Cargo.toml")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "Could not read the version from Cargo.toml."

native=$(uname -m)
case $native in
  arm64) other=x86_64 other_target=x86_64-apple-darwin ;;
  x86_64) other=arm64 other_target=aarch64-apple-darwin ;;
  *) die "Unsupported Mac." ;;
esac

mkdir -p "$root/target"
work=$(mktemp -d "$root/target/macos-release.XXXXXX")
trap 'rm -rf "$work"' EXIT
name="Vynkor-$version-macos"
mkdir "$work/$name"

build() {
  bash "$here/build.sh" --arch "$1" "$work/$1" || return 1
  mv "$work/$1/$name-$1.zip" "$work/$1/$name-$1.dmg" "$work/$name/"
}

say "Building for this Mac ($native), the first time takes a while"
build "$native" || die "The build failed, see above."

missing=""
if "$both"; then
  say "Building for the other kind of Mac ($other)"
  if command -v rustup >/dev/null; then
    rustup target add "$other_target" || true
  fi
  # the build for this Mac is good without it
  build "$other" || missing=$other
fi

cp "$here/install.sh" "$work/$name/install.sh"
cat > "$work/$name/README.txt" <<EOF
Vynkor $version for macOS 14.2 and newer

Install: open Terminal, type "bash " with a space, drag install.sh from this
folder into the window and press Return. It picks the right build for this Mac,
puts Vynkor into Applications and opens it.

By hand: open the .dmg (arm64 is for Apple Silicon, x86_64 for Intel) and drag
Vynkor into Applications. The app is not notarized by Apple, so then run

    xattr -dr com.apple.quarantine /Applications/Vynkor.app

Source and help: https://github.com/vynkor-core/vynkor-desktop
Licenses: Vynkor.app/Contents/Resources/ThirdPartyLicenses.txt
EOF
(cd "$work/$name" && shasum -a 256 -- *.zip *.dmg > SHA256SUMS)

desktop="$HOME/Desktop"
[[ -d $desktop ]] || desktop=$HOME
ditto -c -k --norsrc --keepParent "$work/$name" "$work/$name.zip"
mv -f "$work/$name.zip" "$desktop/$name.zip"
say "Ready: $desktop/$name.zip"
[[ -z $missing ]] || say "WITHOUT the $missing build: it failed, see the messages above."

if "$install"; then
  bash "$here/install.sh" --file "$work/$name/$name-$native.zip"
fi
open -R "$desktop/$name.zip" || true
