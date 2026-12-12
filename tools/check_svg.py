#!/usr/bin/env python3
"""Check that the mascot's SVGs draw the same picture as its PNGs.

    cargo run --release -p compurr-mascot --example sheet -- <folder>
    python tools/check_svg.py <folder> [<folder> ...]
    python tools/check_svg.py assets/mascot assets/win

Every `<name>.svg` in a folder is rasterised by the installed Playwright Chromium (local content
only: the page is built in memory and every network request is refused) at the size the SVG
declares, and compared with `<name>-<size>.png` from the same run, which tiny-skia drew. Where
there is no such PNG but a `<name>.ico`, the icon's image of that size is the reference (the app
icon in assets/win). Both are premultiplied first, so colour under transparent pixels does not
count.

Two renderers never agree on every anti-aliased edge pixel, so the comparison is loose: edge
disagreements are thin lines, a missing, moved or recoloured part is a patch. A pair fails when

- some channel of a pixel differs by more than BAD_STEP in more than BLOB_LIMIT 2 x 2 blocks
  whose four pixels all differ that much, or
- the mean absolute difference per channel is above MEAN_LIMIT (0..255 scale).

Calibration (sheet of 2026-12-03, 26 SVGs at 192 px and 32 px): matching pairs had no such block
at BAD_STEP 24 (up to 3 at 16, up to 9 at 12) and a mean of at most 1.95. Deleting any single
visible path from sit, loaf, knead-a, paused, tray-idle or tray-done gave 4 to 5,283 blocks, one
pixel of shift 106 to 949; the only deletions not caught were parts hidden under others and a
one-pixel forehead stripe in a 32 px tray icon. Exit status: 0 all pairs agree, 1 a pair differs or
a PNG is missing, 2 usage. Needs Playwright with Chromium, and Pillow.
"""

import io
import pathlib
import re
import sys

BAD_STEP = 24
BLOB_LIMIT = 2
MEAN_LIMIT = 3.0


def premultiplied(image):
    pixels = getattr(image, "get_flattened_data", image.getdata)()
    return [(r * a // 255, g * a // 255, b * a // 255, a) for r, g, b, a in pixels]


def reference(folder, stem, px):
    """The picture an SVG is compared with, and its name; (None, name) when there is none."""
    from PIL import Image

    png = folder / f"{stem}-{px}.png"
    if png.exists():
        return Image.open(png).convert("RGBA"), png.name
    ico = folder / f"{stem}.ico"
    if not ico.exists():
        return None, png.name
    icon = Image.open(ico)
    if (px, px) not in icon.info.get("sizes", ()):
        return None, f"a {px} px image in {ico.name}"
    icon.size = (px, px)
    return icon.convert("RGBA"), ico.name


def compare(svg_png, b):
    """(mean, blocks) or an error text."""
    from PIL import Image

    a = Image.open(io.BytesIO(svg_png)).convert("RGBA")
    if a.size != b.size:
        return f"size {a.size} against {b.size}"
    pa, pb = premultiplied(a), premultiplied(b)
    total = 0
    bad = []
    for p, q in zip(pa, pb):
        d = [abs(x - y) for x, y in zip(p, q)]
        total += sum(d)
        bad.append(max(d) > BAD_STEP)
    n = a.size[0]
    blocks = sum(
        1
        for y in range(n - 1)
        for x in range(n - 1)
        if bad[y * n + x] and bad[y * n + x + 1] and bad[(y + 1) * n + x] and bad[(y + 1) * n + x + 1]
    )
    return total / (len(pa) * 4), blocks


def main():
    if len(sys.argv) < 2:
        print("usage: python tools/check_svg.py <folder with SVGs and their PNGs> [<folder> ...]", file=sys.stderr)
        return 2
    svgs = []
    for folder in map(pathlib.Path, sys.argv[1:]):
        found = sorted(folder.glob("*.svg"))
        if not found:
            print(f"no SVG files in {folder}", file=sys.stderr)
            return 1
        svgs += found

    from playwright.sync_api import sync_playwright

    failures = 0
    worst = (0.0, 0)
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page(device_scale_factor=1)
        page.route("**/*", lambda route: route.abort())
        for svg_path in svgs:
            text = svg_path.read_text(encoding="utf-8")
            size = re.search(r'width="(\d+)"', text)
            if not size:
                print(f"FAIL {svg_path.name}: no width")
                failures += 1
                continue
            px = int(size.group(1))
            ref, ref_name = reference(svg_path.parent, svg_path.stem, px)
            if ref is None:
                print(f"FAIL {svg_path.name}: {ref_name} is missing")
                failures += 1
                continue
            page.set_viewport_size({"width": px + 16, "height": px + 16})
            page.set_content(
                "<!doctype html><html><body style='margin:0;background:transparent'>"
                + text.replace("<svg ", "<svg style='display:block' ", 1)
                + "</body></html>"
            )
            result = compare(page.locator("svg").screenshot(omit_background=True), ref)
            if isinstance(result, str):
                print(f"FAIL {svg_path.name}: {result}")
                failures += 1
                continue
            mean, blocks = result
            worst = (max(worst[0], mean), max(worst[1], blocks))
            ok = mean <= MEAN_LIMIT and blocks <= BLOB_LIMIT
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {svg_path.name} against {ref_name}: mean {mean:.3f}, blocks {blocks}")
        browser.close()
    print(
        f"{len(svgs)} SVGs, {failures} failing; worst mean {worst[0]:.3f} (limit {MEAN_LIMIT}), "
        f"worst blocks {worst[1]} (limit {BLOB_LIMIT})"
    )
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
