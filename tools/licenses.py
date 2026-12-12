#!/usr/bin/env python3
"""Writes THIRD-PARTY-LICENSES.md: what compurr.exe and purr.exe contain besides our own code.

    python tools/licenses.py            write the file
    python tools/licenses.py --check    exit 1 when the file on disk is stale

Licences, versions and licence files come from `cargo metadata --locked`. Which crates a build
really contains comes from `cargo tree --locked` on each binary's package, because the metadata
graph unifies features over the whole workspace, dev-dependencies included, and so lists crates
that no release build compiles. The LGPL statement is checked before it is written: generation
fails if a `--no-default-features` build would still contain a crate under a GPL-family licence.
Generation also fails when a licence text the file points to (LICENSES/GPL-3.0.txt, LICENSE-APACHE)
is missing or does not open with its title.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = "THIRD-PARTY-LICENSES.md"
TARGET = "x86_64-pc-windows-msvc"
BINARIES = (("compurr-app", "compurr.exe"), ("compurr-cli", "purr.exe"))
FONT_LICENSE = "crates/compurr-mascot/FONT-LICENSE.txt"
ARCHIVO_COPYRIGHT = "Copyright 2020 The Archivo Project Authors (https://github.com/Omnibus-Type/Archivo)"
# Licence texts in this repository that the generated file points to, with the lines each opens with.
GPL_TEXT, GPL_OPENING = "LICENSES/GPL-3.0.txt", ("GNU GENERAL PUBLIC LICENSE", "Version 3, 29 June 2007")
APACHE_TEXT, APACHE_OPENING = "LICENSE-APACHE", ("Apache License", "Version 2.0, January 2004")
LICENCE_FILE = re.compile(r"(?i)(licen[cs]e|copying|notice|unlicense)")
TREE_LINE = re.compile(r"(\d+)(\S+) v(\S+)( \(proc-macro\))?")
FENCE = "````"
# Licence ids that ask for no more than notices. A crate in the programs under anything else stops
# generation unless the --no-default-features builds leave it out and the LGPL section names it.
PERMISSIVE = {"MIT", "MIT-0", "Apache-2.0", "LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "0BSD", "Zlib",
              "CC0-1.0", "Unlicense", "Unicode-3.0"}


def cargo(*args):
    exe = shutil.which("cargo") or os.path.join(os.path.expanduser("~"), ".cargo", "bin", "cargo")
    try:
        run = subprocess.run([exe, *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
    except OSError as e:
        sys.exit("licenses.py: cannot run cargo: %s" % e)
    if run.returncode:
        sys.exit("licenses.py: cargo %s failed:\n%s" % (" ".join(args), run.stderr.strip()))
    return run.stdout


def tree(package, edges, *more):
    """Rows (depth, (name, version), is_proc_macro) of the package's dependency tree, in print order."""
    out = cargo("tree", "--locked", "--target", TARGET, "-p", package, "-e", edges,
                "--no-dedupe", "--prefix", "depth", *more)
    rows = []
    for line in out.splitlines():
        m = TREE_LINE.match(line)
        if m:
            rows.append((int(m[1]), (m[2], m[3]), bool(m[4])))
        elif line.strip():
            sys.exit("licenses.py: cargo tree printed a line this script cannot read: %r" % line)
    return rows


def linked(rows):
    """Crates whose code ends up in the binary: everything not at or below a proc-macro."""
    out, cut = set(), None
    for depth, key, macro in rows:
        if cut is not None and depth > cut:
            continue
        cut = depth if macro else None
        if not macro:
            out.add(key)
    return out


def licence_texts(packages):
    """[(text, ["crate version: FILE", ...])] for the licence files at each package root, equal texts merged."""
    groups = {}
    for p in packages:
        folder = os.path.dirname(p["manifest_path"])
        for name in sorted(os.listdir(folder)):
            path = os.path.join(folder, name)
            if not LICENCE_FILE.match(name) or not os.path.isfile(path):
                continue
            with open(path, encoding="utf-8", errors="replace") as f:
                lines = [line.rstrip() for line in f.read().splitlines()]
            text = "\n".join(lines).strip("\n")
            if not text:
                continue
            digest = hashlib.sha256(" ".join(text.split()).encode("utf-8")).hexdigest()
            groups.setdefault(digest, (text, []))[1].append("%s %s: %s" % (p["name"], p["version"], name))
    return sorted(groups.values(), key=lambda g: g[1])


def require_text(rel, opening):
    """Stop generation unless the file rel, under the repository root, opens with these lines."""
    try:
        with open(os.path.join(ROOT, rel), encoding="utf-8") as f:
            lines = [line.strip() for line in f.read().splitlines() if line.strip()]
    except (OSError, UnicodeDecodeError) as e:
        sys.exit("licenses.py: cannot read %s: %s" % (rel, e))
    if lines[:len(opening)] != list(opening):
        sys.exit("licenses.py: %s does not open with %s" % (rel, " / ".join(opening)))


def no_file_note(crates):
    """The sentence for crates [("name version", licence), ...] that ship no licence file, all under
    Apache-2.0 by their manifests. A crate under any other licence stops generation: its text is not here."""
    other = [name for name, licence in crates if licence != "Apache-2.0"]
    if other:
        sys.exit("licenses.py: %s ship no licence file and are not under Apache-2.0 alone, the one licence whose "
                 "text this repository holds for them; find their licence text" % other)
    require_text(APACHE_TEXT, APACHE_OPENING)
    return ("Published without a licence file: %s. The licence named in the manifest, `Apache-2.0`, applies; "
            "its text is `%s` at the root of this repository."
            % (", ".join("`%s`" % name for name, _ in crates), APACHE_TEXT))


def name_of(key):
    return "%s %s" % key


def table(header, rows):
    out = ["| " + " | ".join(header) + " |", "|" + "---|" * len(header)]
    out += ["| " + " | ".join(row) + " |" for row in rows]
    return "\n".join(out)


def generate():
    require_text(GPL_TEXT, GPL_OPENING)
    meta = json.loads(cargo("metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET))
    members = set(meta["workspace_members"])
    by_key = {}
    for p in meta["packages"]:
        if by_key.setdefault((p["name"], p["version"]), p) is not p:
            sys.exit("licenses.py: two packages are both %s %s" % (p["name"], p["version"]))

    def licence(key):
        p = by_key[key]
        return p["license"] or ("see the crate's file %s" % p["license_file"] if p["license_file"] else "")

    built, inside, lean = set(), {}, set()
    for package, exe in BINARIES:
        built |= {key for _, key, _ in tree(package, "normal,build")}
        inside[exe] = linked(tree(package, "normal"))
        lean |= {key for _, key, _ in tree(package, "normal,build", "--no-default-features")}
    unknown = sorted(k for k in built | lean if k not in by_key)
    if unknown:
        sys.exit("licenses.py: cargo tree names crates that cargo metadata does not: %s" % unknown)

    def third_party(keys):
        return sorted(k for k in keys if by_key[k]["id"] not in members)

    shipped = third_party(set().union(*inside.values()))
    build_only = third_party(built - set(shipped))
    unlicensed = [k for k in shipped + build_only if not licence(k)]
    if unlicensed:
        sys.exit("licenses.py: no licence stated for %s" % unlicensed)

    def restricted(keys):
        """Crates whose licence expression names anything outside PERMISSIVE."""
        return [k for k in keys if set(re.findall(r"[\w.+-]+", licence(k))) - PERMISSIVE - {"OR", "AND", "WITH"}]

    lgpl = restricted(shipped)
    still = restricted(third_party(lean)) + [k for k in lean if re.search("cabac|preflate", k[0])]
    if still:
        sys.exit("licenses.py: a --no-default-features build still contains %s; fix the feature wiring, or add "
                 "the licence to PERMISSIVE if it is one" % ["%s %s (%s)" % (*k, licence(k)) for k in sorted(set(still))])
    if not lgpl or any("LGPL" not in licence(k) for k in lgpl):
        sys.exit("licenses.py: the default build's crates outside the permissive licences are %s, not the one "
                 "LGPL crate the text below describes; rewrite that section" % [name_of(k) for k in lgpl])
    switched_off = [k for k in shipped if k not in lean]
    modified = [k for k in shipped if by_key[k]["source"] is None]

    with open(os.path.join(ROOT, FONT_LICENSE), encoding="utf-8") as f:
        font_copyright, _, ofl = f.read().partition("\n")
    ofl = "\n".join(line.rstrip() for line in ofl.strip("\n").split("\n"))
    if not font_copyright.startswith("Copyright") or "Martian Mono" not in font_copyright:
        sys.exit("licenses.py: %s does not start with the Martian Mono copyright line" % FONT_LICENSE)

    def notes(key):
        out = []
        if key in modified:
            out.append("modified, see above")
        if key in switched_off:
            out.append("Deflate route only")
        return ", ".join(out)

    builds = "\n".join("cargo build --locked --release -p %s --no-default-features" % p for p, _ in BINARIES)
    checks = "\n".join("cargo tree --locked -p %s --no-default-features -e normal" % p for p, _ in BINARIES)
    exes = [exe for _, exe in BINARIES]
    doc = ["""# Third-party licences

Compurr's own code is licensed `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`). `compurr.exe` and `purr.exe` are statically linked, so each also contains the third-party crates listed here, built for `%s`. The Rust standard library (`MIT OR Apache-2.0`) and the Microsoft C runtime are linked in as well; they are not crates and are not in the tables.

This file is generated by `python tools/licenses.py` from `cargo metadata --locked` and `cargo tree --locked`. Do not edit it; `python tools/licenses.py --check` fails when it is out of date.""" % TARGET]

    doc.append("""## The default build contains LGPL code

The default build of both programs contains %s. It comes in through `preflate-rs`, which the Deflate route uses to rebuild the Deflate streams inside ZIP, Office, gzip, PNG and PDF files bit for bit. Everything else in both programs is under permissive licences.

To build both programs without it:

```
%s
```

Build each package on its own as shown: a `--workspace` build always switches the route back on. These builds leave out %s. Files that would have taken the Deflate route are compressed by the general-purpose coders instead, and an archive that a default build wrote with the route is refused as needing a build that has it. `python tools/licenses.py` checks, before it writes this file, that no crate under a GPL-family licence is left in those builds; the same can be seen by hand, where neither `cabac` nor `preflate` may appear in the output of:

```
%s
```

Whoever passes on a default build of either program passes on LGPL code linked into it. The complete source of Compurr, with the exact version of every dependency in `Cargo.lock`, is what lets a recipient rebuild the program against a changed `cabac`. The LGPL text is under "Licence texts" below. It adds to the GNU General Public License version 3, which the `cabac` crate does not ship; its text is `%s` in this repository. A binary release has to carry that file too.""" % (
        " and ".join("`%s` under `%s`" % (name_of(k), licence(k)) for k in lgpl), builds,
        ", ".join("`%s`" % name_of(k) for k in switched_off), checks, GPL_TEXT))

    doc.append("## Modified third-party code\n\n" + "\n".join(
        "`%s` (`%s`) is not the published crate: it is built from `vendor/%s`, a copy with changes by the Compurr "
        "contributors. `vendor/%s/NOTICE` lists every changed file and `vendor/%s/LICENSE` is its licence." % (
            name_of(k), licence(k), k[0], k[0], k[0]) for k in modified))

    doc.append("## Crates in the programs\n\n" + table(
        ["Crate", "Version", "Licence"] + ["`%s`" % exe for exe in exes] + ["Note"],
        [[k[0], k[1], licence(k)] + ["yes" if k in inside[exe] else "" for exe in exes] + [notes(k)]
         for k in shipped]))

    doc.append("## Crates used only while building\n\nProcedural macros, build scripts and what they depend on. "
               "They run on the build machine and their code is not in either program.\n\n" + table(
                   ["Crate", "Version", "Licence"], [[k[0], k[1], licence(k)] for k in build_only]))

    doc.append("""## Fonts

No font file is shipped or kept in the repository. Two fonts were used as a source of outlines, both under the SIL Open Font License 1.1:

- **Martian Mono.** The digits and signs Loaf shows are outlines taken from Martian Mono Condensed Bold by `tools/gen_glyphs.py` and compiled into `compurr.exe` (`crates/compurr-mascot/src/glyphs.rs`). The numbers in the README images under `assets/readme/` are drawn from its outlines as well (`tools/readme/glyphs.json`). %s
- **Archivo.** The wordmark and the other text in the README images are drawn from outlines of Archivo (`tools/readme/glyphs.json`). It is in neither program. %s

%s
%s
%s""" % (font_copyright, ARCHIVO_COPYRIGHT, FENCE, ofl, FENCE))

    texts = licence_texts([by_key[k] for k in shipped])
    with_file = {entry.split(":")[0] for _, entries in texts for entry in entries}
    without = [k for k in shipped if name_of(k) not in with_file]
    section = ["## Licence texts\n\nThe licence files found at the root of each crate in the programs, "
               "identical texts shown once. A crate offered under several licences ships several files."]
    if without:
        section.append(no_file_note([(name_of(k), licence(k)) for k in without]))
    for text, entries in texts:
        if FENCE in text:
            sys.exit("licenses.py: a licence file of %s contains %s" % (entries[0], FENCE))
        section.append("**%s**\n\n%s\n%s\n%s" % ("; ".join(entries), FENCE, text, FENCE))
    doc.append("\n\n".join(section))
    return "\n\n".join(doc) + "\n"


def main(argv=None):
    ap = argparse.ArgumentParser(description="Generate %s from cargo metadata and cargo tree." % OUT)
    ap.add_argument("--check", action="store_true", help="do not write; exit 1 when the file would change")
    args = ap.parse_args(argv)
    text = generate()
    path = os.path.join(ROOT, OUT)
    try:
        with open(path, encoding="utf-8") as f:   # text mode: a CRLF checkout compares equal
            current = f.read()
    except OSError:
        current = None
    if current == text:
        print("%s is up to date" % OUT)
        return 0
    if args.check:
        print("%s is %s; run python tools/licenses.py" % (OUT, "missing" if current is None else "stale"))
        return 1
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    print("wrote %s (%d bytes)" % (OUT, len(text.encode("utf-8"))))
    return 0


if __name__ == "__main__":
    sys.exit(main())
