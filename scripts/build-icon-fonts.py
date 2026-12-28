#!/usr/bin/env python3
"""Cut Material Symbols down to the glyphs Bloom draws, as an outline and a filled font.

Run after adding a codepoint to crates/bloom/src/icons.rs:
  nix shell --impure --expr 'with import <nixpkgs> {}; python3.withPackages (p: [ p.fonttools ])' \\
    --command python3 scripts/build-icon-fonts.py
"""
import re
from pathlib import Path

from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "src/resources/fonts/MaterialSymbolsOutlined.ttf"
TARGET = ROOT / "crates/bloom/assets/fonts"
icons = (ROOT / "crates/bloom/src/icons.rs").read_text()
codepoints = {int(code, 16) for code in re.findall(r"\\u\{([0-9a-f]+)\}", icons)}

for fill, family in ((0, "Bloom Icons"), (1, "Bloom Icons Filled")):
    font = TTFont(SOURCE)
    missing = codepoints - set(font.getBestCmap())
    if missing:
        raise SystemExit("not in Material Symbols: " + ", ".join(f"{c:x}" for c in sorted(missing)))
    options = Options()
    options.layout_features = []
    options.name_IDs = [0, 1, 2, 3, 4, 6, 13, 14]
    subsetter = Subsetter(options)
    subsetter.populate(unicodes=codepoints)
    subsetter.subset(font)
    font = instantiateVariableFont(font, {"FILL": fill, "GRAD": 0, "opsz": 24, "wght": 400})
    post = family.replace(" ", "")
    for name_id, value in ((1, family), (2, "Regular"), (3, post), (4, family), (6, post)):
        font["name"].setName(value, name_id, 3, 1, 0x409)
    out = TARGET / f"{post}.ttf"
    font.save(out)
    print(out.relative_to(ROOT), out.stat().st_size, "bytes", len(codepoints), "icons")
