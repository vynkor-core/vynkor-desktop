#!/usr/bin/env bash
# Build Vynkor-<version>-x86_64.AppImage from release binaries.
#
#   packaging/build-appimage.sh <version> <dir with the 3 binaries> <out dir>
#
# Needs LINUXDEPLOY and APPIMAGETOOL (paths to their AppImages). Shared libs
# the binaries need, beyond the base system (glibc, X/Wayland, audio), are
# copied in by linuxdeploy. Build on an old distro (CI: ubuntu-22.04).
set -euo pipefail
version="$1"; bins="$2"; out="$3"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
app_id=io.github.vynkor_core.Vynkor
: "${LINUXDEPLOY:?path to linuxdeploy-x86_64.AppImage}"
: "${APPIMAGETOOL:?path to appimagetool-x86_64.AppImage}"
# runners have no FUSE
export APPIMAGE_EXTRACT_AND_RUN=1

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
appdir="$work/AppDir"
for b in vynkor-desktop vynkor-ui vynkor-voice-worker; do
    install -Dm755 "$bins/$b" "$appdir/usr/bin/$b"
done
install -Dm644 "$here/$app_id.desktop" "$appdir/usr/share/applications/$app_id.desktop"
install -Dm644 "$here/$app_id.svg" "$appdir/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
mkdir -p "$appdir/usr/share/doc/vynkor-desktop"
python3 "$here/../scripts/third-party.py" "$appdir/usr/share/doc/vynkor-desktop/copyright"

# libraries only; the AppRun below replaces linuxdeploy's
"$LINUXDEPLOY" --appdir "$appdir" \
    --executable "$appdir/usr/bin/vynkor-desktop" \
    --executable "$appdir/usr/bin/vynkor-ui" \
    --executable "$appdir/usr/bin/vynkor-voice-worker" \
    --desktop-file "$appdir/usr/share/applications/$app_id.desktop" \
    --icon-file "$appdir/usr/share/icons/hicolor/scalable/apps/$app_id.svg"

rm -f "$appdir/AppRun"
cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
# double-click = open the window (starting the app if needed);
# with arguments it is the plain cli: `Vynkor.AppImage ctl status`
here="$(dirname "$(readlink -f "$0")")"
[ "$#" -eq 0 ] && set -- open
exec "$here/usr/bin/vynkor-desktop" "$@"
RUN
chmod 755 "$appdir/AppRun"

mkdir -p "$out"
ARCH=x86_64 VERSION="$version" "$APPIMAGETOOL" --no-appstream "$appdir" "$out/Vynkor-$version-x86_64.AppImage"
