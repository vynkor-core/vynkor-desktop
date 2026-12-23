#!/usr/bin/env bash
# Compile the launcher alone and draw its windows into PNG files: a quick
# check of the Swift code that needs no Rust build. snapshot.sh <directory>
set -euo pipefail
[[ $# -eq 1 && "$(uname -s)" == Darwin ]] || { printf 'usage on macOS: %s <directory>\n' "$0" >&2; exit 2; }
source_dir=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1/en" "$1/ru"
out=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
flags=(-swift-version 5 -target "$(uname -m)-apple-macos13.0")
xcrun swiftc "${flags[@]}" -warnings-as-errors "$source_dir"/launcher/*.swift -o "$work/launcher"
xcrun swiftc "${flags[@]}" -D SNAPSHOT "$source_dir"/launcher/*.swift -o "$work/snapshot"
for language in en ru; do
  "$work/snapshot" -AppleLanguages "($language)" "$source_dir/Vynkor.icns" "$out/$language"
done
