"""Render the README artwork and the benchmark chart from checked-in assets and measurements."""
import argparse
import json
import math
import pathlib
import re
from statistics import median
import sys

REPO = "jestermaxdelta/licompress"

ROOT = pathlib.Path(__file__).resolve().parents[2]
HERE = pathlib.Path(__file__).resolve().parent
OUT_DIR = "assets/readme"

INK, NIGHT, PAPER = "#14201B", "#0E1512", "#F3F6EE"
DEW, DEW_SHADE, DEW_HI = "#BDE8CF", "#8ED0AE", "#EAF9EF"
CORAL, MOSS, SUN, BERRY = "#FF6B4A", "#1F7A54", "#FFD166", "#C2274B"

THEMES = {
    "light": {"card": PAPER, "edge": "#D5DDD2", "ink": INK, "muted": "#55615A", "accent": MOSS,
              "bar": "#A6B0AA", "soft": "#E3EFE6", "strip": "#F3F3F3", "strip_edge": "#D9D9D9"},
    "dark": {"card": NIGHT, "edge": "#26332D", "ink": PAPER, "muted": "#9DA9A2", "accent": DEW,
             "bar": "#56625C", "soft": "#17231D", "strip": "#1C1C1C", "strip_edge": "#383838"},
}

def num(v):
    """A number as short SVG text."""
    s = ("%.2f" % v).rstrip("0").rstrip(".")
    return "0" if s in ("-0", "") else s


def esc(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def load_glyphs():
    return json.loads((HERE / "glyphs.json").read_text(encoding="utf-8"))


def text_width(glyphs, s, font, size):
    f = glyphs[font]
    return sum(f["glyphs"].get(c, f["glyphs"]["?"])[0] for c in s) * size / f["upm"]


MISSING = set()   # characters asked for that glyphs.json does not hold; run() reports them


class Svg:
    """An SVG document whose text is glyph outlines, each glyph defined once and reused."""

    def __init__(self, glyphs, w, h):
        self.glyphs, self.w, self.h = glyphs, w, h
        self.body, self.used, self.css = [], {}, ""

    def add(self, markup):
        self.body.append(markup)

    def text(self, s, x, y, size, font="text", fill=INK, anchor="start"):
        f = self.glyphs[font]
        k = size / f["upm"]
        if anchor != "start":
            w = text_width(self.glyphs, s, font, size)
            x -= w if anchor == "end" else w / 2
        uses, pen = [], 0
        for c in s:
            if c not in f["glyphs"]:
                MISSING.add(c)
                c = "?"
            adv, d = f["glyphs"][c]
            if d:
                gid = "%s%x" % (font[:2], ord(c))
                self.used[gid] = d
                uses.append('<use href="#%s" x="%d"/>' % (gid, pen))
            pen += adv
        self.add('<g transform="translate(%s %s) scale(%s -%s)" fill="%s">%s</g>'
                 % (num(x), num(y), ("%.4f" % k).rstrip("0"), ("%.4f" % k).rstrip("0"), fill, "".join(uses)))

    def render(self, title):
        defs = "".join('<path id="%s" d="%s"/>' % (k, self.used[k]) for k in sorted(self.used))
        style = "<style>%s</style>" % self.css if self.css else ""
        return ('<svg xmlns="http://www.w3.org/2000/svg" width="%d" height="%d" viewBox="0 0 %d %d" role="img">'
                "<title>%s</title>%s<defs>%s</defs>%s</svg>\n"
                % (self.w, self.h, self.w, self.h, esc(title), style, defs, "".join(self.body)))


def card(svg, t, rx=14):
    svg.add('<rect x="0.5" y="0.5" width="%d" height="%d" rx="%d" fill="%s" stroke="%s"/>'
            % (svg.w - 1, svg.h - 1, rx, t["card"], t["edge"]))


# ---------------------------------------------------------------------------------------------
# Loaf, from the mascot crate's SVG output

PATH_RE = re.compile(r"<path [^>]*?/>")
MATRIX_RE = re.compile(r'transform="matrix\((-?[\d.]+) (-?[\d.]+)')


class Mascot:
    def __init__(self, root):
        self.dir = root / "assets" / "mascot"
        self.cache = {}

    def source(self, name):
        if name not in self.cache:
            self.cache[name] = (self.dir / (name + ".svg")).read_text(encoding="utf-8")
        return self.cache[name]

    def paths(self, name):
        return PATH_RE.findall(self.source(name))

    def parts(self, name):
        """(ring, cat, overlays): the progress ring drawn first, Loaf, then pill, badge, sparkles."""
        paths = self.paths(name)

        def is_cat(p):
            m = MATRIX_RE.search(p)
            return bool(m) and math.hypot(float(m.group(1)), float(m.group(2))) > 0.2

        idx = [i for i, p in enumerate(paths) if is_cat(p)]
        if not idx:
            return [], paths, []
        return paths[:idx[0]], paths[idx[0]:idx[-1] + 1], paths[idx[-1] + 1:]

    def placed(self, name, x, y, size, box=128):
        """The whole drawing of `name` in a square of `size` at (x, y)."""
        return ('<g transform="translate(%s %s) scale(%s)">%s</g>'
                % (num(x), num(y), ("%.4f" % (size / box)).rstrip("0"), "".join(self.paths(name))))


def state_svg(mascot, name):
    """One state for the gallery: the crate's drawing, displayed at 96 px."""
    if name == "loaf":
        # The sample pose includes a fictional savings figure. Keep just the cat and stars.
        _, loaf, over = mascot.parts(name)
        svg = Svg({}, 96, 96)
        svg.add('<g transform="translate(0 9) scale(.75)">%s</g>' % "".join(loaf + over[:6]))
        return svg.render("Loaf after a job")
    return re.sub(r'<svg ([^>]*?)width="\d+" height="\d+"', r'<svg \1width="96" height="96"',
                  mascot.source(name), count=1).rstrip("\n") + "\n"


def icon_svg(mascot):
    return re.sub(r'width="\d+" height="\d+"', 'width="256" height="256"', mascot.source("tray-idle"),
                  count=1).rstrip("\n") + "\n"


# ---------------------------------------------------------------------------------------------
# images

def words(svg, t, x, top, scale=1.0):
    """The wordmark and the tagline, as outlines."""
    svg.text("Compurr", x, top + 72 * scale, 96 * scale, font="black", fill=t["ink"])
    for i, line in enumerate(("Small files.", "Quiet purr.", "Every bit back.")):
        svg.text(line, x + 4 * scale, top + (124 + i * 37) * scale, 29 * scale, font="text",
                 fill=t["accent"] if i == 2 else t["ink"])


def hero(glyphs, mascot, theme):
    t = THEMES[theme]
    svg = Svg(glyphs, 838, 218)
    # Both frames come from the app. Keep Loaf awake for static and reduced-motion views.
    svg.css = (
        ".blink{opacity:0}.sit{animation:sit 5s step-end infinite}.blink{animation:blink 5s step-end infinite}"
        "@keyframes sit{0%,53%,65%{opacity:1}50%,62%{opacity:0}}"
        "@keyframes blink{0%,53%,65%{opacity:0}50%,62%{opacity:1}}"
        "@media (prefers-reduced-motion:reduce){*{animation:none!important}}"
    )
    card(svg, t, rx=20)
    svg.add('<circle cx="692" cy="109" r="104" fill="%s"/>' % t["soft"])
    svg.add('<circle cx="692" cy="109" r="92" fill="%s"/>' % (DEW if theme == "light" else MOSS))
    for pose in ("sit", "blink"):
        svg.add('<g class="%s">%s</g>' % (pose, mascot.placed(pose, 586, -2, 212)))
    for x, y, r in ((589, 56, 13), (567, 77, 5), (785, 153, 11), (803, 135, 5)):
        spark(svg, x, y, r, SUN if theme == "dark" else "#E89E24")
    svg.text("Compurr", 39, 116, 103, font="black", fill=t["ink"])
    svg.text("Lossless archives for Windows", 46, 173, 29, font="bold", fill=t["accent"])
    return svg.render("Compurr. Lossless archives for Windows.")


def spark(svg, x, y, r, fill):
    svg.add('<path transform="translate(%s %s) scale(%s)" fill="%s" '
            'd="M0-10 Q1-1 10 0 Q1 1 0 10 Q-1 1-10 0 Q-1-1 0-10Z"/>' % (x, y, r / 10, fill))


def download(glyphs):
    svg = Svg(glyphs, 302, 50)
    svg.add('<rect x="1" y="1" width="300" height="48" rx="24" fill="%s" stroke="%s" stroke-width="2"/>'
            % (DEW, MOSS))
    svg.add('<path d="M31 14V29 M24 22L31 29L38 22 M21 30V35H41V30" '
            'stroke="%s" stroke-width="2.5" fill="none" stroke-linecap="round" stroke-linejoin="round"/>' % INK)
    svg.text("Download for Windows", 54, 31, 16, font="bold")
    svg.add('<rect x="244" y="13" width="44" height="24" rx="12" fill="%s"/>' % INK)
    svg.text("x64", 266, 29, 12, font="mono", fill=DEW, anchor="middle")
    return svg.render("Download Compurr for Windows x64")


def night_strip(glyphs, mascot, theme):
    t = THEMES[theme]
    svg = Svg(glyphs, 838, 110)
    card(svg, t, rx=18)
    for x, y, r in [(42, 62, 10), (85, 30, 5), (125, 76, 7), (194, 37, 8),
                    (640, 76, 6), (700, 34, 9), (764, 68, 11), (791, 33, 4)]:
        spark(svg, x, y, r, SUN if theme == "dark" else "#E89E24")
    svg.add(mascot.placed("sleep", 219, -6, 118))
    svg.text("Good night, big files.", 360, 64, 25, font="bold", fill=t["ink"])
    return svg.render("Loaf asleep among the stars. Good night, big files.")


def social_svg(glyphs, mascot):
    """Source of social-preview.png (1280 x 640); make_social.py turns it into the PNG."""
    t = THEMES["dark"]
    svg = Svg(glyphs, 1280, 640)
    svg.add('<rect width="1280" height="640" fill="%s"/>' % NIGHT)
    svg.add('<circle cx="330" cy="318" r="262" fill="%s"/>' % t["soft"])
    # Loaf and the sparkles without the result pill: the pill's percentage belongs to the sample
    # pose, and a link preview has no caption to say so.
    _, loaf, over = mascot.parts("loaf")
    svg.add('<g transform="translate(82 92) scale(3.875)">%s%s</g>' % ("".join(loaf), "".join(over[:6])))
    words(svg, t, 640, 190, scale=1.25)
    return svg.render("Compurr")


def artwork():
    glyphs, mascot = load_glyphs(), Mascot(ROOT)
    yield "assets/icon.svg", icon_svg(mascot)
    yield f"{OUT_DIR}/windows.svg", download(glyphs)
    for theme in THEMES:
        yield f"{OUT_DIR}/hero-{theme}.svg", hero(glyphs, mascot, theme)
        yield f"{OUT_DIR}/night-{theme}.svg", night_strip(glyphs, mascot, theme)
        yield f"bench/results/sizes-0.1.0-{theme}.svg", size_chart(glyphs, theme)
    for pose in ("carried", "knead-a", "loaf", "petted"):
        yield f"{OUT_DIR}/state-{pose}.svg", state_svg(mascot, pose)


def size_chart(glyphs, theme):
    """Archive bytes divided by input bytes, including overhead on incompressible files."""
    results = ROOT / "bench/results/examples-0.1.0.json"
    cases = json.loads(results.read_text(encoding="utf-8"))["cases"]
    labels = {"source": "Source folder", "programs": "Both programs", "office": "Office files",
              "web-jpeg": "Web JPEGs", "download": "Release ZIP", "noise": "Random bytes",
              "copies": "Four copies"}
    columns = (("Balanced", DEW_SHADE), ("Light", "#FFDA8C"), ("ZIP · Deflate", "#BBCADA"))
    t = THEMES[theme]
    svg = Svg(glyphs, 838, 478)
    card(svg, t, rx=18)
    svg.text("How much space does the archive take?", 26, 44, 30, font="black", fill=t["ink"])
    svg.text("Shorter bars mean smaller archives. 100% is the original size.", 27, 77, 19, fill=t["ink"])
    for i, (label, _) in enumerate(columns):
        svg.text(label, 293 + 211 * i, 124, 20, font="bold", anchor="middle", fill=t["ink"])
    for j, (key, label) in enumerate(labels.items()):
        y = 141 + 45 * j
        svg.text(label, 27, y + 22, 18, font="bold", fill=t["ink"])
        case = cases[key]
        sizes = [median(case[m]["archive_bytes"]) for m in ("balanced", "light")]
        for i, size in enumerate([*sizes, case["zip_bytes"]]):
            x, ratio = 196 + 211 * i, size / case["bytes"]
            svg.add(f'<rect x="{x}" y="{y}" width="194" height="32" rx="5" fill="#E3E8E2"/>')
            svg.add(f'<rect x="{x}" y="{y}" width="{num(194 * ratio)}" height="32" rx="5" '
                    f'fill="{columns[i][1]}"/>')
            svg.text(f"{ratio:.2%}", x + 97, y + 22, 17, font="mono", anchor="middle")
    return svg.render("Compurr 0.1.0 and ZIP archive sizes as a percentage of the input")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail on stale illustrations")
    args = parser.parse_args()
    files = dict(artwork())
    if MISSING:
        sys.exit(f"Missing glyphs: {sorted(MISSING)}")
    changed = []
    for name, text in files.items():
        path = ROOT / name
        if not path.is_file() or path.read_text(encoding="utf-8") != text:
            changed.append(name)
            if not args.check:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8", newline="\n")
    if changed and args.check:
        sys.exit("Stale artwork: " + ", ".join(changed))
    print(f"{len(files)} illustrations, {len(changed)} updated")


if __name__ == "__main__":
    main()
