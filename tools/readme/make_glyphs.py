"""Extracts the glyph outlines build.py draws text with. Developer tool, not run by build.py.

Text inside the README images is drawn as outlines, so no font ever loads. This script
reads the two variable fonts (both SIL OFL 1.1, neither kept in the repository), pins three
instances and writes tools/readme/glyphs.json. It needs fontTools; build.py does not.

    python -I tools/readme/make_glyphs.py --archivo Archivo[wdth,wght].ttf \
        --martian MartianMono[wdth,wght].ttf [--check]

Fonts: Archivo (Omnibus-Type) and Martian Mono (Evil Martians), from github.com/google/fonts,
folders ofl/archivo and ofl/martianmono.
"""
import argparse
import json
import pathlib
import sys

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

OUT = pathlib.Path(__file__).with_name("glyphs.json")
CHARS = "".join(chr(c) for c in range(32, 127)) + "−×≈·…–→≤≥"
# name -> (font argument, axis values)
INSTANCES = {
    "black": ("archivo", {"wght": 900, "wdth": 100}),   # wordmark and big headings in images
    "bold": ("archivo", {"wght": 700, "wdth": 100}),    # titles, names
    "text": ("archivo", {"wght": 500, "wdth": 100}),    # labels and captions
    "mono": ("martian", {"wght": 600, "wdth": 87.5}),   # numbers
}


def extract(path, axes):
    font = instancer.instantiateVariableFont(TTFont(path), axes)
    cmap = font.getBestCmap()
    glyph_set = font.getGlyphSet()
    glyphs = {}
    for ch in CHARS:
        name = cmap.get(ord(ch))
        if name is None:
            continue
        pen = SVGPathPen(glyph_set, ntos=lambda v: str(int(round(v))))
        glyph_set[name].draw(pen)
        glyphs[ch] = [int(round(glyph_set[name].width)), pen.getCommands()]
    os2 = font["OS/2"]
    return {"upm": font["head"].unitsPerEm, "cap": getattr(os2, "sCapHeight", 700),
            "xheight": getattr(os2, "sxHeight", 500), "glyphs": glyphs}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--archivo", required=True)
    ap.add_argument("--martian", required=True)
    ap.add_argument("--check", action="store_true", help="exit 1 if glyphs.json would change")
    args = ap.parse_args()
    data = {name: extract(getattr(args, src), axes) for name, (src, axes) in INSTANCES.items()}
    text = json.dumps(data, ensure_ascii=True, sort_keys=True, separators=(",", ":")) + "\n"
    if args.check:
        same = OUT.exists() and OUT.read_text(encoding="utf-8") == text
        print("glyphs.json is up to date" if same else "glyphs.json would change")
        return 0 if same else 1
    OUT.write_text(text, encoding="utf-8", newline="\n")
    print("wrote %s: %d bytes" % (OUT.name, len(text)))
    for name, f in data.items():
        missing = [c for c in CHARS if c not in f["glyphs"]]
        print("  %s: %d glyphs, cap %d, missing %s" % (name, len(f["glyphs"]), f["cap"], ascii("".join(missing))))
    return 0


if __name__ == "__main__":
    sys.exit(main())
