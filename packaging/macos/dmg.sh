#!/usr/bin/env bash
# Put a finished Vynkor.app into a disk image with a link to Applications.
set -euo pipefail
if [[ $# -ne 2 || "$(uname -s)" != Darwin ]]; then
  printf 'usage on macOS: %s <Vynkor.app> <new .dmg>\n' "$0" >&2
  exit 2
fi
app=$1
output=$2
source_dir=$(cd "$(dirname "$0")" && pwd)
[[ -d "$app" && ! -e "$output" ]] || { printf 'Need an app and a new .dmg path.\n' >&2; exit 1; }

work=$(mktemp -d)
mount=""
cleanup() {
  [[ -z "$mount" ]] || hdiutil detach -quiet -force "$mount" || true
  rm -rf "$work"
}
trap cleanup EXIT
mkdir -p "$work/root/.background"
ditto "$app" "$work/root/Vynkor.app"
ln -s /Applications "$work/root/Applications"
cp "$source_dir/dmg-background.png" "$work/root/.background/background.png"
hdiutil create -quiet -srcfolder "$work/root" -volname Vynkor -fs HFS+ -format UDRW "$work/edit.dmg"
mount=$(hdiutil attach -readwrite -noverify -noautoopen "$work/edit.dmg" | sed -n 's|.*\(/Volumes/.*\)|\1|p' | tail -1)
[[ -d "$mount" ]] || { printf 'The disk image did not mount.\n' >&2; exit 1; }

# Finder writes the window layout. Without permission to control it, or on a Mac
# with no desktop session, the image still works and only looks plain.
layout() {
  # bash on macOS has no timeout(1)
  perl -e 'alarm 60; exec @ARGV' osascript - "$(basename "$mount")" <<'OSA'
on run argv
  tell application "Finder"
    tell disk (item 1 of argv)
      open
      set current view of container window to icon view
      set toolbar visible of container window to false
      set statusbar visible of container window to false
      set bounds of container window to {200, 160, 840, 588}
      set view to icon view options of container window
      set arrangement of view to not arranged
      set icon size of view to 112
      set text size of view to 13
      set background picture of view to file ".background:background.png"
      set position of item "Vynkor.app" of container window to {170, 190}
      set position of item "Applications" of container window to {470, 190}
      update without registering applications
      delay 2
      close
    end tell
  end tell
end run
OSA
}
layout >/dev/null || printf 'Finder did not lay out the disk image; it stays plain.\n' >&2
sync
for _ in 1 2 3 4 5; do
  hdiutil detach -quiet "$mount" && { mount=""; break; }
  sleep 2
done
[[ -z "$mount" ]] || { printf 'The disk image is busy.\n' >&2; exit 1; }
hdiutil convert -quiet "$work/edit.dmg" -format UDZO -imagekey zlib-level=9 -o "$output"
identity=${VYNKOR_MAC_SIGN_IDENTITY:--}
[[ $identity == - ]] || codesign --sign "$identity" --timestamp "$output"
hdiutil verify -quiet "$output"
