#!/usr/bin/env bash
# Publish a release's files to Cloudflare R2, where the site's download links point:
#   desktop/v<version>/<files>                 every release, kept
#   desktop/latest/vynkor-desktop_amd64.deb    the newest, under names that never change
#   desktop/latest/Vynkor-x86_64.AppImage
#   desktop/latest/SHA256SUMS                  of the files above, by their latest names
#   desktop/latest.json                        {"version", "files": {name: url}}
# packaging/publish-r2.sh <version> <dir with the .deb, the .AppImage, SHA256SUMS>
# Env: R2_ACCOUNT_ID, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, R2_BUCKET (vynkor-plugins),
#      PUBLIC_BASE_URL (the bucket's public address, no trailing slash). Needs rclone ≥ 1.59.
set -euo pipefail
version=${1:?version}
dir=${2:?dir}
: "${R2_ACCOUNT_ID:?}" "${R2_ACCESS_KEY_ID:?}" "${R2_SECRET_ACCESS_KEY:?}" "${PUBLIC_BASE_URL:?}"
bucket=${R2_BUCKET:-vynkor-plugins}
export RCLONE_CONFIG_R2_TYPE=s3 RCLONE_CONFIG_R2_PROVIDER=Cloudflare
export RCLONE_CONFIG_R2_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID" RCLONE_CONFIG_R2_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY"
export RCLONE_CONFIG_R2_ENDPOINT="https://$R2_ACCOUNT_ID.r2.cloudflarestorage.com" RCLONE_CONFIG_R2_NO_CHECK_BUCKET=true

deb=$(ls "$dir"/vynkor-desktop_*_amd64.deb)
img=$(ls "$dir"/Vynkor-*-x86_64.AppImage)
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp "$deb" "$stage/vynkor-desktop_amd64.deb"
cp "$img" "$stage/Vynkor-x86_64.AppImage"
(cd "$stage" && sha256sum vynkor-desktop_amd64.deb Vynkor-x86_64.AppImage > SHA256SUMS)
base="$PUBLIC_BASE_URL/desktop/latest"
cat > "$stage/latest.json" <<JSON
{"version": "$version", "files": {
  "deb": "$base/vynkor-desktop_amd64.deb",
  "appimage": "$base/Vynkor-x86_64.AppImage",
  "sha256sums": "$base/SHA256SUMS"}}
JSON

# the versioned copy first, then latest: a half-done run never points latest at nothing
rclone copy --s3-no-check-bucket "$dir" "r2:$bucket/desktop/v$version/" --include "*.deb" --include "*.AppImage" --include SHA256SUMS
rclone copy "$stage" "r2:$bucket/desktop/latest/" --exclude latest.json --header-upload "Cache-Control: public, max-age=300"
rclone copyto "$stage/latest.json" "r2:$bucket/desktop/latest.json" --header-upload "Cache-Control: no-cache" --header-upload "Content-Type: application/json"
echo "published $version: $base/"
