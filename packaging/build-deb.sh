#!/usr/bin/env bash
# Build vynkor-desktop_<version>_<arch>.deb from release binaries.
#
#   packaging/build-deb.sh <version> <dir with the 4 binaries> <out dir>
#
# Depends is computed by dpkg-shlibdeps from the binaries, so build on the
# oldest distro you want to support (CI: ubuntu-22.04).
set -euo pipefail
version="$1"; bins="$2"; out="$3"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
app_id=io.github.vynkor_core.Vynkor
arch="$(dpkg --print-architecture)"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
pkg="$work/vynkor-desktop"
for b in vynkor-desktop vynkor-ui vynkor-voice-worker; do
    install -Dm755 "$bins/$b" "$pkg/usr/bin/$b"
done
# runs as root to install the next version (crates/update-list)
helper="$pkg/usr/lib/vynkor-desktop/install-update"
install -Dm755 "$bins/vynkor-install-update" "$helper"
install -Dm644 "$here/$app_id.policy" "$pkg/usr/share/polkit-1/actions/$app_id.policy"
install -Dm644 "$here/$app_id.desktop" "$pkg/usr/share/applications/$app_id.desktop"
install -Dm644 "$here/$app_id.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
mkdir -p "$pkg/usr/share/doc/vynkor-desktop"
python3 "$here/../scripts/third-party.py" "$pkg/usr/share/doc/vynkor-desktop/copyright"

# dpkg-shlibdeps wants a debian/control next to it
mkdir -p "$work/debian"
printf 'Source: vynkor-desktop\n\nPackage: vynkor-desktop\nArchitecture: any\n' > "$work/debian/control"
depends="$(cd "$work" && dpkg-shlibdeps -O "$pkg"/usr/bin/* "$helper" 2>/dev/null | sed -n 's/^shlibs:Depends=//p')"

mkdir -p "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CTRL
Package: vynkor-desktop
Version: $version
Section: utils
Priority: optional
Architecture: $arch
Maintainer: vynkor-core <vynkor-core@users.noreply.github.com>
Homepage: https://github.com/vynkor-core/vynkor-desktop
Depends: $depends
Recommends: pkexec | policykit-1, pulseaudio-utils | pipewire-bin
Description: Vynkor desktop app
 Voice assistant and plugin kernel in one app: runs the Vynkor kernel with
 its plugins (host) or connects to another host (client). Chat, voice,
 plugin store, tray.
CTRL
# AppArmor: not shipped in /etc itself, because older AppArmor (Ubuntu 22.04, Debian 12)
# cannot parse it and would complain on every boot
install -Dm644 "$here/apparmor" "$pkg/usr/share/vynkor-desktop/apparmor"
cat > "$pkg/DEBIAN/postinst" <<'POST'
#!/bin/sh
set -e
if [ "$1" = configure ] && [ -e /etc/apparmor.d/abi/4.0 ]; then
    cp /usr/share/vynkor-desktop/apparmor /etc/apparmor.d/vynkor-desktop
    if [ -d /sys/kernel/security/apparmor ] && command -v apparmor_parser >/dev/null; then
        apparmor_parser -r /etc/apparmor.d/vynkor-desktop || true
    fi
fi
POST
cat > "$pkg/DEBIAN/postrm" <<'POST'
#!/bin/sh
set -e
if [ "$1" = remove ] || [ "$1" = purge ]; then
    if [ -e /etc/apparmor.d/vynkor-desktop ]; then
        if command -v apparmor_parser >/dev/null; then
            apparmor_parser -R /etc/apparmor.d/vynkor-desktop 2>/dev/null || true
        fi
        rm -f /etc/apparmor.d/vynkor-desktop
    fi
    rm -rf /var/cache/vynkor-desktop
fi
POST
chmod 755 "$pkg/DEBIAN/postinst" "$pkg/DEBIAN/postrm"

mkdir -p "$out"
dpkg-deb --build --root-owner-group "$pkg" "$out/vynkor-desktop_${version}_${arch}.deb"
