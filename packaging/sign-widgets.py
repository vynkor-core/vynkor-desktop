#!/usr/bin/env python3
"""Write widgets.json, the signed catalog of ready-made widgets.

    ... seed on stdin ... | sign-widgets.py <live widgets.json> <out>

It holds every widget of crates/blocks/presets. A version that is already in the live
catalog must be the same widget; scripts/widget-history.py raises versions.
Read by crates/app-core/src/widgets.rs. The hex Ed25519 seed of the update key is read
from stdin and written nowhere. VYNKOR_UPDATE_KEY: another public key, for a trial.
"""

import json
import os
import re
import sys
from pathlib import Path

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

# as in crates/update-list/src/lib.rs and crates/app-core/src/widgets.rs
UPDATE_KEY = "958811eb84e171c630325874f48ab2e18e099f1d206301eb2be60c7f2edb35f1"
PURPOSE = "vynkor-widgets-v1\n"
MAX_SIZE = 1024 * 1024
PRESETS = Path(__file__).resolve().parent.parent / "crates/blocks/presets"


def fail(why):
    sys.exit(f"error: {why}")


def widget(folder):
    return {
        **json.loads((folder / "widget.json").read_text()),
        "name": folder.name,
        "slint": (folder / "block.slint").read_text(),
        "spec": (folder / "block.json").read_text(),
    }


def main():
    if len(sys.argv) != 3:
        fail("usage: sign-widgets.py <live widgets.json> <out>")
    live, out = map(Path, sys.argv[1:])
    seed = "".join(sys.stdin.read().split())
    if not re.fullmatch(r"[0-9a-fA-F]{64}", seed):
        fail("no signing seed on stdin")
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(seed))
    public = key.public_key()
    raw = public.public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    if raw.hex() != os.environ.get("VYNKOR_UPDATE_KEY", UPDATE_KEY):
        fail("this is not the update key, no app would accept the catalog")

    old = {}
    if live.stat().st_size:
        signed = json.loads(live.read_text())
        try:
            public.verify(bytes.fromhex(signed["signature"]), (PURPOSE + signed["payload"]).encode())
        except InvalidSignature:
            fail("the published catalog has a wrong signature, look into it before publishing")
        old = {w["name"]: w for w in json.loads(signed["payload"])["widgets"]}

    widgets = [widget(p) for p in sorted(PRESETS.iterdir()) if p.is_dir()]
    for w in widgets:
        was = old.pop(w["name"], None)
        if was is None:
            print(f"{w['name']}: new, version {w['version']}", file=sys.stderr)
        elif w["version"] < was["version"]:
            fail(f"{w['name']}: version {was['version']} is already published")
        elif w["version"] > was["version"]:
            print(f"{w['name']}: {was['version']} -> {w['version']}", file=sys.stderr)
        elif (w["slint"], w["spec"]) != (was["slint"], was["spec"]):
            fail(f"{w['name']}: changed without a new version, run scripts/widget-history.py")
    for name in old:
        print(f"{name}: not offered any more, copies on home stay", file=sys.stderr)

    payload = json.dumps({"widgets": widgets}, ensure_ascii=False, sort_keys=True)
    signature = key.sign((PURPOSE + payload).encode()).hex()
    text = json.dumps({"payload": payload, "signature": signature}, ensure_ascii=False) + "\n"
    if len(text.encode()) > MAX_SIZE:
        fail("the catalog is larger than the app takes")
    out.write_text(text)


main()
