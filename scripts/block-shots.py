#!/usr/bin/env python3
"""Pictures of the free-block presets for docs/BLOCKS.md.

Renders home with one block in «Today» through the ui_shot example, cuts the
block out and saves it to docs/img/blocks/. Needs Pillow and a built ui_shot:

    cargo build -p app-ui --example ui_shot
    python3 scripts/block-shots.py [path/to/ui_shot]
"""

import os
import pathlib
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "docs/img/blocks"
SCALE = 2
WIDTH, HEIGHT = 1280, 900
# the «Today» column at 1280 px: 420 px wide, 28 px from the right edge
COL = (832 - 10, 70, 1252 + 10, HEIGHT - 20)

PRESETS = ["clock", "day", "weather", "plans", "now-playing", "tasks",
           "battery", "news", "shortcuts", "photo", "forecast", "next-event",
           "notes", "computer", "sites"]
DARK = ["weather", "plans", "now-playing", "tasks"]
STYLES = ["plain", "tonal", "accent", "outline", "none"]


def shot(ui_shot, out, blocks, dark=False, card=None):
    with tempfile.TemporaryDirectory() as d:
        full = pathlib.Path(d) / "full.png"
        cmd = [ui_shot, "--blocks", blocks, "--width", str(WIDTH), "--height",
               str(HEIGHT), "--scale", str(SCALE), "--out", str(full)]
        if dark:
            cmd.append("--dark")
        if card:
            cmd += ["--card", card]
        subprocess.run(cmd, check=True)
        img = Image.open(full).convert("RGB")
    box = tuple(v * SCALE for v in COL)
    col = img.crop(box)
    bg = col.getpixel((2, 2))
    # the block ends at the first long run of plain background after it
    px = col.load()
    last, gap, bottom = None, 40 * SCALE, col.height
    for y in range(col.height):
        if any(px[x, y] != bg for x in range(0, col.width, 2)):
            last = y
        elif last is not None and y - last >= gap:
            break
    if last is not None:
        bottom = min(col.height, last + 1 + 10 * SCALE)
    col = col.crop((0, 0, col.width, bottom))
    col.quantize(colors=128, method=Image.Quantize.MEDIANCUT).save(out, optimize=True)
    print(out.relative_to(ROOT))


def main():
    ui_shot = sys.argv[1] if len(sys.argv) > 1 else str(
        pathlib.Path.home() / ".cache/vd-target/debug/examples/ui_shot")
    OUT.mkdir(parents=True, exist_ok=True)
    jobs = [(f"{p}.png", p, {}) for p in PRESETS]
    jobs += [(f"{p}-dark.png", p, {"dark": True}) for p in DARK]
    for s in STYLES:
        jobs.append((f"card-{s}.png", "battery", {"card": s}))
        jobs.append((f"card-{s}-dark.png", "battery", {"dark": True, "card": s}))
    with ThreadPoolExecutor(max(1, (os.cpu_count() or 2) - 2)) as pool:
        list(pool.map(lambda j: shot(ui_shot, OUT / j[0], j[1], **j[2]), jobs))


if __name__ == "__main__":
    main()
