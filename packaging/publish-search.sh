#!/usr/bin/env bash
# Offer the search services of this checkout to every app (Settings, Web search).
#
#   packaging/publish-search.sh
#
# Edit crates/app-core/src/search_list.json, get its tests green, then run this on the
# maintainer's computer. Apps look at the list when the page is opened, once a day.
# A service whose API the `search` plugin does not know needs a new plugin first: until
# then the app says so.
# gpg asks for the passphrase of the update key; the key never goes to CI.
# Env: R2_* as publish-r2.sh; VYNKOR_UPDATE_KEY_GPG (~/.sign/vynkor_update.gpg).
# Needs rclone, python3 with cryptography.
set -euo pipefail
[[ $# -eq 0 ]] || { sed -n '2,/^set/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }
: "${R2_ACCOUNT_ID:?}" "${R2_ACCESS_KEY_ID:?}" "${R2_SECRET_ACCESS_KEY:?}"
key=${VYNKOR_UPDATE_KEY_GPG:-$HOME/.sign/vynkor_update.gpg}
[[ -f $key ]] || { echo "error: no encrypted key at $key" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
[[ -z $(git -C "$here" status --porcelain -- ../crates/app-core/src/search_list.json) ]] || {
  echo "error: search_list.json has changes that are not committed" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
gpg --quiet --decrypt "$key" | python3 "$here/sign-search.py" "$work/search.json"

export RCLONE_CONFIG_R2_TYPE=s3 RCLONE_CONFIG_R2_PROVIDER=Cloudflare
export RCLONE_CONFIG_R2_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID" RCLONE_CONFIG_R2_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY"
export RCLONE_CONFIG_R2_ENDPOINT="https://$R2_ACCOUNT_ID.r2.cloudflarestorage.com" RCLONE_CONFIG_R2_NO_CHECK_BUCKET=true
rclone copyto "$work/search.json" "r2:${R2_BUCKET:-vynkor-plugins}/desktop/search.json" \
  --header-upload "Cache-Control: no-cache" --header-upload "Content-Type: application/json"
echo "published: https://dl.vynkor.win/desktop/search.json"
