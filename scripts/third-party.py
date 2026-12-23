#!/usr/bin/env python3
"""Write the license texts of everything inside the published programs.

    python3 scripts/third-party.py <output file>

THIRD_PARTY.md first (parts that are not Rust crates), then the fonts and
icons, then every crate the three programs link on this system with the
license files its package carries. The packaging scripts run this. Needs
cargo and the crates of Cargo.lock (cargo fetches them when missing).
"""

import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PROGRAMS = {"app-core", "app-ui", "vynkor-voice-worker"}
NAMES = ("licen", "copying", "notice", "unlicense", "copyright")
BAR = "=" * 78


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout


def linked(meta):
    """Packages reachable from the programs without dev and build dependencies."""
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = [p["id"] for p in meta["packages"] if p["name"] in PROGRAMS and p["source"] is None]
    if len(todo) != 3:
        sys.exit(f"expected 3 programs, found {len(todo)}")
    seen = set()
    while todo:
        node = todo.pop()
        if node in seen:
            continue
        seen.add(node)
        for dep in nodes[node]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    return seen


def license_files(package):
    folder = pathlib.Path(package["manifest_path"]).parent
    found = {p for p in folder.iterdir() if p.is_file() and p.name.lower().startswith(NAMES)}
    for sub in ("LICENSES", "license", "licenses"):
        if (folder / sub).is_dir():
            found |= {p for p in (folder / sub).iterdir() if p.is_file()}
    if package.get("license_file"):
        extra = folder / package["license_file"]
        if extra.is_file():
            found.add(extra)
    return sorted(found)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    host = next(l[6:] for l in subprocess.check_output(["rustc", "-vV"], text=True).splitlines() if l.startswith("host: "))
    meta = json.loads(cargo("metadata", "--format-version", "1", "--locked", "--filter-platform", host))
    keep = linked(meta)
    packages = sorted((p for p in meta["packages"] if p["id"] in keep and p["source"]), key=lambda p: (p["name"], p["version"]))

    out = [(ROOT / "THIRD_PARTY.md").read_text().rstrip()]
    for name in ("fonts/OFL-Onest.txt", "fonts/OFL-Unbounded.txt", "icons/LICENSE"):
        out += [BAR, name, "", (ROOT / "crates/app-ui/ui" / name).read_text(errors="replace").rstrip()]
    # the same text comes with hundreds of crates: print it once
    texts = {}
    out += [BAR, "Rust crates", ""]
    for p in packages:
        refs = []
        for path in license_files(p):
            text = path.read_text(errors="replace").strip()
            refs.append(texts.setdefault(text, len(texts) + 1))
        terms = p.get("license") or "see the text"
        numbers = ", ".join(f"[{r}]" for r in sorted(set(refs))) or "no text in the package"
        out.append(f"{p['name']} {p['version']}: {terms}; {numbers}; {p.get('repository') or 'https://crates.io/crates/' + p['name']}")
    for text, number in texts.items():
        out += ["", BAR, f"[{number}]", "", text]
    pathlib.Path(sys.argv[1]).write_text("\n".join(out) + "\n")
    print(f"{len(packages)} crates, {len(texts)} license texts: {sys.argv[1]}")


main()
