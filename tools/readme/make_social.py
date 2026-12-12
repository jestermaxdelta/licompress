"""Writes assets/readme/social-preview.png (1280 x 640), the picture a link to the repository shows.

Developer tool, not run by build.py and not covered by `build.py --check`: a PNG needs a
renderer, and build.py uses the standard library only. Needs Playwright with Chromium.
The drawing itself comes from build.social_svg, so it is made of the same mascot shapes and
font outlines as every other picture. The file is uploaded by hand in the repository's settings.

    python tools/readme/make_social.py
"""
import pathlib
import sys

from playwright.sync_api import sync_playwright

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import build  # noqa: E402

OUT = build.ROOT / build.OUT_DIR / "social-preview.png"


def main():
    svg = build.social_svg(build.load_glyphs(), build.Mascot(build.ROOT))
    with sync_playwright() as p:
        browser = p.chromium.launch()
        page = browser.new_page(viewport={"width": 1280, "height": 640})
        page.set_content("<body style='margin:0'>%s</body>" % svg)
        page.screenshot(path=str(OUT))
        browser.close()
    print("wrote %s: %d bytes" % (OUT.relative_to(build.ROOT).as_posix(), OUT.stat().st_size))
    return 0


if __name__ == "__main__":
    sys.exit(main())
