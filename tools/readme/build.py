"""Render the GitHub artwork from Loaf's original shapes and the README figures from measured results.

Charts and tables read bench/results/v<version>.json, which bench/summary.py writes from benchmark runs.
Tables are written between `<!-- results:NAME -->` and `<!-- /results -->`. With --check nothing is
written and a stale picture or table fails, so a number in the README cannot drift from its run."""
import argparse
import json
import math
import pathlib
import re
import sys
import tomllib

REPO = "jestermaxdelta/licompress"

ROOT = pathlib.Path(__file__).resolve().parents[2]
HERE = pathlib.Path(__file__).resolve().parent
OUT_DIR = "assets/readme"
PAGES = ("README.md", "GUIDE.md", "bench/RESULTS.md")

INK, NIGHT, PAPER = "#14201B", "#0E1512", "#F3F6EE"
DEW, DEW_SHADE, DEW_HI = "#BDE8CF", "#8ED0AE", "#EAF9EF"
CORAL, MOSS, SUN, BERRY = "#FF6B4A", "#1F7A54", "#FFD166", "#C2274B"

THEMES = {
    "light": {"card": PAPER, "edge": "#D5DDD2", "ink": INK, "muted": "#55615A", "accent": MOSS,
              "bar": "#828D87", "bar2": "#55615A", "best": MOSS, "soft": "#E3EFE6", "strip": "#F3F3F3", "strip_edge": "#D9D9D9"},
    "dark": {"card": NIGHT, "edge": "#26332D", "ink": PAPER, "muted": "#9DA9A2", "accent": DEW,
             "bar": "#66736C", "bar2": "#9DA9A2", "best": DEW_SHADE, "soft": "#17231D", "strip": "#1C1C1C", "strip_edge": "#383838"},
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


def icon_svg(mascot):
    return re.sub(r'width="\d+" height="\d+"', 'width="256" height="256"', mascot.source("tray-idle"),
                  count=1).rstrip("\n") + "\n"


# ---------------------------------------------------------------------------------------------
# images

def file_stack():
    """Three sheets of paper, drawn around (0, 0)."""
    out = []
    for dx, dy in ((10, 8), (5, 4), (0, 0)):
        out.append('<g transform="translate(%d %d)">'
                   '<path d="M-20 -27 H9 L20 -16 V27 H-20 Z" fill="%s" stroke="%s" stroke-width="3" stroke-linejoin="round"/>'
                   '<path d="M9 -27 V-16 H20" fill="none" stroke="%s" stroke-width="3" stroke-linejoin="round"/>'
                   '<path d="M-11 -6 H11 M-11 4 H11 M-11 14 H3" fill="none" stroke="%s" stroke-width="3" stroke-linecap="round"/></g>'
                   % (dx, dy, PAPER, INK, INK, DEW_SHADE))
    return "".join(out)


HERO_CSS = (
    ".p,.f,.c2{opacity:0}.p5,.ka{opacity:1}.kb{opacity:0}"
    ".s1{animation:s1 10s step-end infinite}.s2{animation:s2 10s step-end infinite}"
    ".s3{animation:s3 10s step-end infinite}.s4{animation:s4 10s step-end infinite}"
    ".s5{animation:s5 10s step-end infinite}"
    "@keyframes s1{0%{opacity:1}12%{opacity:0}}"
    "@keyframes s2{0%{opacity:0}12%{opacity:1}20%{opacity:0}}"
    "@keyframes s3{0%{opacity:0}20%{opacity:1}23%{opacity:0}}"
    "@keyframes s4{0%{opacity:0}23%{opacity:1}63%{opacity:0}}"
    "@keyframes s5{0%{opacity:0}63%{opacity:1}}"
    ".ka{animation:ka .5s step-end infinite}.kb{animation:kb .5s step-end infinite}"
    "@keyframes ka{0%{opacity:1}50%{opacity:0}}@keyframes kb{0%{opacity:0}50%{opacity:1}}"
    ".f{animation:f 10s linear infinite}"
    "@keyframes f{0%{opacity:0;transform:translate(318px,-40px) rotate(14deg)}"
    "3%{opacity:1}12%{opacity:1;transform:translate(262px,54px) rotate(-4deg)}"
    "20%{opacity:1;transform:translate(258px,60px) rotate(-6deg)}"
    "22.5%{opacity:0;transform:translate(170px,150px) scale(.2)}100%{opacity:0;transform:translate(170px,150px) scale(.2)}}"
    ".c1{animation:c1 10s linear infinite}"
    "@keyframes c1{0%,23%{stroke-dashoffset:339.3}51%,100%{stroke-dashoffset:101.8}}"
    ".c2{animation:c2 10s linear infinite}"
    "@keyframes c2{0%,50.9%{opacity:0;stroke-dashoffset:101.8}51%{opacity:1;stroke-dashoffset:101.8}"
    "62%,100%{opacity:1;stroke-dashoffset:0}}"
    ".st,.pl,.sp{transform-box:fill-box}.st{transform-origin:50% 100%;animation:st 10s ease-out infinite}"
    "@keyframes st{0%,63%{transform:scale(1.08,.88)}67%,100%{transform:scale(1,1)}}"
    ".pl{transform-origin:50% 50%;animation:pl 10s ease-out infinite}"
    "@keyframes pl{0%,65%{transform:scale(0)}68%{transform:scale(1.15)}70%,100%{transform:scale(1)}}"
    ".sp{transform-origin:50% 50%;animation:sp 10s ease-in-out infinite}"
    "@keyframes sp{0%,66%{opacity:0;transform:scale(.3)}71%{opacity:1;transform:scale(1.2)}"
    "76%{transform:scale(1)}86%{opacity:.45}94%,100%{opacity:1;transform:scale(1)}}"
    # Reduced motion: no animation at all, which leaves the finished frame (the loaf and its pill).
    "@media (prefers-reduced-motion:reduce){*{animation:none!important}}"
)


def words(svg, t, x, top, scale=1.0):
    """The wordmark and the tagline, as outlines."""
    svg.text("Compurr", x, top + 72 * scale, 96 * scale, font="black", fill=t["ink"])
    for i, line in enumerate(("Small files.", "Quiet purr.", "Every bit back.")):
        svg.text(line, x + 4 * scale, top + (124 + i * 37) * scale, 29 * scale, font="text",
                 fill=t["accent"] if i == 2 else t["ink"])


def pill(svg, shape, text):
    """The result pill of the loaf pose with a figure of our own in place of the pose's sample figure."""
    svg.text(text, 64, 116.75, 13, font="mono", fill=INK, anchor="middle")
    return "".join(shape[:3]) + svg.body.pop()


def hero(glyphs, mascot, theme, results):
    t = THEMES[theme]
    svg = Svg(glyphs, 838, 300)
    svg.css = HERO_CSS
    card(svg, t, rx=18)
    svg.add('<circle cx="164" cy="146" r="128" fill="%s"/>' % t["soft"])
    for x, y, r in [(48, 49, 9), (283, 234, 7), (748, 194, 12), (774, 171, 5), (697, 244, 5)]:
        spark(svg, x, y, r, SUN if theme == "dark" else "#E89E24")
    _, sit, _ = mascot.parts("sit")
    _, gulp, _ = mascot.parts("gulp")
    _, ka, _ = mascot.parts("knead-a")
    _, kb, _ = mascot.parts("knead-b")
    _, loaf, over = mascot.parts("loaf")
    silesia = results["corpora"]["silesia"]
    saved = f"\u2212{1 - silesia['packed']['balanced'] / silesia['bytes']:.0%}"
    sparkles, result = over[:6], pill(svg, over[6:], saved)
    ring = ('<circle cx="64" cy="62" r="54" fill="none" stroke="%s" stroke-width="9"/>'
            '<circle cx="64" cy="62" r="54" fill="none" stroke="%s" stroke-width="6"/>'
            '<circle class="c1" cx="64" cy="62" r="54" fill="none" stroke="%s" stroke-width="6" stroke-linecap="round" '
            'stroke-dasharray="339.3 339.3" stroke-dashoffset="339.3" transform="rotate(-90 64 62)"/>'
            '<circle class="c2" cx="64" cy="62" r="54" fill="none" stroke="%s" stroke-width="6" stroke-linecap="round" '
            'stroke-dasharray="101.8 339.3" stroke-dashoffset="101.8" transform="rotate(162 64 62)"/>'
            % (INK, PAPER, MOSS, DEW_SHADE))
    svg.add('<g transform="translate(36 22) scale(2)">'
            '<g class="p s1">%s</g><g class="p s2">%s</g><g class="p s3">%s</g>'
            '<g class="p s4">%s<g class="ka">%s</g><g class="kb">%s</g></g>'
            '<g class="p p5 s5"><g class="st">%s</g><g class="sp">%s</g><g class="pl">%s</g></g></g>'
            % ("".join(sit), "".join(mascot.paths("alert")), "".join(gulp), ring, "".join(ka), "".join(kb),
               "".join(loaf), "".join(sparkles), result))
    svg.add('<g class="f"><g transform="scale(1.3)">%s</g></g>' % file_stack())
    words(svg, t, 346, 56)
    return svg.render("Compurr. Small files. Quiet purr. Every bit back.")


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


# ---------------------------------------------------------------------------------------------
# figures from measured results

def load_results():
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    return json.loads((ROOT / "bench" / "results" / f"v{version}.json").read_text(encoding="utf-8"))


# Corpora in the order the figures show them, under names that say what the files are.
CORPORA = {
    "silesia": "Silesia test set", "canterbury": "Canterbury test set", "enwik8": "Wikipedia text", "bmp": "BMP pictures",
    "wav": "WAV music", "exe-dll": "Programs", "gzip": "gzip files", "office": "Word and Excel",
    "office-images": "Office with photos", "pdf": "PDFs", "screenshots": "PNG screenshots",
    "web-png": "PNGs from the web", "web-jpeg": "JPEGs from the web", "photos": "Camera JPEGs",
    "downloads-mix": "Mixed downloads",
}
COLUMNS = {"zip": "Windows ZIP", "7z": "7-Zip", "7z-ultra": "7-Zip Ultra", "light": "Compurr Light",
           "balanced": "Compurr Balanced"}


def shown(results):
    return [(cid, name, results["corpora"][cid]) for cid, name in CORPORA.items() if cid in results["corpora"]]


def megabytes(n):
    return f"{n / 1e6:,.1f} MB" if n < 99.95e6 else f"{n / 1e6:,.0f} MB"


def bar(svg, x, y, w, h, fill):
    """A bar from a square baseline to a rounded end."""
    r = min(4, h / 2, w)
    svg.add('<path d="M%s %sh%sa%s %s 0 0 1 %s %sv%sa%s %s 0 0 1 -%s %sh-%sz" fill="%s"/>'
            % (num(x), num(y), num(w - r), num(r), num(r), num(r), num(r), num(h - 2 * r), num(r), num(r),
               num(r), num(r), num(w - r), fill))


def legend(svg, t, x, y, items):
    for fill, name in items:
        svg.add('<rect x="%s" y="%s" width="12" height="12" rx="3" fill="%s"/>' % (num(x), num(y - 11), fill))
        svg.text(name, x + 18, y, 15, fill=t["ink"])
        x += 18 + text_width(svg.glyphs, name, "text", 15) + 22


def steps(glyphs, mascot, theme):
    """What happens to a dropped folder, in four pictures."""
    t = THEMES[theme]
    svg = Svg(glyphs, 838, 262)
    cards = [("alert", "1. Look", ("Reads the first bytes", "of every file to see", "what it really is.")),
             ("gulp", "2. Choose", ("Photos, PDFs, music", "and programs each get", "their own method.")),
             ("knead-a", "3. Pack", ("Everything goes into", "one .purr file. Equal", "files are kept once.")),
             ("ring-checking", "4. Prove", ("Unpacks it all again", "and compares hashes", "before saving it."))]
    w, gap = 194, 20.5
    for i, (pose, title, lines) in enumerate(cards):
        x = i * (w + gap)
        svg.add('<rect x="%s" y="0.5" width="%d" height="261" rx="16" fill="%s" stroke="%s"/>'
                % (num(x + 0.5), w - 1, t["card"], t["edge"]))
        svg.add(mascot.placed(pose, x + w / 2 - 62, 8, 124))
        svg.text(title, x + w / 2, 162, 23, font="bold", fill=t["ink"], anchor="middle")
        for k, line in enumerate(lines):
            svg.text(line, x + w / 2, 190 + 21 * k, 16, fill=t["muted"], anchor="middle")
        if i:
            svg.add('<path d="M%s 123l7 8l-7 8" fill="none" stroke="%s" stroke-width="3" stroke-linecap="round" '
                    'stroke-linejoin="round"/>' % (num(x - gap / 2 - 3.5), t["accent"]))
    return svg.render("Look at the first bytes, choose a method for each file, pack, then unpack again to prove it.")


def size_chart(glyphs, results, theme):
    """Size left after packing, per kind of file: ZIP, 7-Zip Ultra and Compurr."""
    t, rows = THEMES[theme], shown(results)
    band, top, left, right = 48, 96, 206, 770
    svg = Svg(glyphs, 838, top + band * len(rows) + 40)
    card(svg, t, rx=18)
    svg.text("How much is left after packing", 26, 38, 23, font="bold", fill=t["ink"])
    svg.text("Percent of the original size. Shorter is better.", 26, 62, 15, fill=t["muted"])
    series = (("zip", t["bar"]), ("7z-ultra", t["bar2"]), ("balanced", t["best"]))
    width = sum(40 + text_width(glyphs, COLUMNS[c], "text", 15) for c, _ in series) - 22
    legend(svg, t, 838 - 26 - width, 38, [(fill, COLUMNS[c]) for c, fill in series])
    bottom = top + band * len(rows)
    for tick in range(0, 101, 25):
        x = left + (right - left) * tick / 100
        svg.add('<path d="M%s %dV%d" stroke="%s"/>' % (num(x), top - 8, bottom, t["edge"]))
        svg.text(f"{tick}%", x, bottom + 22, 13, fill=t["muted"], anchor="middle")
    for i, (_, name, c) in enumerate(rows):
        y = top + band * i
        svg.text(name, left - 14, y + 16, 15.5, font="bold", fill=t["ink"], anchor="end")
        files = "1 file" if c["files"] == 1 else f"{c['files']} files"
        svg.text(f"{files}, {megabytes(c['bytes'])}", left - 14, y + 33, 12.5, fill=t["muted"], anchor="end")
        for k, (column, fill) in enumerate(series):
            share = c["packed"][column] / c["bytes"]
            bar(svg, left, y + 12 * k, (right - left) * share, 10, fill)
            if column == "balanced":
                x, label = left + (right - left) * share + 8, f"{share:.0%}"
                svg.add('<rect x="%s" y="%s" width="%s" height="14" fill="%s"/>'
                        % (num(x - 3), num(y + 12 * k - 2), num(text_width(glyphs, label, "bold", 14) + 6), t["card"]))
                svg.text(label, x, y + 12 * k + 10, 14, font="bold", fill=t["ink"])
    return svg.render("Size left after packing for %d kinds of file, for Windows ZIP, 7-Zip Ultra and Compurr." % len(rows))


def cost_chart(glyphs, results, theme):
    """The same folder through five settings: size, time and memory side by side, one scale each."""
    t, speed, base = THEMES[theme], results["speed"]["silesia"], results["corpora"]["silesia"]
    order = ("zip", "7z", "7z-ultra", "light", "balanced")
    top, band = 104, 34
    svg = Svg(glyphs, 838, top + band * len(order) + 14)
    card(svg, t, rx=18)
    svg.text("What the smaller file costs", 26, 38, 23, font="bold", fill=t["ink"])
    svg.text("Silesia test set, %s." % megabytes(base["bytes"]), 26, 62, 15, fill=t["muted"])
    panels = (("Size left", lambda r: r["bytes"] / 1e6, lambda v: f"{v:.1f} MB"),
              ("Time to pack", lambda r: r["compress"]["wall_s"], lambda v: f"{v:.1f} s"),
              ("Peak memory", lambda r: r["compress"]["peak_commit_bytes"] / (1 << 20), lambda v: f"{v:,.0f} MiB"))
    for i, column in enumerate(order):
        svg.text(COLUMNS[column], 160, top + band * i + 14, 15, font="bold" if column in ("light", "balanced") else "text",
                 fill=t["ink"], anchor="end")
    for p, (title, value, label) in enumerate(panels):
        x, room = 176 + p * 220, 128
        svg.text(title, x, top - 14, 15, font="bold", fill=t["ink"])
        largest = max(value(speed[c]) for c in order)
        for i, column in enumerate(order):
            v, y = value(speed[column]), top + band * i
            w = max(2, room * v / largest)
            bar(svg, x, y, w, 18, t["best"] if column in ("light", "balanced") else t["bar"])
            svg.text(label(v), x + w + 7, y + 14, 14, fill=t["ink"])
        svg.add('<path d="M%s %dV%d" stroke="%s"/>' % (num(x - 0.5), top - 4, top + band * len(order) - 12, t["muted"]))
    return svg.render("Size, packing time and peak memory for the Silesia test set with ZIP, 7-Zip and Compurr.")


def table(head, rows):
    """A Markdown table. Every column after the first is right-aligned."""
    lines = ["| " + " | ".join(head) + " |", "| --- |" + " ---: |" * (len(head) - 1)]
    return "\n".join(lines + ["| " + " | ".join(r) + " |" for r in rows])


def size_table(results, columns):
    rows = []
    for _, name, c in shown(results):
        best = min(c["packed"][k] for k in columns)
        cells = []
        for k in columns:
            text = f"{megabytes(c['packed'][k])} ({c['packed'][k] / c['bytes']:.1%})"
            cells.append(f"**{text}**" if c["packed"][k] == best else text)
        rows.append([name, megabytes(c["bytes"])] + cells)
    return table(["Files", "Original"] + [COLUMNS[k] for k in columns], rows)


def speed_table(results):
    rows = []
    for cid, name in CORPORA.items():
        for column, name2 in COLUMNS.items():
            r = results["speed"].get(cid, {}).get(column)
            if r:
                rows.append([f"{name}, {name2}", megabytes(r["bytes"]), f"{r['compress']['wall_s']:.1f} s",
                             f"{r['compress']['cpu_s']:.1f} s", f"{r['extract']['wall_s']:.1f} s",
                             f"{r['compress']['peak_commit_bytes'] / (1 << 20):,.0f} MiB",
                             f"{r['extract']['peak_commit_bytes'] / (1 << 20):,.0f} MiB"])
    return table(["Files and tool", "Packed", "Pack", "Pack, CPU", "Unpack", "Pack memory", "Unpack memory"], rows)


def source_table(results):
    rows = [f"| {name} | {c['files']:,} | {c['bytes']:,} | {c['recipe'][0].upper() + c['recipe'][1:]} |"
            for _, name, c in shown(results)]
    return "\n".join(["| Files | Count | Bytes | Where they come from |", "| --- | ---: | ---: | --- |"] + rows)


METHODS = {"jpeg": "Lepton", "deflate": "Old compression opened, contents packed again", "pcm": "FLAC",
           "pixels": "Pixel prediction", "exec": "LZMA2 with jump addresses rewritten",
           "generic": "PPMd or LZMA2, whichever is smaller", "stored": "Stored as it is", "dup": "Same as another file, stored once"}


def sample_table(results):
    rows = [f"| {c['name']} | {c['bytes']:,} | {METHODS[c['route']]} |" for c in results["sample"]["contents"]]
    return "\n".join(["| File | Bytes | Method |", "| --- | ---: | --- |"] + rows)


def blocks(results):
    """The generated parts of the pages in PAGES, by the name in their marker."""
    return {"sizes": size_table(results, ("zip", "7z-ultra", "light", "balanced")),
            "all-sizes": size_table(results, tuple(COLUMNS)),
            "speed": speed_table(results), "sources": source_table(results),
            "sample": sample_table(results)}


BLOCK_RE = re.compile(r"(<!-- results:([a-z-]+) -->\n).*?(<!-- /results -->)", re.S)


def with_tables(text, tables):
    return BLOCK_RE.sub(lambda m: m.group(1) + tables[m.group(2)] + "\n" + m.group(3), text)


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
    glyphs, mascot, results = load_glyphs(), Mascot(ROOT), load_results()
    yield "assets/icon.svg", icon_svg(mascot)
    yield f"{OUT_DIR}/windows.svg", download(glyphs)
    for theme in THEMES:
        yield f"{OUT_DIR}/hero-{theme}.svg", hero(glyphs, mascot, theme, results)
        yield f"{OUT_DIR}/night-{theme}.svg", night_strip(glyphs, mascot, theme)
        yield f"{OUT_DIR}/steps-{theme}.svg", steps(glyphs, mascot, theme)
        yield f"{OUT_DIR}/sizes-{theme}.svg", size_chart(glyphs, results, theme)
        yield f"{OUT_DIR}/cost-{theme}.svg", cost_chart(glyphs, results, theme)


def pages():
    """The Markdown pages with their tables filled from the results."""
    tables = blocks(load_results())
    for name in PAGES:
        yield name, with_tables((ROOT / name).read_text(encoding="utf-8"), tables)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail on stale illustrations or tables")
    args = parser.parse_args()
    files = {**dict(artwork()), **dict(pages())}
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
        sys.exit("Stale artwork or tables: " + ", ".join(changed))
    print(f"{len(files)} illustrations and pages, {len(changed)} updated")


if __name__ == "__main__":
    main()
