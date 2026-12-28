#!/usr/bin/env python3
"""Write search.json, the signed list of services to search the web with.

    ... seed on stdin ... | sign-search.py <out>

It is crates/app-core/src/search_list.json, which the app also brings with it. Read by
crates/app-core/src/search_list.rs. The hex Ed25519 seed of the update key is read from
stdin and written nowhere. VYNKOR_UPDATE_KEY: another public key, for a trial.
"""

import json
import os
import re
import sys
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

# as in crates/update-list/src/lib.rs and crates/app-core/src/search_list.rs
UPDATE_KEY = "958811eb84e171c630325874f48ab2e18e099f1d206301eb2be60c7f2edb35f1"
PURPOSE = "vynkor-search-v1\n"
MAX_SIZE = 64 * 1024
LIST = Path(__file__).resolve().parent.parent / "crates/app-core/src/search_list.json"


def fail(why):
    sys.exit(f"error: {why}")


def main():
    if len(sys.argv) != 2:
        fail("usage: sign-search.py <out>")
    services = json.loads(LIST.read_text())["providers"]
    # the app leaves such an entry out without a word; its tests check the rest
    for s in services:
        if not s["link"].startswith("https://"):
            fail(f"{s['id']}: the link must be https")
        if s["kind"] == "key" and not re.fullmatch(r"SEARCH_(?!PLUGIN_)[A-Z0-9_]+_KEY", s["key_env"]):
            fail(f"{s['id']}: key_env must look like SEARCH_…_KEY")
        if s["kind"] == "key" and not re.fullmatch(r"([a-z0-9-]+\.)+[a-z]+", s.get("host", "")):
            fail(f"{s['id']}: host must be the name its API is at")
    if len({s["id"] for s in services}) != len(services):
        fail("two services have the same id")

    seed = "".join(sys.stdin.read().split())
    if not re.fullmatch(r"[0-9a-fA-F]{64}", seed):
        fail("no signing seed on stdin")
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(seed))
    raw = key.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    if raw.hex() != os.environ.get("VYNKOR_UPDATE_KEY", UPDATE_KEY):
        fail("this is not the update key, no app would accept the list")

    payload = json.dumps({"providers": services}, ensure_ascii=False, sort_keys=True)
    signature = key.sign((PURPOSE + payload).encode()).hex()
    text = json.dumps({"payload": payload, "signature": signature}, ensure_ascii=False) + "\n"
    if len(text.encode()) > MAX_SIZE:
        fail("the list is larger than the app takes")
    Path(sys.argv[1]).write_text(text)


main()
