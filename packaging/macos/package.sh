#!/usr/bin/env bash
# Assemble Vynkor.app from native Release binaries. Run on macOS.
set -euo pipefail

if [[ $# -ne 3 ]]; then
  printf 'usage: %s <release binaries directory> <output directory> <version>\n' "$0" >&2
  exit 2
fi
bins=$1
out=$2
version=$3
source_dir=$(cd "$(dirname "$0")" && pwd)
[[ $(uname -s) == Darwin ]] || { printf 'Packaging requires macOS and Xcode tools.\n' >&2; exit 1; }
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { printf 'Invalid bundle version.\n' >&2; exit 1; }
case ${VYNKOR_MAC_ARCH:-$(uname -m)} in
  arm64) arch=arm64 ;;
  x86_64) arch=x86_64 ;;
  *) printf 'Unsupported Mac architecture.\n' >&2; exit 1 ;;
esac
minimum=14.2
mkdir -p "$out"
[[ ! -e "$out/Vynkor.app" ]] || { printf 'Output already contains Vynkor.app.\n' >&2; exit 1; }
archive="$out/Vynkor-$version-macos-$arch.zip"
image="$out/Vynkor-$version-macos-$arch.dmg"
[[ ! -e "$archive" && ! -e "$image" ]] || { printf 'Output archive already exists.\n' >&2; exit 1; }

work=$(mktemp -d "$out/.vynkor-package.XXXXXX")
trap 'rm -rf "$work"' EXIT
bundle="$work/Vynkor.app"
ui="$bundle/Contents/Helpers/Vynkor UI.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources" "$ui/Contents/MacOS" "$ui/Contents/Resources"
install -m 0644 "$source_dir/Vynkor.icns" "$bundle/Contents/Resources/Vynkor.icns"
install -m 0644 "$source_dir/Vynkor.icns" "$ui/Contents/Resources/Vynkor.icns"
python3 "$source_dir/../../scripts/third-party.py" "$bundle/Contents/Resources/ThirdPartyLicenses.txt"

for executable in vynkor-desktop vynkor-ui vynkor-voice-worker; do
  [[ -x "$bins/$executable" ]] || { printf 'Missing executable: %s\n' "$executable" >&2; exit 1; }
  lipo "$bins/$executable" -verify_arch "$arch"
done
install -m 0755 "$bins/vynkor-desktop" "$bundle/Contents/MacOS/vynkor-desktop"
install -m 0755 "$bins/vynkor-voice-worker" "$bundle/Contents/MacOS/vynkor-voice-worker"
install -m 0755 "$bins/vynkor-ui" "$ui/Contents/MacOS/vynkor-ui"
xcrun swiftc -swift-version 5 -O -target "$arch-apple-macos$minimum" \
  "$source_dir"/launcher/*.swift -o "$bundle/Contents/MacOS/VynkorLauncher"

python3 - "$bundle" "$ui" "$version" "$minimum" <<'PY'
from pathlib import Path
import plistlib
import sys

root, ui, version, minimum = sys.argv[1:]
identifier = "io.github.vynkor-core.Vynkor"
base = dict(
    CFBundleName="Vynkor",
    CFBundleDisplayName="Vynkor",
    CFBundlePackageType="APPL",
    CFBundleShortVersionString=version,
    CFBundleVersion=version,
    LSMinimumSystemVersion=minimum,
    NSHighResolutionCapable=True,
    CFBundleIconFile="Vynkor",
    CFBundleDevelopmentRegion="en",
    CFBundleLocalizations=["en", "ru"],
    LSApplicationCategoryType="public.app-category.productivity",
)
# macOS shows these when it asks; without a text it kills the program that asks.
# Plugins run as children of Vynkor.app, so theirs belong here too.
purposes = dict(
    NSMicrophoneUsageDescription="Vynkor listens while you talk to it.",
    NSAudioCaptureUsageDescription="Vynkor takes the sound of the speakers out of what the microphone hears. It is not recorded.",
    NSAppleEventsUsageDescription="Vynkor controls apps you ask it to, such as Music.",
    NSBluetoothAlwaysUsageDescription="Vynkor connects your Bluetooth devices when you ask.",
    NSLocationUsageDescription="macOS hides Wi-Fi names without this. Vynkor does not use where you are.",
    NSLocationWhenInUseUsageDescription="macOS hides Wi-Fi names without this. Vynkor does not use where you are.",
)
russian = dict(
    NSMicrophoneUsageDescription="Vynkor слушает, пока вы с ним говорите.",
    NSAudioCaptureUsageDescription="Vynkor убирает звук колонок из того, что слышит микрофон. Он не записывается.",
    NSAppleEventsUsageDescription="Vynkor управляет приложениями по вашей просьбе, например «Музыкой».",
    NSBluetoothAlwaysUsageDescription="Vynkor подключает устройства Bluetooth по вашей просьбе.",
    NSLocationUsageDescription="Без этого macOS скрывает имена сетей Wi-Fi. Где вы находитесь, Vynkor не использует.",
    NSLocationWhenInUseUsageDescription="Без этого macOS скрывает имена сетей Wi-Fi. Где вы находитесь, Vynkor не использует.",
)
entries = [
    (root, dict(CFBundleIdentifier=identifier, CFBundleExecutable="VynkorLauncher",
                LSUIElement=True, CFBundleURLTypes=[dict(CFBundleURLName=identifier,
                                                       CFBundleURLSchemes=["vynkor"])])),
    (ui, dict(CFBundleIdentifier=identifier + ".ui", CFBundleExecutable="vynkor-ui")),
]
for path, extra in entries:
    with (Path(path) / "Contents/Info.plist").open("wb") as handle:
        plistlib.dump(base | purposes | extra, handle)
strings = Path(root) / "Contents/Resources/ru.lproj"
strings.mkdir()
with (strings / "InfoPlist.strings").open("wb") as handle:
    plistlib.dump(russian, handle)
PY

plutil -lint "$bundle/Contents/Info.plist" "$ui/Contents/Info.plist"
identity=${VYNKOR_MAC_SIGN_IDENTITY:--}
flags=(--force --sign "$identity")
if [[ $identity != - ]]; then
  flags+=(--timestamp --options runtime)
fi
codesign "${flags[@]}" --entitlements "$source_dir/app.entitlements" "$bundle/Contents/MacOS/vynkor-desktop"
codesign "${flags[@]}" "$bundle/Contents/MacOS/vynkor-voice-worker"
codesign "${flags[@]}" --entitlements "$source_dir/app.entitlements" "$ui"
codesign "${flags[@]}" --entitlements "$source_dir/app.entitlements" "$bundle"
codesign --verify --deep --strict "$bundle"
ditto -c -k --sequesterRsrc --keepParent "$bundle" "$work/bundle.zip"
mv "$bundle" "$out/Vynkor.app"
mv "$work/bundle.zip" "$archive"
printf '%s\n' "$archive"
# Finder lays out the image and macOS asks about that; install.sh needs none
if [[ -z ${VYNKOR_MAC_SKIP_DMG:-} ]]; then
  bash "$source_dir/dmg.sh" "$out/Vynkor.app" "$image"
  printf '%s\n' "$image"
fi
