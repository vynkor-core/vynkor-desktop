#!/usr/bin/env bash
# Notarize an already Developer ID signed app. Run explicitly on a release Mac.
set -euo pipefail
if [[ $# -ne 3 || "$(uname -s)" != Darwin ]]; then
  printf 'usage on macOS: %s <signed Vynkor.app> <notarytool keychain profile> <new .zip or .dmg>\n' "$0" >&2
  exit 2
fi
app=$1
profile=$2
output=$3
[[ -d "$app" && ! -e "$output" && -d "$(dirname "$output")" ]] || {
  printf 'Need an existing app and a new .zip or .dmg path in an existing directory.\n' >&2
  exit 1
}
codesign --verify --deep --strict "$app"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ditto -c -k --sequesterRsrc --keepParent "$app" "$work/submission.zip"
xcrun notarytool submit "$work/submission.zip" --keychain-profile "$profile" --wait --output-format json >"$work/result.json"
python3 - "$work/result.json" <<'PY'
import json
import sys
with open(sys.argv[1]) as f:
    result = json.load(f)
if result.get("status") != "Accepted":
    sys.exit(f"Notarization {result.get('status', 'unknown')}, submission {result.get('id', 'unknown')}")
PY
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute "$app"
case $output in
  # the ticket is stapled to the app inside, so the image needs none of its own
  *.dmg) bash "$(dirname "$0")/dmg.sh" "$app" "$output" ;;
  *) ditto -c -k --sequesterRsrc --keepParent "$app" "$output" ;;
esac
