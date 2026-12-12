"""Writes web/fonts: the part of each of the page's fonts that most reviews draw, and the styles that
have a browser fetch only that, and a package's whole font once a page has another of its characters.
Run it again, and then `bun run format`, when the geist package changes, which web/tests/fonts.test.tsx
notices:

    nix shell --impure --expr 'with import (builtins.getFlake "nixpkgs") {}; python3.withPackages (p: [p.fonttools p.brotli])' -c python3 scripts/fonts.py
"""

import hashlib
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "web/fonts"
PACKAGE = "node_modules/geist/dist/fonts"
FONTS = [("Geist", "geist-sans/Geist-Variable.woff2"), ("Geist Mono", "geist-mono/GeistMono-Variable.woff2")]
# Latin, and the marks, arrows and keys that prose, code and the page itself are written with.
COMMON = set(range(0x20, 0x100)) | {ord(mark) for mark in "–—‘’“”•…←↑→↓↵−≠≤≥✓⇧⌃⌘⌥"}


def ranges(codes):
    """Code points as CSS writes them, neighbors together."""
    runs = []
    for code in sorted(codes):
        if runs and runs[-1][1] == code - 1:
            runs[-1][1] = code
        else:
            runs.append([code, code])
    return ", ".join(f"U+{a:X}" if a == b else f"U+{a:X}-{b:X}" for a, b in runs)


def face(family, url, codes):
    return f"""@font-face {{
  font-family: "{family}";
  src: url("{url}") format("woff2");
  font-weight: 100 900;
  font-display: block;
  unicode-range: {ranges(codes)};
}}
"""


styles = ["/* Written by scripts/fonts.py. */\n"]
OUT.mkdir(exist_ok=True)
for family, path in FONTS:
    source = ROOT / PACKAGE / path
    font = TTFont(source, recalcTimestamp=False)
    has = set(font.getBestCmap())
    options = subset.Options(flavor="woff2", layout_features=["*"], name_IDs=["*"], notdef_outline=True)
    # macOS shades letters by what their glyphs are called: without names they look a little other.
    options.glyph_names = True
    options.drop_tables += ["meta"]
    cut = subset.Subsetter(options)
    cut.populate(unicodes=has & COMMON)
    cut.subset(font)
    name = f"{family.replace(' ', '')}-Common.woff2"
    subset.save_font(font, OUT / name, options)
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    styles.append(f"/* {path} {digest} */\n")
    styles.append(face(family, f"./{name}", has & COMMON))
    # Only what the font has: for anything else it would be fetched for nothing.
    styles.append(face(family, f"../../{PACKAGE}/{path}", has - COMMON))
    print(name, (OUT / name).stat().st_size, "bytes of", source.stat().st_size)
(OUT / "fonts.css").write_text("\n".join(styles))
