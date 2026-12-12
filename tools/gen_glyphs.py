#!/usr/bin/env python3
"""Write crates/compurr-mascot/src/glyphs.rs: the glyphs Loaf's pill and badges use, as outlines.

The outlines come from Martian Mono Condensed Bold (SIL Open Font License 1.1, the licence text is
crates/compurr-mascot/FONT-LICENSE.txt). The font has no tick, so the tick is built here from two
strokes as thick as the font's own minus sign. The unpack glyph (an open box with an arrow out of
it) is built here too, in two forms: `u` for the pill at its usual size and `U`, blockier and on a
grid of whole pixels, for the larger pill of the smallest sizes.

    python -I tools/gen_glyphs.py [--font PATH] [--check]

Without --font the pinned font file is downloaded from the official repository into a new
temporary folder and its SHA-256 is checked. --check regenerates in memory and exits 1 when
src/glyphs.rs differs. Needs fontTools (any recent version; 4.62.1 was used).
"""

import argparse
import hashlib
import math
import pathlib
import sys
import tempfile
import urllib.request

FONT_URL = (
    "https://raw.githubusercontent.com/evilmartians/mono/"
    "8babba8a76cabf54543dca3a994d7af85e425f98/fonts/ttf/MartianMonoCondensed-Bold.ttf"
)
FONT_SHA256 = "ac512f8cdbda09114b6c072aee4ca22f56dc74b48b26d99e4c2a28d14db0a677"
OUT = pathlib.Path(__file__).resolve().parent.parent / "crates" / "compurr-mascot" / "src" / "glyphs.rs"

# Character in the Rust table -> code point in the font.
GLYPHS = [(str(d), ord(str(d))) for d in range(10)] + [
    ("-", 0x2212),  # minus sign
    ("%", 0x25),
    ("~", 0x2248),  # approximately equal
    ("!", 0x21),
    ("+", 0x2B),
]


def fetch_font():
    folder = pathlib.Path(tempfile.mkdtemp(prefix="compurr-font-"))
    path = folder / "MartianMonoCondensed-Bold.ttf"
    with urllib.request.urlopen(FONT_URL, timeout=60) as response:
        path.write_bytes(response.read())
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    if digest != FONT_SHA256:
        sys.exit(f"font hash mismatch: {digest}")
    return path


def outline(font, codepoint):
    from fontTools.pens.basePen import BasePen

    class Recorder(BasePen):
        def __init__(self, glyph_set):
            super().__init__(glyph_set)
            self.ops = []

        def _moveTo(self, p):
            self.ops.append(("M", p))

        def _lineTo(self, p):
            self.ops.append(("L", p))

        def _qCurveToOne(self, p1, p2):
            self.ops.append(("Q", p1, p2))

        def _curveToOne(self, p1, p2, p3):
            raise ValueError("cubic outline in a TrueType font")

        def _closePath(self):
            self.ops.append(("Z",))

        def _endPath(self):
            self.ops.append(("Z",))

    glyph_set = font.getGlyphSet()
    name = font.getBestCmap()[codepoint]
    pen = Recorder(glyph_set)
    glyph_set[name].draw(pen)
    return pen.ops, glyph_set[name].width


def bounds(ops):
    xs = [p[0] for op in ops for p in op[1:]]
    ys = [p[1] for op in ops for p in op[1:]]
    return min(xs), min(ys), max(xs), max(ys)


def tick(minus_ops, advance):
    """A check mark with butt ends, as thick as the minus sign's bar."""
    x0, y0, x1, y1 = bounds(minus_ops)
    half = (y1 - y0) / 2
    a, b, c = (x0 + 10, 330), (advance * 0.40, 90), (x1 - 10, 640)

    def normal(p, q):
        dx, dy = q[0] - p[0], q[1] - p[1]
        length = math.hypot(dx, dy)
        return -dy / length, dx / length

    def offset(p, n, s):
        return p[0] + n[0] * half * s, p[1] + n[1] * half * s

    def meet(p1, d1, p2, d2):
        # Intersection of the lines p1 + t d1 and p2 + u d2.
        den = d1[0] * d2[1] - d1[1] * d2[0]
        t = ((p2[0] - p1[0]) * d2[1] - (p2[1] - p1[1]) * d2[0]) / den
        return p1[0] + d1[0] * t, p1[1] + d1[1] * t

    n1, n2 = normal(a, b), normal(b, c)
    d1, d2 = (b[0] - a[0], b[1] - a[1]), (c[0] - b[0], c[1] - b[1])
    pts = []
    for s in (1, -1):
        pa, pc = offset(a, n1, s), offset(c, n2, s)
        pts.append((pa, meet(pa, d1, pc, d2), pc))
    upper, lower = pts
    ring = [upper[0], upper[1], upper[2], lower[2], lower[1], lower[0]]
    ring = [(round(x, 1), round(y, 1)) for x, y in ring]
    return [("M", ring[0])] + [("L", p) for p in ring[1:]] + [("Z",)]


def polygons(shapes):
    """Closed contours, all wound the same way, from lists of points."""
    ops = []
    for pts in shapes:
        area = sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(pts, pts[1:] + pts[:1]))
        if area < 0:
            pts = pts[::-1]
        pts = [(round(x, 1), round(y, 1)) for x, y in pts]
        ops += [("M", pts[0])] + [("L", q) for q in pts[1:]] + [("Z",)]
    return ops


def mirrored(pts, axis):
    return [(2 * axis - x, y) for x, y in pts]


def unpack(advance, cap):
    """An open box, its flaps turned out, and an arrow rising out of it. As tall as a capital."""
    mid = advance / 2
    t = 130  # walls, floor and arrow shaft
    x0, x1, top = mid - 370, mid + 370, 0.49 * cap
    box = [(x0, top), (x0, 0), (x1, 0), (x1, top), (x1 - t, top), (x1 - t, t), (x0 + t, t), (x0 + t, top)]
    flap = [(x0, top), (x0 + t, top), (x0 + t - 105, top + 105), (x0 - 105, top + 105)]
    head = 0.68 * cap
    arrow = [
        (mid, cap),
        (mid + 235, head),
        (mid + t / 2, head),
        (mid + t / 2, t + 85),
        (mid - t / 2, t + 85),
        (mid - t / 2, head),
        (mid - 235, head),
    ]
    return polygons([box, flap, mirrored(flap, mid), arrow])


def unpack_small(advance, cap):
    """The same idea on a grid six cells wide and five tall: a tray and an arrow head with a shaft."""
    mid, cell = advance / 2, cap / 5

    def at(pts):
        return [(mid + (x - 3) * cell, cap - y * cell) for x, y in pts]

    tray = at([(0, 2), (0, 5), (6, 5), (6, 2), (5, 2), (5, 4), (1, 4), (1, 2)])
    arrow = at([(2.5, 0), (3.5, 0), (5, 1.5), (5, 2), (4, 2), (4, 3), (2, 3), (2, 2), (1, 2), (1, 1.5)])
    return polygons([tray, arrow])


def num(v):
    v = round(float(v), 2)
    text = f"{v:.2f}".rstrip("0").rstrip(".")
    return text + ".0" if "." not in text else text


def rust(font_path):
    from fontTools.ttLib import TTFont

    font = TTFont(str(font_path))
    cap = font["OS/2"].sCapHeight
    tables = {}
    advance = None
    for ch, cp in GLYPHS:
        ops, width = outline(font, cp)
        advance = advance or width
        if width != advance:
            raise ValueError("the font is expected to be monospaced")
        tables[ch] = ops
    tables["v"] = tick(tables["-"], advance)
    tables["u"] = unpack(advance, cap)
    tables["U"] = unpack_small(advance, cap)

    lines = [
        "// Generated by tools/gen_glyphs.py from Martian Mono Condensed Bold. Do not edit.",
        "// Font: SIL Open Font License 1.1, see FONT-LICENSE.txt. The tick and the two unpack glyphs",
        "// are built by the script.",
        "",
        "//! Outlines of the glyphs Loaf shows, in font units with y pointing up.",
        "",
        f"pub(crate) const ADVANCE: f32 = {num(advance)};",
        f"pub(crate) const CAP_HEIGHT: f32 = {num(cap)};",
        "",
        "/// One outline command. Every contour ends with `Z`.",
        "#[derive(Clone, Copy, Debug)]",
        "pub(crate) enum G {",
        "    M(f32, f32),",
        "    L(f32, f32),",
        "    Q(f32, f32, f32, f32),",
        "    Z,",
        "}",
        "",
        "use G::{L, M, Q, Z};",
        "",
        "/// The outline of `c`: a digit, `-` (minus), `%`, `~` (approximately equal), `!`, `+` or",
        "/// `v` (tick), `u` (unpack: an open box with an arrow out of it) or `U` (unpack for the",
        "/// smallest sizes; both may reach past the advance on either side). Anything else has no",
        "/// outline.",
        "pub(crate) fn outline(c: char) -> &'static [G] {",
        "    match c {",
    ]
    names = {}
    for i, ch in enumerate(tables):
        names[ch] = f"GLYPH_{i}"
        lines.append(f"        {ch!r} => {names[ch]},")
    lines += ["        _ => &[],", "    }", "}", ""]
    for ch, ops in tables.items():
        lines.append(f"// {ch!r}")
        lines.append(f"const {names[ch]}: &[G] = &[")
        for op in ops:
            if op[0] == "Z":
                lines.append("    Z,")
            else:
                coords = ", ".join(num(v) for p in op[1:] for v in p)
                lines.append(f"    {op[0]}({coords}),")
        lines.append("];")
        lines.append("")
    return "\n".join(lines).rstrip("\n") + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--font", type=pathlib.Path, help="MartianMonoCondensed-Bold.ttf")
    parser.add_argument("--check", action="store_true", help="fail if glyphs.rs is not up to date")
    args = parser.parse_args()
    font = args.font or fetch_font()
    if hashlib.sha256(font.read_bytes()).hexdigest() != FONT_SHA256:
        sys.exit("unexpected font file: the SHA-256 does not match the pinned one")
    text = rust(font)
    if args.check:
        current = OUT.read_text(encoding="utf-8") if OUT.exists() else ""
        if current != text:
            print(f"{OUT} is out of date; run tools/gen_glyphs.py", file=sys.stderr)
            return 1
        print(f"{OUT.name} is up to date")
        return 0
    OUT.write_text(text, encoding="utf-8", newline="\n")
    print(f"wrote {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
