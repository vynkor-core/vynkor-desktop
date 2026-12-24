#!/usr/bin/env bash
# Offer published packages to the apps people already have (Settings, About).
#
#   packaging/publish-updates.sh <file or directory>...
#
# Run it on the maintainer's computer after the packages are on dl.vynkor.win
# (packaging/publish-r2.sh, packaging/macos/publish-r2.sh), with the same files.
# Until then only new downloads get the new version. gpg asks for the
# passphrase of the update key; the key never goes to CI, unlike the store's.
# Env: R2_* as publish-r2.sh; VYNKOR_UPDATE_KEY_GPG (~/.sign/vynkor_update.gpg).
# Needs rclone, curl, python3 with cryptography.
set -euo pipefail
[[ $# -gt 0 ]] || { sed -n '2,/^set/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2; }
: "${R2_ACCOUNT_ID:?}" "${R2_ACCESS_KEY_ID:?}" "${R2_SECRET_ACCESS_KEY:?}"
key=${VYNKOR_UPDATE_KEY_GPG:-$HOME/.sign/vynkor_update.gpg}
[[ -f $key ]] || { echo "error: no encrypted key at $key" >&2; exit 1; }
base=https://dl.vynkor.win/desktop
here=$(cd "$(dirname "$0")" && pwd)

files=()
for arg in "$@"; do
  if [[ -d $arg ]]; then
    for f in "$arg"/Vynkor-*.AppImage "$arg"/vynkor-desktop_*.deb "$arg"/Vynkor-*-macos-*.zip; do
      [[ -f $f ]] && files+=("$f")
    done
  else
    files+=("$arg")
  fi
done
[[ ${#files[@]} -gt 0 ]] || { echo "error: no packages in $*" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
code=$(curl -sS -o "$work/live.json" -w '%{http_code}' "$base/updates.json")
case $code in
  200) ;;
  404) : > "$work/live.json" ;; # the first time
  *) echo "error: updates.json: HTTP $code" >&2; exit 1 ;;
esac

gpg --quiet --decrypt "$key" | python3 "$here/sign-updates.py" "$work/live.json" "$work/updates.json" "${files[@]}"

# every app would fetch these: they must be there and be the signed ones
python3 - "$work/updates.json" <<'PY' > "$work/check"
import json, sys
for f in json.loads(json.load(open(sys.argv[1]))["payload"])["files"].values():
    print(f["sha256"], f["url"])
PY
while read -r want url; do
  echo "==> checking $url"
  got=$(curl -fsS "$url" | sha256sum | cut -d' ' -f1) || { echo "error: not published yet: $url" >&2; exit 1; }
  [[ $got == "$want" ]] || { echo "error: another file is published at $url" >&2; exit 1; }
done < "$work/check"

export RCLONE_CONFIG_R2_TYPE=s3 RCLONE_CONFIG_R2_PROVIDER=Cloudflare
export RCLONE_CONFIG_R2_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID" RCLONE_CONFIG_R2_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY"
export RCLONE_CONFIG_R2_ENDPOINT="https://$R2_ACCOUNT_ID.r2.cloudflarestorage.com" RCLONE_CONFIG_R2_NO_CHECK_BUCKET=true
rclone copyto "$work/updates.json" "r2:${R2_BUCKET:-vynkor-plugins}/desktop/updates.json" \
  --header-upload "Cache-Control: no-cache" --header-upload "Content-Type: application/json"
echo "published: $base/updates.json"
