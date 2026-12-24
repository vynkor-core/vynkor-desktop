#!/usr/bin/env python3
"""Write updates.json, the signed list the app updates itself from.

    ... seed on stdin ... | sign-updates.py <live updates.json> <out> <file>...

Each file is a finished package, known by its name:
    Vynkor-<version>-x86_64.AppImage        vynkor-desktop_<version>_amd64.deb
    Vynkor-<version>-macos-<arch>.zip
Packages that are not named keep their entry from the live list, whose
signature must be good. The format is read by crates/app-core/src/updates.rs.
The hex Ed25519 seed of the update key is read from stdin and written nowhere.
"""

import hashlib
import json
import re
import sys
from pathlib import Path

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

# as in crates/app-core/src/updates.rs
UPDATE_KEY = "958811eb84e171c630325874f48ab2e18e099f1d206301eb2be60c7f2edb35f1"
PURPOSE = "vynkor-desktop-update-v1\n"
BASE = "https://dl.vynkor.win/desktop"
VERSION = r"(\d+\.\d+\.\d+)"
KINDS = [
    (rf"Vynkor-{VERSION}-x86_64\.AppImage", "linux-x86_64-appimage", "v{}"),
    (rf"vynkor-desktop_{VERSION}_amd64\.deb", "linux-x86_64-deb", "v{}"),
    (rf"Vynkor-{VERSION}-macos-arm64\.zip", "macos-arm64", "macos/v{}"),
    (rf"Vynkor-{VERSION}-macos-x86_64\.zip", "macos-x86_64", "macos/v{}"),
]


def fail(why):
    sys.exit(f"error: {why}")


def entry(path):
    for pattern, key, folder in KINDS:
        if m := re.fullmatch(pattern, path.name):
            with path.open("rb") as f:
                digest = hashlib.file_digest(f, "sha256").hexdigest()
            return key, {
                "version": m[1],
                "url": f"{BASE}/{folder.format(m[1])}/{path.name}",
                "size": path.stat().st_size,
                "sha256": digest,
            }
    fail(f"not a release package: {path.name}")


def main():
    if len(sys.argv) < 4:
        fail("usage: sign-updates.py <live updates.json> <out> <file>...")
    live, out, files = Path(sys.argv[1]), Path(sys.argv[2]), map(Path, sys.argv[3:])
    seed = "".join(sys.stdin.read().split())
    if not re.fullmatch(r"[0-9a-fA-F]{64}", seed):
        fail("no signing seed on stdin")
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(seed))
    public = key.public_key()
    raw = public.public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    if raw.hex() != UPDATE_KEY:
        fail("this is not the update key, no app would accept the list")

    listed = {}
    if live.stat().st_size:
        old = json.loads(live.read_text())
        try:
            public.verify(bytes.fromhex(old["signature"]), (PURPOSE + old["payload"]).encode())
        except InvalidSignature:
            fail("the published list has a wrong signature, look into it before publishing")
        listed = json.loads(old["payload"])["files"]

    def number(v):
        return tuple(map(int, v.split(".")))

    for name, new in map(entry, files):
        if name in listed and number(new["version"]) < number(listed[name]["version"]):
            fail(f"{name}: {listed[name]['version']} is already published")
        listed[name] = new
        print(f"{name}: {new['version']}", file=sys.stderr)
    payload = json.dumps({"files": listed}, sort_keys=True)
    signature = key.sign((PURPOSE + payload).encode()).hex()
    out.write_text(json.dumps({"payload": payload, "signature": signature}) + "\n")


main()
