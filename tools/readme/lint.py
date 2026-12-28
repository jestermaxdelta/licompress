"""Validate the standalone GitHub README and its local illustrations."""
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


def problems(text):
    """Keep provisional benchmark material in the linked lab notes, off the front page."""
    if re.search(r"<!--(?:stat|table|tiles|claims|charts|run|silesia)\b|assets/readme/(?:stat|bench)-|\d+(?:\.\d+)?%", text):
        yield "Benchmark results belong in the versioned benchmark notes"
    if re.search(r"OWNER/|shields\.io|badgen\.net|<script|<iframe|<[^>]*\s(?:style|class)=", text, re.I):
        yield "Placeholder, dynamic badge or unsupported markup"
    targets = set(re.findall(r'(?:src|srcset|href)="([^"]+)"', text))
    targets.update(re.findall(r"\]\(([^)\s]+)\)", text))
    for link in (DOWNLOAD, RELEASE):
        if link not in targets:
            yield f"Missing current release link {link}"
    anchors = {"#" + h.lower().replace(" ", "-") for h in re.findall(r"^#{1,6} (.+)$", text, re.M)}
    weight = len(text.encode("utf-8"))
    for link in sorted(targets - anchors - {DOWNLOAD, RELEASE, BASE + "/issues"}):
        path = (ROOT / link).resolve()
        if not path.is_relative_to(ROOT) or not path.is_file():
            yield f"Unexpected or broken link {link}"
        elif path.is_relative_to(IMAGES) or path.suffix in (".svg", ".png", ".gif"):
            weight += path.stat().st_size
    if weight > 2_000_000:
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
    if errors:
        sys.exit("\n".join(errors))
    print("README links, artwork, release version and caveats passed")
