#!/usr/bin/env python3
"""After a change to a ready-made widget: raise its version and note it in history.json.

    scripts/widget-history.py

A widget whose code or spec is not the noted one gets the next version. A version that is
already in the published catalog must never change, so run this once per change you ship.
"""

import hashlib
import json
from pathlib import Path

presets = Path(__file__).resolve().parent.parent / "crates/blocks/presets"
noted = presets / "history.json"
history = json.loads(noted.read_text())
for folder in sorted(p for p in presets.iterdir() if p.is_dir()):
    code = (folder / "block.slint").read_bytes() + b"\0" + (folder / "block.json").read_bytes()
    now = hashlib.sha256(code).hexdigest()
    versions = history.setdefault(folder.name, {})
    last = max(map(int, versions), default=0)
    if versions.get(str(last)) == now:
        continue
    versions[str(last + 1)] = now
    meta = json.loads((folder / "widget.json").read_text())
    meta["version"] = last + 1
    (folder / "widget.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n")
    print(f"{folder.name}: version {last + 1}")
noted.write_text(json.dumps(history, indent=2) + "\n")
