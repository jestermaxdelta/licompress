#!/usr/bin/env python3
"""Leak check: nothing that gets published may identify the machine it was made on.

    python tools/check_leaks.py              scan the publishable paths (docs/plan/CONTRACTS.md 14)
    python tools/check_leaks.py PATH...      scan these files or folders instead
    python tools/check_leaks.py --root DIR   scan another checkout (the self-test uses this)

Looked for, without regard to case:

- the user profile path in every spelling: any drive prefix, backslashes (also doubled, as in
  JSON or Rust strings), forward slashes, URL escapes, dashes, and the 8.3 short form;
- the Windows user name and the profile folder's long and short names, as whole words; a space
  in a name may also be written %20, +, -, _, a dot, an escape, or left out;
- the computer name, as a whole word;
- the two working names the product and its mascot had before the naming council
  (docs/plan/NAME.md): the first anywhere, the second as a whole word or a camelCase part.

All of them are read from the environment when the script runs, or spelled in pieces below, so
this file never contains what it looks for. Text files are searched whole. Binary files are
searched as UTF-8 and as UTF-16 in both byte orders; zip members (also .docx, .xlsx, .pptx) and
gzip streams are unpacked and searched too, and a part that cannot be unpacked is named in a
note. Other compressed payloads (the .purr goldens, PNG pixel data, PDF streams) are not
unpacked, and a name of several words is not recognised by one of its words alone. Inside a git checkout a folder gives its tracked and
its untracked, not ignored, files: ignored files are never published. A file named outright is
always scanned, which is how a built program is checked before it is released:

    python tools/check_leaks.py target/release/compurr.exe target/release/purr.exe

Exit code 0: clean. 1: at least one hit. 2: nothing could be scanned.
"""

import argparse
import io
import os
import re
import subprocess
import sys
import zipfile
import zlib

PATHS = ["README.md", "assets", "bench", "tools", "crates", "vendor", "testdata", "docs/FORMAT.md",
         "THIRD-PARTY-LICENSES.md", "LICENSES", "LICENSE-APACHE", "LICENSE-MIT", "Cargo.toml", "Cargo.lock",
         ".cargo", ".gitignore", ".github"]

OLD_PRODUCT = "lip" "ress"
OLD_MASCOT = "t" "un"

SEP = r"(?:\\+|/+|%5c|%2f|-+)"                        # between folders; dashes: paths flattened into a name
SPACE = r"(?:[\s+\-_.]|%20|%2520|\\ |\\u0020)*"       # where a name has a space; also nothing at all
INNER_LIMIT = 64 << 20   # most bytes read from one zip member or gzip stream
PRINTABLE_RUN = 8        # a short whole word in a binary file counts only inside real text


def short_path(path):
    """The 8.3 form of an existing path, or the path itself."""
    if os.name != "nt" or not os.path.exists(path):
        return path
    import ctypes
    buf = ctypes.create_unicode_buffer(32768)
    n = ctypes.windll.kernel32.GetShortPathNameW(path, buf, len(buf))
    return buf.value if 0 < n < len(buf) else path


def _literal(s):
    return SPACE.join(re.escape(part) for part in s.casefold().split(" "))


def _word(s):
    return r"(?<![^\W_])" + _literal(s) + r"(?![^\W_])"


def needles(env=os.environ, short=short_path):
    """[(kind, compiled pattern)], most specific first. Patterns run on case-folded text."""
    profile = env.get("USERPROFILE") or os.path.expanduser("~")
    user = env.get("USERNAME") or env.get("USER") or ""
    host = env.get("COMPUTERNAME") or ""
    if not host:
        import platform
        host = platform.node()

    out, names, skipped = [], {user}, []
    for form in {profile, short(profile)}:
        parts = [p for p in re.split(r"[\\/]+", form) if p and not re.fullmatch(r"[A-Za-z]:", p)]
        if parts:
            names.add(parts[-1])
        if len(parts) >= 2:
            out.append(("profile path", re.compile(SEP.join(_literal(p) for p in parts) + r"(?![^\W_])")))
    for kind, values in (("user name", names), ("computer name", {host})):
        for value in sorted(values, key=len, reverse=True):
            if len(value) >= 3:
                out.append((kind, re.compile(_word(value))))
            elif value:
                skipped.append("%s %r is shorter than 3 characters and is not searched for" % (kind, value))
    out.append(("old name", re.compile(re.escape(OLD_PRODUCT))))
    out.append(("old name", re.compile(r"(?<![a-z])" + OLD_MASCOT + r"(?![a-z])")))
    return out, skipped


# The mascot's old name as a camelCase part of an identifier: at its start, in the middle or at
# its end. Runs on text as written.
CAMEL = re.compile(r"(?:(?<![A-Z])%s|(?<![A-Za-z])%s)(?=[A-Z])|(?<=[a-z])%s(?![a-z])"
                   % (OLD_MASCOT.capitalize(), OLD_MASCOT, OLD_MASCOT.capitalize()))


def _views(data):
    """(label, text, is_text) for every way the bytes may hold readable text."""
    for bom, codec in ((b"\xff\xfe", "utf-16-le"), (b"\xfe\xff", "utf-16-be")):
        if data.startswith(bom) and len(data) % 2 == 0:
            try:
                return [("", data[2:].decode(codec), True)]
            except UnicodeDecodeError:
                break
    if b"\x00" not in data:
        try:
            return [("", data.decode("utf-8"), True)]
        except UnicodeDecodeError:
            pass
    views = [("utf-8", data.decode("utf-8", "replace"), False)]
    for codec in ("utf-16-le", "utf-16-be"):
        for skip in (0, 1):
            views.append(("%s+%d" % (codec, skip), data[skip:].decode(codec, "replace"), False))
    return views


def _in_printable_run(text, start, end):
    def printable(c):
        return " " <= c <= "~"
    while start > 0 and printable(text[start - 1]):
        start -= 1
    while end < len(text) and printable(text[end]):
        end += 1
    return end - start >= PRINTABLE_RUN


def scan_bytes(data, patterns):
    """Hits in one blob: [(kind, where, excerpt)]. At most one hit per kind and line."""
    hits, seen = [], set()
    for label, text, is_text in _views(data):
        folded = text.casefold()
        # Offsets in the folded text fit the text as written unless folding changed its length
        # (the German sharp s does); then lines and excerpts come from the folded text.
        shown = text if len(folded) == len(text) else folded
        found = [(kind, m, shown) for kind, pat in patterns for m in pat.finditer(folded)]
        found += [("old name", m, text) for m in CAMEL.finditer(text)]
        for kind, m, source in sorted(found, key=lambda f: f[1].start()):
            short_word = kind == "old name" and len(m.group()) < 5
            if short_word and not is_text and not _in_printable_run(source, m.start(), m.end()):
                continue
            line = source.count("\n", 0, m.start()) + 1
            # A user name inside a profile path is one finding, not two.
            if (label, line, kind) in seen or (kind == "user name" and (label, line, "profile path") in seen):
                continue
            seen.add((label, line, kind))
            a = max(source.rfind("\n", 0, m.start()) + 1, m.start() - 60)
            b = source.find("\n", m.end())
            b = min(len(source) if b < 0 else b, m.end() + 60)
            excerpt = "".join(c if c.isprintable() else "." for c in source[a:b]).strip()
            where = "line %d" % line if is_text else "binary, as %s" % label
            hits.append((kind, where, excerpt))
    return hits


def _inner(data, depth=0):
    """(name, bytes) for what a zip or gzip file holds, archives inside archives included.

    The bytes are None for a part that could not be unpacked (a damaged or hostile fixture);
    its packed bytes were searched as part of the outer file.
    """
    found = []
    if data[:2] == b"\x1f\x8b":
        try:    # a stream that was cut off still gives what it holds
            found.append(("gzip stream", zlib.decompressobj(zlib.MAX_WBITS | 16).decompress(data, INNER_LIMIT)))
        except zlib.error:
            found.append(("gzip stream", None))
    elif data[:4] == b"PK\x03\x04" or zipfile.is_zipfile(io.BytesIO(data)):
        try:
            archive = zipfile.ZipFile(io.BytesIO(data))
            members = [info for info in archive.infolist() if not info.is_dir()]
        except Exception:
            members = []
            found.append(("zip directory", None))
        for info in members:
            try:
                with archive.open(info) as f:
                    found.append((info.filename, f.read(INNER_LIMIT)))
            except Exception:
                found.append((info.filename, None))
    for name, blob in found:
        yield name, blob
        if blob and depth < 2:
            for inner_name, inner in _inner(blob, depth + 1):
                yield name + " > " + inner_name, inner


def list_files(root, paths):
    """Files to scan under root, as sorted relative paths with forward slashes, and missing paths."""
    present = [p for p in paths if os.path.exists(os.path.join(root, p))]
    missing = [p for p in paths if p not in present]
    files = [p for p in present if os.path.isfile(os.path.join(root, p))]   # named outright: always scanned
    folders = [p for p in present if p not in files]
    listed = None
    if folders and os.path.exists(os.path.join(root, ".git")):
        try:
            out = subprocess.run(["git", "-C", root, "ls-files", "-z", "--cached", "--others",
                                  "--exclude-standard", "--"] + folders, capture_output=True, check=True).stdout
            listed = [f for f in out.decode("utf-8", "surrogateescape").split("\0") if f]
        except (OSError, subprocess.CalledProcessError):
            listed = None
    if listed is None:
        listed = [os.path.relpath(os.path.join(folder, name), root)
                  for p in folders for folder, _, names in os.walk(os.path.join(root, p)) for name in names]
    files = sorted({f.replace("\\", "/") for f in files + listed if os.path.isfile(os.path.join(root, f))})
    return files, missing


def scan(root, paths, patterns):
    """(hits, number of files, notes); a hit is (file, kind, where, excerpt)."""
    files, missing = list_files(root, paths)
    hits = []
    notes = ["not present, skipped: " + ", ".join(missing)] if missing else []
    for rel in files:
        for kind, _, excerpt in scan_bytes(rel.encode("utf-8", "surrogateescape"), patterns):
            hits.append((rel, kind, "file name", excerpt))
        try:
            with open(os.path.join(root, rel), "rb") as f:
                data = f.read()
        except OSError as e:
            if os.path.exists(os.path.join(root, rel)):     # there, but not checked: never report it clean
                hits.append((rel, "unreadable", "whole file", e.strerror or type(e).__name__))
            continue                                        # gone since it was listed: another program removed it
        hits += [(rel, kind, where, excerpt) for kind, where, excerpt in scan_bytes(data, patterns)]
        for name, inner in _inner(data):
            if inner is None:
                notes.append("%s: %s could not be unpacked, only its packed bytes were searched" % (rel, name))
                continue
            for kind, where, excerpt in scan_bytes(name.encode("utf-8", "replace") + b"\n" + inner, patterns):
                hits.append((rel, kind, "inside %s, %s" % (name, where), excerpt))
    return hits, len(files), notes


def main(argv=None):
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ap = argparse.ArgumentParser(description="Fail when a publishable file names this machine or an old working name.")
    ap.add_argument("--root", default=here, help="checkout to scan (default: the one this script is in)")
    ap.add_argument("paths", nargs="*", help="files or folders under the root (default: the publishable paths)")
    args = ap.parse_args(argv)

    patterns, skipped = needles()
    hits, count, notes = scan(args.root, args.paths or PATHS, patterns)
    for rel, kind, where, excerpt in hits:
        print("%s: %s (%s): %s" % (rel, kind, where, excerpt))
    for note in skipped + notes:
        print("note: " + note)
    if count == 0:
        print("check_leaks: nothing to scan under " + args.root)
        return 2
    print("check_leaks: %d files scanned, %d hit%s" % (count, len(hits), "" if len(hits) == 1 else "s"))
    return 1 if hits else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
    sys.exit(main())
