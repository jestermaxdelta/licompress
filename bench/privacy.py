"""Nothing in a results file may identify the machine's user (CONTRACTS.md 13.1).

Paths become {bin}, {corpus}, {out} and {tools}; the user profile path in any spelling (also the
8.3 short form), the user name and the computer name are scrubbed from every stored string.
"""

import json
import os
import re

import winproc


def _spellings(path):
    out = set()
    for p in (path, winproc.short_path(path) if os.path.exists(path) else path):
        p = p.rstrip("\\/")
        if p:
            out.update({p, p.replace("\\", "/"), p.replace("/", "\\"), p.replace("\\", "\\\\")})
    return sorted(out, key=len, reverse=True)


class Scrubber:
    """Replaces known roots with placeholders, then any trace of the user's identity."""

    def __init__(self, roots=None, profile=None, user=None, host=None):
        self.roots = []
        for placeholder, path in (roots or {}).items():
            for s in _spellings(os.path.abspath(path)):
                self.roots.append((s, "{%s}" % placeholder))
        self.roots.sort(key=lambda r: len(r[0]), reverse=True)
        profile = profile if profile is not None else os.environ.get("USERPROFILE", "")
        host = host if host is not None else os.environ.get("COMPUTERNAME", "")
        homes = _spellings(profile) if profile else []
        names = {user if user is not None else os.environ.get("USERNAME", "")}
        names.update(os.path.basename(h.rstrip("\\/")) for h in homes)
        self.homes = [(h, "{home}") for h in homes]
        # Names are replaced only as whole words, so a short user name such as "dev" leaves "device" alone.
        self.words = [(n, "{user}") for n in sorted(names, key=len, reverse=True) if len(n) >= 3]
        if len(host) >= 3:
            self.words.append((host, "{host}"))

    def text(self, s):
        for root, ph in self.roots:
            s = _ireplace(s, root, ph)
        for home, ph in self.homes:
            s = _ireplace(s, home, ph)
        for word, ph in self.words:
            s = _ireplace(s, word, ph, whole_word=True)
        return s

    def __call__(self, obj):
        if isinstance(obj, str):
            return self.text(obj)
        if isinstance(obj, list):
            return [self(v) for v in obj]
        if isinstance(obj, dict):
            return {self.text(k): self(v) for k, v in obj.items()}
        return obj


def _ireplace(s, old, new, whole_word=False):
    if old.lower() not in s.lower():
        return s
    pattern = re.escape(old)
    if whole_word:
        pattern = r"(?<![A-Za-z0-9])" + pattern + r"(?![A-Za-z0-9])"
    return re.sub(pattern, lambda m: new, s, flags=re.IGNORECASE)


def write_json(path, obj, scrubber=None):
    """Scrub, then write UTF-8 JSON with a trailing newline, through a temp file and a rename."""
    scrubber = scrubber or Scrubber()
    data = json.dumps(scrubber(obj), indent=1, ensure_ascii=False) + "\n"
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        f.write(data)
    os.replace(tmp, path)
    return data
