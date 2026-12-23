#!/usr/bin/env bash
# Publish Mac builds for the one-line installer:
#   desktop/macos/v<version>/<zip>                    every release, kept
#   desktop/macos/latest/Vynkor-macos-<arch>.zip      the newest, with .sha256
#   desktop/macos/install.sh
# packaging/macos/publish-r2.sh <dir with Vynkor-<version>-macos-<arch>.zip> [--dry-run]
# One architecture is enough; the other one stays as it was. Runs on a Mac and
# on Linux. Env as packaging/publish-r2.sh. Needs rclone.
set -euo pipefail
dir=${1:?directory with the zip}
dry=${2:-}
[[ -z $dry || $dry == --dry-run ]] || { printf 'unknown option: %s\n' "$dry" >&2; exit 2; }
: "${R2_ACCOUNT_ID:?}" "${R2_ACCESS_KEY_ID:?}" "${R2_SECRET_ACCESS_KEY:?}"
bucket=${R2_BUCKET:-vynkor-plugins}
root="r2:$bucket/desktop/macos"
here=$(cd "$(dirname "$0")" && pwd)
export RCLONE_CONFIG_R2_TYPE=s3 RCLONE_CONFIG_R2_PROVIDER=Cloudflare
export RCLONE_CONFIG_R2_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID" RCLONE_CONFIG_R2_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY"
export RCLONE_CONFIG_R2_ENDPOINT="https://$R2_ACCOUNT_ID.r2.cloudflarestorage.com" RCLONE_CONFIG_R2_NO_CHECK_BUCKET=true

sum() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
put() { rclone copyto "$1" "$root/$2" --header-upload "Cache-Control: $3" ${dry:+"$dry"}; }

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
found=0
for zip in "$dir"/Vynkor-*-macos-*.zip; do
  [[ -f $zip ]] || continue
  name=$(basename "$zip" .zip)
  [[ $name =~ ^Vynkor-([0-9]+\.[0-9]+\.[0-9]+)-macos-(arm64|x86_64)$ ]] ||
    { printf 'unexpected name: %s\n' "$name" >&2; exit 1; }
  version=${BASH_REMATCH[1]} latest="Vynkor-macos-${BASH_REMATCH[2]}.zip"
  sum "$zip" > "$stage/$latest.sha256"
  put "$zip" "v$version/$name.zip" "public, max-age=300"
  put "$zip" "latest/$latest" "public, max-age=300"
  put "$stage/$latest.sha256" "latest/$latest.sha256" "public, max-age=300"
  found=1
done
[[ $found == 1 ]] || { printf 'no Vynkor-<version>-macos-<arch>.zip in %s\n' "$dir" >&2; exit 1; }
put "$here/install.sh" install.sh "public, max-age=300"
printf 'curl -fsSL %s/desktop/macos/install.sh | bash\n' "${PUBLIC_BASE_URL:-https://dl.vynkor.win}"
