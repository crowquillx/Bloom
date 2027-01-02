#!/usr/bin/env python3
"""Writes the licence texts of every crate that is linked into Bloom.

Run it after Cargo.lock changed: scripts/collect-crate-licenses.py
"""

import json
import pathlib
import re
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "packaging" / "CRATE-LICENSES.txt"
TARGETS = ["x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]
NAMES = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)", re.I)


def linked(target):
    """The packages Bloom needs at run time on `target`, by id."""
    data = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
        cwd=ROOT, check=True, capture_output=True, text=True).stdout)
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    todo = [p["id"] for p in data["packages"] if p["name"] == "bloom" and p["id"] in data["workspace_members"]]
    seen = set()
    while todo:
        package = todo.pop()
        if package in seen:
            continue
        seen.add(package)
        todo += [d["pkg"] for d in nodes[package]["deps"] if any(kind["kind"] is None for kind in d["dep_kinds"])]
    return {p["id"]: p for p in data["packages"] if p["id"] in seen and p["id"] not in data["workspace_members"]}


def texts(package):
    """The licence files next to a crate's manifest, or at the root of its repository's checkout."""
    folder = pathlib.Path(package["manifest_path"]).parent
    while True:
        found = sorted(f for f in folder.iterdir() if f.is_file() and NAMES.match(f.name))
        if package.get("license_file"):
            found.append(pathlib.Path(package["manifest_path"]).parent / package["license_file"])
        # A crate from a Git repository keeps its licence at the top.
        if found or (folder / ".git").exists() or "checkouts" not in folder.parts or folder.parent.name == "checkouts":
            return [f.read_text(encoding="utf-8", errors="replace").strip() for f in dict.fromkeys(f for f in found if f.is_file())]
        folder = folder.parent


packages = {}
for target in TARGETS:
    packages.update(linked(target))
groups, bare = {}, []
for package in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
    name = f'{package["name"]} {package["version"]} ({package["license"] or "see text"})'
    own = texts(package)
    if not own:
        bare.append(f'{name}, {package["repository"] or package["homepage"] or ""}')
    for text in own:
        key = " ".join(text.split())
        groups.setdefault(key, (text, []))[1].append(name)

parts = ["Licences of the Rust crates that are part of Bloom. Written by scripts/collect-crate-licenses.py."]
if bare:
    parts.append("These crates name a licence but include no text:\n\n" + "\n".join(bare))
for text, users in sorted(groups.values(), key=lambda group: group[1][0]):
    parts.append("\n".join(users) + "\n\n" + text)
OUT.write_text(("\n\n" + "=" * 80 + "\n\n").join(parts) + "\n", encoding="utf-8")
print(f"{len(packages)} crates, {len(groups)} texts, {len(bare)} without one: {OUT.relative_to(ROOT)}")
