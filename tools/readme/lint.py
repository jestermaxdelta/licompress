"""Validate the GitHub pages, their local pictures and the figures in their text."""
import pathlib
import re
import sys
import tomllib
import xml.etree.ElementTree as ET

import build

ROOT = build.ROOT
IMAGES = ROOT / build.OUT_DIR
BASE = f"https://github.com/{build.REPO}"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
DOWNLOAD = f"{BASE}/releases/download/v{VERSION}/Compurr-{VERSION}-windows-x64.zip"
RELEASE = f"{BASE}/releases/tag/v{VERSION}"


def svg_problems(path):
    text = path.read_text(encoding="utf-8")
    try:
        root = ET.fromstring(text)
    except ET.ParseError as e:
        return ["not well-formed: %s" % e]
    out = []
    for el in root.iter():
        tag = el.tag.split("}")[-1]
        if tag in ("script", "foreignObject", "image", "text", "font", "iframe"):
            out.append("element <%s>" % tag)
        for key, value in el.attrib.items():
            name = key.split("}")[-1]
            if name == "href" and not value.startswith("#"):
                out.append("external href %s" % value[:60])
            if name.lower().startswith("on"):
                out.append("event attribute %s" % name)
    bare = text.replace('xmlns="http://www.w3.org/2000/svg"', "")
    for word in ("font-family", "@font-face", "@import", "url(", "http:", "https:", "javascript:", "data:"):
        if word in bare:
            out.append("contains %s" % word)
    return out


def measured_percentages(results):
    """Every share and saving the results file supports, as the text may write them."""
    out = set()
    for c in [*results["corpora"].values(), results["sample"]]:
        for packed in c["packed"].values():
            share = packed / c["bytes"]
            for v in (share, 1 - share):
                out.update((f"{v:.0%}", f"{v:.1%}"))
    return out


def targets(text):
    return set(re.findall(r'(?:src|srcset|href)="([^"]+)"', text)) | set(re.findall(r"\]\(([^)\s]+)\)", text))


def broken_links(text, base):
    """Links of a page that lead nowhere, or away from this repository."""
    anchors = {"#" + re.sub(r"[^\w\- ]", "", h.lower()).replace(" ", "-") for h in re.findall(r"^#{1,6} (.+)$", text, re.M)}
    for link in sorted(targets(text) - anchors - {DOWNLOAD, RELEASE, BASE + "/issues"}):
        path = (base / link.split("#")[0]).resolve()
        if link.startswith("#") or not path.is_relative_to(ROOT) or not path.exists():
            yield f"Unexpected or broken link {link}"


def problems(text):
    """The front page: release links, pictures, required caveats and percentages with a measurement behind them."""
    prose = build.BLOCK_RE.sub("", text)
    measured = measured_percentages(build.load_results())
    for figure in sorted(set(re.findall(r"\d+(?:\.\d+)?%", prose)) - measured):
        yield f"{figure} is not in the measured results"
    if re.search(r"OWNER/|shields\.io|badgen\.net|<script|<iframe|<[^>]*\s(?:style|class)=", text, re.I):
        yield "Placeholder, dynamic badge or unsupported markup"
    if re.search(r"\b[A-Z]+_[A-Z]+\b", prose):
        yield "Unfilled placeholder"
    links = targets(text)
    for link in (DOWNLOAD, RELEASE):
        if link not in links:
            yield f"Missing current release link {link}"
    yield from broken_links(text, ROOT)
    pictures = [ROOT / link for link in links if link.startswith(build.OUT_DIR + "/")]
    if len(text.encode("utf-8")) + sum(p.stat().st_size for p in pictures if p.is_file()) > 2_000_000:
        yield "README and images exceed 2 MB"
    for path in [*IMAGES.glob("*.svg"), ROOT / "assets/icon.svg"]:
        if path.stem.endswith("-light") and not path.with_name(path.stem[:-5] + "dark.svg").exists():
            yield f"Missing dark variant of {path.name}"
        for problem in svg_problems(path):
            yield f"{path.name} {problem}"
    for phrase in ("unsigned", "no password or encryption", "skipped files", "before giving the archive",
                   "--salvage", "no recovery record", "alternate data streams", "Windows 10 is untested",
                   "--no-default-features", "separate backup"):
        if phrase not in text:
            yield f"Missing caveat or instruction {phrase}"


if __name__ == "__main__":
    errors = list(problems((ROOT / "README.md").read_text(encoding="utf-8")))
    for name in build.PAGES[1:]:
        page = ROOT / name
        errors += [f"{name}: {e}" for e in broken_links(page.read_text(encoding="utf-8"), page.parent)]
    if errors:
        sys.exit("\n".join(errors))
    print("Links, artwork, release version, measured percentages and caveats passed")
