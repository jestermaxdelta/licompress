"""Renders the README and its images to PNG so that a person can look at them.

Developer tool, not run by build.py. Needs Playwright with Chromium; nothing leaves this
machine (pages are loaded from local files).

    python tools/readme/preview.py sheets OUT_DIR    every SVG at its real size, grouped on sheets,
                                                     light files on #FFFFFF, dark files on #0D1117,
                                                     files without a theme on both
    python tools/readme/preview.py hero OUT_DIR      the hero animation at fixed times, and the
                                                     reduced-motion frame, both themes
    python tools/readme/preview.py page OUT_DIR      README.md as GitHub lays it out, 1012 px and
                                                     400 px wide, both themes
"""
import html
import pathlib
import re
import sys

from playwright.sync_api import sync_playwright

ROOT = pathlib.Path(__file__).resolve().parents[2]
ASSETS = ROOT / "assets" / "readme"
BG = {"light": "#FFFFFF", "dark": "#0D1117"}
FG = {"light": "#1F2328", "dark": "#F0F6FC"}
HERO_TIMES = [0.6, 1.6, 2.15, 3.0, 4.6, 5.9, 6.6, 7.2, 9.5]


def groups():
    """Sheet name -> list of (file, theme)."""
    out = {}
    for path in sorted(ASSETS.glob("*.svg")) + [ROOT / "assets" / "icon.svg"]:
        m = re.match(r"(.+)-(light|dark)$", path.stem)
        kind = re.match(r"[a-z]+", path.stem).group(0)
        if path.stem.startswith("drop-step"):
            kind = "step"
        elif path.stem.startswith("drop-standin"):
            kind = "standin"
        if m:
            out.setdefault("%s-%s" % (kind, m.group(2)), []).append((path, m.group(2)))
        else:
            for theme in BG:
                out.setdefault("%s-%s" % (kind, theme), []).append((path, theme))
    return out


def sheet_html(items, theme):
    cells = "".join('<figure><img src="%s"><figcaption>%s</figcaption></figure>'
                    % (p.as_uri(), html.escape(p.name)) for p, _ in items)
    return ("<!doctype html><meta charset=utf-8><style>body{margin:0;padding:16px;background:%s;color:%s;"
            "font:11px sans-serif;display:flex;flex-wrap:wrap;gap:16px;align-items:flex-start}"
            "figure{margin:0}figcaption{opacity:.7;margin-top:4px}img{display:block}</style>%s"
            % (BG[theme], FG[theme], cells))


def sheets(browser, out):
    for name, items in sorted(groups().items()):
        theme = name.rsplit("-", 1)[1]
        chunk = 6 if name.startswith("bench") else 40
        for n in range(0, len(items), chunk):
            page = browser.new_page(viewport={"width": 1340, "height": 400})
            page.emulate_media(reduced_motion="reduce")
            src = out / "_sheet.html"
            src.write_text(sheet_html(items[n:n + chunk], theme), encoding="utf-8")
            page.goto(src.as_uri())
            target = out / ("sheet-%s%s.png" % (name, "-%d" % (n // chunk + 1) if len(items) > chunk else ""))
            page.screenshot(path=str(target), full_page=True)
            page.close()
            print(target.name)


def hero(browser, out):
    for theme in BG:
        uri = (ASSETS / ("hero-%s.svg" % theme)).as_uri()
        page = browser.new_page(viewport={"width": 838, "height": 300})
        page.goto(uri)
        for t in HERO_TIMES:
            page.evaluate("t => document.getAnimations().forEach(a => { a.pause(); a.currentTime = t * 1000; })", t)
            target = out / ("hero-%s-t%04.1f.png" % (theme, t))
            page.screenshot(path=str(target))
            print(target.name)
        page.close()
        page = browser.new_page(viewport={"width": 838, "height": 300})
        page.emulate_media(reduced_motion="reduce")
        page.goto(uri)
        count = page.evaluate("document.getAnimations().length")
        target = out / ("hero-%s-reduced.png" % theme)
        page.screenshot(path=str(target))
        print(target.name, "running animations with reduced motion:", count)
        page.close()


# A small Markdown reader: just what README.md uses.

def inline(s):
    codes = []

    def keep(m):
        codes.append("<code>%s</code>" % html.escape(m.group(1)))
        return "\x00%d\x00" % (len(codes) - 1)

    s = re.sub(r"`([^`]+)`", keep, s)
    s = re.sub(r"\[([^\]]+)\]\(([^)]+)\)", r'<a href="\2">\1</a>', s)
    s = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", s)
    return re.sub(r"\x00(\d+)\x00", lambda m: codes[int(m.group(1))], s)


def to_html(md):
    md = re.sub(r"<!--.*?-->", "", md, flags=re.S)
    lines = md.split("\n")
    out, i = [], 0
    while i < len(lines):
        line = lines[i]
        if line.startswith("```"):
            j = i + 1
            while not lines[j].startswith("```"):
                j += 1
            out.append("<pre><code>%s</code></pre>" % html.escape("\n".join(lines[i + 1:j])))
            i = j + 1
        elif re.match(r"#{1,6} ", line):
            n = len(line) - len(line.lstrip("#"))
            text = line[n + 1:]
            anchor = re.sub(r"[^\w\- ]", "", text.lower()).replace(" ", "-")
            out.append('<h%d id="%s">%s</h%d>' % (n, anchor, inline(text), n))
            i += 1
        elif line.startswith("|"):
            j = i
            while j < len(lines) and lines[j].startswith("|"):
                j += 1
            rows = [[c.strip() for c in re.split(r"(?<!\\)\|", r.strip()[1:-1])] for r in lines[i:j]]
            align = [' align="right"' if a.endswith(":") and not a.startswith(":") else
                     (' align="center"' if a.startswith(":") and a.endswith(":") else "") for a in rows[1]]
            cell = lambda tag, r: "".join("<%s%s>%s</%s>" % (tag, align[k] if k < len(align) else "",
                                                             inline(c.replace("\\|", "|")), tag) for k, c in enumerate(r))
            out.append("<table><thead><tr>%s</tr></thead><tbody>%s</tbody></table>"
                       % (cell("th", rows[0]), "".join("<tr>%s</tr>" % cell("td", r) for r in rows[2:])))
            i = j
        elif re.match(r"(- |\d+\. )", line):
            tag = "ul" if line.startswith("- ") else "ol"
            items = []
            while i < len(lines) and re.match(r"(- |\d+\. )", lines[i]):
                items.append("<li>%s</li>" % inline(re.sub(r"^(- |\d+\. )", "", lines[i])))
                i += 1
            out.append("<%s>%s</%s>" % (tag, "".join(items), tag))
        elif line.startswith("<"):
            j = i
            while j < len(lines) and lines[j].strip():
                j += 1
            out.append("\n".join(lines[i:j]))
            i = j
        elif line.strip():
            j = i
            while j < len(lines) and lines[j].strip() and not re.match(r"(```|#{1,6} |\||- |\d+\. |<)", lines[j]):
                j += 1
            out.append("<p>%s</p>" % inline(" ".join(lines[i:j])))
            i = j
        else:
            i += 1
    return "\n".join(out)


PAGE_CSS = """
:root{color-scheme:light dark;--bg:#fff;--fg:#1f2328;--line:#d1d9e0;--soft:#f6f8fa;--link:#0969da}
@media (prefers-color-scheme:dark){:root{--bg:#0d1117;--fg:#f0f6fc;--line:#3d444d;--soft:#151b23;--link:#4493f8}}
body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.5 -apple-system,"Segoe UI",Helvetica,Arial,sans-serif}
.md{box-sizing:content-box;width:COLUMNpx;margin:0 auto;padding:32px 0;word-wrap:break-word}
.md img{max-width:100%;box-sizing:content-box;border-style:none}
.md h1,.md h2{padding-bottom:.3em;border-bottom:1px solid var(--line)}
.md h1{font-size:2em;margin:.67em 0}.md h2{font-size:1.5em;margin:24px 0 16px}.md h3{font-size:1.25em;margin:24px 0 16px}
.md p,.md ul,.md ol,.md table,.md pre,.md details{margin:0 0 16px}.md ul,.md ol{padding-left:2em}.md li+li{margin-top:.25em}
.md a{color:var(--link);text-decoration:none}
.md code{font:85% ui-monospace,SFMono-Regular,Consolas,monospace;background:var(--soft);padding:.2em .4em;border-radius:6px}
.md pre{background:var(--soft);padding:16px;overflow:auto;border-radius:6px;line-height:1.45}.md pre code{background:none;padding:0;font-size:85%}
.md table{display:block;width:max-content;max-width:100%;overflow:auto;border-collapse:collapse}
.md th,.md td{padding:6px 13px;border:1px solid var(--line)}.md tr:nth-child(2n){background:var(--soft)}
.md summary{cursor:pointer}
"""


def page(browser, out):
    body = to_html((ROOT / "README.md").read_text(encoding="utf-8"))
    for width, column in ((1012, 838), (400, 324)):
        src = ROOT / ("_readme_preview_%d.html" % width)   # beside README.md so that relative paths work
        src.write_text('<!doctype html><meta charset=utf-8><style>%s</style><article class="md">%s</article>'
                       % (PAGE_CSS.replace("COLUMN", str(column)), body), encoding="utf-8")
        try:
            for theme in BG:
                pg = browser.new_page(viewport={"width": width, "height": 900})
                pg.emulate_media(color_scheme=theme, reduced_motion="reduce")
                pg.goto(src.as_uri())
                pg.evaluate("document.querySelectorAll('details').forEach(d => d.open = false)")
                overflow = pg.evaluate("document.documentElement.scrollWidth - window.innerWidth")
                total = pg.evaluate("document.documentElement.scrollHeight")
                step, n = 2400, 0
                for top in range(0, total, step):
                    n += 1
                    target = out / ("page-%d-%s-%02d.png" % (width, theme, n))
                    pg.screenshot(path=str(target), full_page=True,
                                  clip={"x": 0, "y": top, "width": width, "height": min(step, total - top)})
                print("page %d %s: %d px tall, %d part(s), sideways overflow %d px" % (width, theme, total, n, overflow))
                pg.close()
        finally:
            src.unlink()


def main():
    what, out = sys.argv[1], pathlib.Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    with sync_playwright() as p:
        browser = p.chromium.launch()
        {"sheets": sheets, "hero": hero, "page": page}[what](browser, out)
        browser.close()
    scrap = out / "_sheet.html"
    if scrap.exists():
        scrap.unlink()


if __name__ == "__main__":
    main()
