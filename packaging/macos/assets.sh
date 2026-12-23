#!/usr/bin/env bash
# Redraw Vynkor.icns and dmg-background.png from their SVG sources.
# Needs rsvg-convert and python3; both results are committed.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for size in 32 64 128 256 512 1024; do
  rsvg-convert -w "$size" -h "$size" icon.svg -o "$work/$size.png"
done
rsvg-convert -w 1280 -h 800 -d 144 -p 144 dmg-background.svg -o "$work/background.png"
python3 - "$work" <<'PY'
from pathlib import Path
import struct, sys, zlib
work = Path(sys.argv[1])
# icon type -> pixels; the @2x types share pictures with the next size up
types = [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic13", 256), (b"ic08", 256),
         (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024)]
body = b""
for kind, size in types:
    png = (work / f"{size}.png").read_bytes()
    body += kind + struct.pack(">I", len(png) + 8) + png
Path("Vynkor.icns").write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)
# 144 dpi: Finder draws the 1280 px picture 640 pt wide
png = (work / "background.png").read_bytes()
chunks, at = [], 8
while at < len(png):
    size = struct.unpack(">I", png[at:at + 4])[0]
    chunks.append((png[at + 4:at + 8], png[at + 8:at + 8 + size]))
    at += size + 12
chunks = [c for c in chunks if c[0] != b"pHYs"]
chunks.insert(1, (b"pHYs", struct.pack(">IIB", 5669, 5669, 1)))
out = png[:8]
for kind, data in chunks:
    out += struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
Path("dmg-background.png").write_bytes(out)
PY
