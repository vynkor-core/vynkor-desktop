#!/usr/bin/env bash
# Offer the ready-made widgets of this checkout to every app (Store, Widgets).
#
#   packaging/publish-widgets.sh
#
# Run it on the maintainer's computer, on a clean main whose CI is green: the CI
# compiles every widget. Copies nobody changed move to the new versions by themselves.
# A widget that uses something new of the app needs "min_app" in its widget.json.
# gpg asks for the passphrase of the update key; the key never goes to CI.
# Env: R2_* as publish-r2.sh; VYNKOR_UPDATE_KEY_GPG (~/.sign/vynkor_update.gpg).
# Needs rclone, curl, python3 with cryptography.
set -euo pipefail
[[ $# -eq 0 ]] || { sed -n '2,/^set/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }
: "${R2_ACCOUNT_ID:?}" "${R2_ACCESS_KEY_ID:?}" "${R2_SECRET_ACCESS_KEY:?}"
key=${VYNKOR_UPDATE_KEY_GPG:-$HOME/.sign/vynkor_update.gpg}
[[ -f $key ]] || { echo "error: no encrypted key at $key" >&2; exit 1; }
url=https://dl.vynkor.win/desktop/widgets.json
here=$(cd "$(dirname "$0")" && pwd)
[[ -z $(git -C "$here" status --porcelain -- ../crates/blocks) ]] || {
  echo "error: crates/blocks has changes that are not committed" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
code=$(curl -sS -o "$work/live.json" -w '%{http_code}' "$url")
case $code in
  200) ;;
  404) : > "$work/live.json" ;; # the first time
  *) echo "error: widgets.json: HTTP $code" >&2; exit 1 ;;
esac

gpg --quiet --decrypt "$key" | python3 "$here/sign-widgets.py" "$work/live.json" "$work/widgets.json"

export RCLONE_CONFIG_R2_TYPE=s3 RCLONE_CONFIG_R2_PROVIDER=Cloudflare
export RCLONE_CONFIG_R2_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID" RCLONE_CONFIG_R2_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY"
export RCLONE_CONFIG_R2_ENDPOINT="https://$R2_ACCOUNT_ID.r2.cloudflarestorage.com" RCLONE_CONFIG_R2_NO_CHECK_BUCKET=true
rclone copyto "$work/widgets.json" "r2:${R2_BUCKET:-vynkor-plugins}/desktop/widgets.json" \
  --header-upload "Cache-Control: no-cache" --header-upload "Content-Type: application/json"
echo "published: $url"
