#!/usr/bin/env python3
"""Self-test of tools/check_leaks.py, tools/licenses.py, LICENSES/GPL-3.0.txt and .github/workflows/ci.yml.

    python tools/test_legal.py

The leak tests plant an invented identity and the old working names in temporary folders, so
nothing here depends on the machine's real user. The licence tests need cargo; the workflow test
needs PyYAML and is skipped without it.
"""

import gzip
import hashlib
import io
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

sys.dont_write_bytecode = True       # no __pycache__ beside the tools
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)

import check_leaks  # noqa: E402
import licenses  # noqa: E402

PROFILE = "C:\\Users\\Ada Example"
SHORT = "C:\\Users\\ADAEXA~1"
ENV = {"USERPROFILE": PROFILE, "USERNAME": "Ada Example", "COMPUTERNAME": "EXAMPLE-BOX-7"}
PRODUCT = check_leaks.OLD_PRODUCT
MASCOT = check_leaks.OLD_MASCOT
# https://www.gnu.org/licenses/gpl-3.0.txt as fetched on 2026-12-05 (35,149 bytes, LF line ends).
GPL_SHA256 = "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986"


class LeakCheck(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.mkdtemp(prefix="compurr-legal-")
        self.addCleanup(shutil.rmtree, self.root, True)
        self.patterns, _ = check_leaks.needles(ENV, short=lambda path: SHORT)
        self.put("README.md", "# Compurr\n\nSmall files. Quiet purr.\n")
        self.put("crates/demo/src/lib.rs", "pub fn tune(fortunate: u32) -> u32 { fortunate }\n// TUNED, Tuning, attune\n")
        self.put("assets/blob.bin", bytes(range(256)) * 8)

    def put(self, rel, content):
        path = os.path.join(self.root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(content if isinstance(content, bytes) else content.encode("utf-8"))

    def kinds(self, paths=None):
        hits, _, _ = check_leaks.scan(self.root, paths or check_leaks.PATHS, self.patterns)
        return sorted({(rel, kind) for rel, kind, _, _ in hits})

    def planted(self, text, kind):
        """The text alone in a publishable file is reported as exactly this kind (None: not at all)."""
        self.put("bench/planted.txt", "first line\n%s\nlast line\n" % text)
        want = [("bench/planted.txt", kind)] if kind else []
        self.assertEqual(self.kinds(), want, text)

    def test_clean_tree(self):
        self.assertEqual(self.kinds(), [])

    def test_profile_path_in_every_spelling(self):
        for text in (PROFILE + "\\file.txt", PROFILE.replace("\\", "/") + "/file.txt",
                     PROFILE.replace("\\", "\\\\") + "\\\\file.txt", PROFILE.upper(), PROFILE.lower(),
                     "/c/Users/Ada Example/file.txt", "/mnt/c/Users/Ada\\ Example", "file:///C:/Users/Ada%20Example/x",
                     SHORT + "\\AppData", SHORT.replace("\\", "/").lower(), "D:\\Users\\Ada Example",
                     "projects/C--Users-Ada-Example-work/notes", "C:%5CUsers%5CAda%2520Example"):
            self.planted(text, "profile path")

    def test_user_name(self):
        for text in ("drawn by Ada Example in an afternoon", "ada%20example", "adaexa~1", "Ada+Example", "Ada-Example",
                     "ada_example", "AdaExample", "Ada  Example", "Ada\tExample", "Ada\u00a0Example", "Ada.Example",
                     "Ada\\u0020Example", "Ada%2520Example"):
            self.planted(text, "user name")
        for text in ("Nada Examples", "AdaExamples", "Ada and an Example", "Ada/Example"):
            self.planted(text, None)

    def test_computer_name(self):
        self.planted("host: example-box-7", "computer name")
        self.planted("EXAMPLE-BOX-70", None)

    def test_old_product_name_anywhere(self):
        for text in (PRODUCT, PRODUCT.upper() + ".exe", "x" + PRODUCT.capitalize() + "Core"):
            self.planted(text, "old name")

    def test_old_mascot_name_as_a_word(self):
        cap = MASCOT.capitalize()
        for text in ("the %s body" % cap, MASCOT + "_body", MASCOT.upper() + ".", "--" + MASCOT, MASCOT + "2",
                     cap + "State", "draw" + cap + "Body", MASCOT + "Body", "draw" + cap + "()", "Mascot" + cap):
            self.planted(text, "old name")
        for text in (MASCOT + "e", cap + "ing", "for" + MASCOT + "ate", MASCOT.upper() + "ED", "at" + MASCOT + "e"):
            self.planted(text, None)

    def test_binary_files(self):
        noise = bytes(range(256)) * 4
        self.put("assets/a.bin", noise + (PROFILE + "\\x").encode("utf-16-le") + noise)
        self.put("assets/b.bin", noise + b"\x01" + "example-box-7".encode("utf-16-be") + noise)
        self.put("assets/c.bin", noise + b"comment: made on EXAMPLE-BOX-7\x00" + noise)
        self.put("assets/d.bin", noise + b"the old " + MASCOT.encode() + b" cat render\x00" + noise)
        self.put("assets/e.bin", noise + b"\x00" + MASCOT.encode() + b"\x00" + noise)   # three bytes of noise
        self.assertEqual(self.kinds(), [("assets/a.bin", "profile path"), ("assets/b.bin", "computer name"),
                                        ("assets/c.bin", "computer name"), ("assets/d.bin", "old name")])

    def test_inside_zip_and_gzip(self):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
            z.writestr("docProps/core.xml", "<creator>Ada Example</creator>" + "<p/>" * 200)
        self.put("testdata/fixtures/report.docx", buf.getvalue())
        self.put("testdata/fixtures/log.gz", gzip.compress(b"pad " * 200 + PRODUCT.encode() + b" pad" * 200))
        self.put("testdata/fixtures/broken.zip", b"PK\x03\x04" + bytes(64))
        self.assertEqual(self.kinds(), [("testdata/fixtures/log.gz", "old name"),
                                        ("testdata/fixtures/report.docx", "user name")])

    def test_awkward_archives(self):
        def zipped(members, method=zipfile.ZIP_DEFLATED):
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w", method) as z:
                for name, content in members:
                    z.writestr(name, content)
            return buf.getvalue()

        pad = b"<p/>" * 200
        tail = random.Random(7).randbytes(4000)                 # the cut falls inside this part
        self.put("testdata/a-cut.gz", gzip.compress(pad + PRODUCT.encode() + pad + tail)[:-600])
        self.put("testdata/b-prefixed.zip", b"MZ" + bytes(300) + zipped([("a.txt", pad + b"EXAMPLE-BOX-7" + pad)]))
        self.put("testdata/c-nested.zip", zipped([("inner.zip", zipped([("deep.txt", pad + PRODUCT.encode() + pad)]))]))
        two = bytearray(zipped([("first.bin", pad), ("second.txt", b"by Ada Example")], zipfile.ZIP_STORED))
        at = two.index(b"PK\x01\x02") + 10                      # the first member's method in the directory
        two[at:at + 2] = (99).to_bytes(2, "little")
        self.put("testdata/d-odd-method.zip", bytes(two))
        self.put("testdata/e-broken.zip", b"PK\x03\x04" + bytes(64))
        hits, _, notes = check_leaks.scan(self.root, ["testdata"], self.patterns)
        self.assertEqual([(rel, kind, where.split(",")[0]) for rel, kind, where, _ in hits], [
            ("testdata/a-cut.gz", "old name", "inside gzip stream"),
            ("testdata/b-prefixed.zip", "computer name", "inside a.txt"),
            ("testdata/c-nested.zip", "old name", "inside inner.zip > deep.txt"),
            ("testdata/d-odd-method.zip", "user name", "inside second.txt")])
        self.assertEqual([note.split(" could not")[0] for note in notes],
                         ["testdata/d-odd-method.zip: first.bin", "testdata/e-broken.zip: zip directory"])

    def test_unreadable_file_is_never_reported_clean(self):
        self.put("assets/locked.bin", b"data")
        real_open = open

        def refusing(path, *args, **kwargs):
            if str(path).endswith("locked.bin"):
                raise PermissionError(13, "Permission denied")
            return real_open(path, *args, **kwargs)

        check_leaks.open = refusing
        try:
            hits, _, _ = check_leaks.scan(self.root, ["assets"], self.patterns)
        finally:
            del check_leaks.open
        self.assertEqual(hits, [("assets/locked.bin", "unreadable", "whole file", "Permission denied")])

    def test_line_numbers_and_excerpts(self):
        text = "Straße one\nStraße two, made on Example-Box-7\n\n%sState\n" % MASCOT.capitalize()
        hits = check_leaks.scan_bytes(text.encode("utf-8"), self.patterns)
        self.assertEqual([(kind, where) for kind, where, _ in hits], [("computer name", "line 2"), ("old name", "line 4")])
        self.assertIn("two, made on example-box-7", hits[0][2])      # folding changed the length: folded excerpt
        self.assertEqual(hits[1][2], MASCOT.capitalize() + "State")

    def test_file_names(self):
        self.put("assets/shot-EXAMPLE-BOX-7.png", b"\x89PNG\r\n\x1a\n")
        self.assertEqual(self.kinds(), [("assets/shot-EXAMPLE-BOX-7.png", "computer name")])

    def test_only_publishable_paths_by_default(self):
        self.put("docs/plan/PLAN.md", PROFILE)
        self.put("docs/FORMAT.md", PRODUCT)
        self.put("vendor/x/NOTICE", "EXAMPLE-BOX-7")
        self.put(".github/workflows/ci.yml", "name: " + PRODUCT)
        self.put("THIRD-PARTY-LICENSES.md", "Ada Example")
        self.assertEqual(self.kinds(), [(".github/workflows/ci.yml", "old name"), ("THIRD-PARTY-LICENSES.md", "user name"),
                                        ("docs/FORMAT.md", "old name"), ("vendor/x/NOTICE", "computer name")])
        self.assertEqual(self.kinds(["docs"]), [("docs/FORMAT.md", "old name"), ("docs/plan/PLAN.md", "profile path")])

    def test_licence_texts_and_root_files_are_scanned(self):
        planted = ["LICENSES/GPL-3.0.txt", "LICENSE-APACHE", "LICENSE-MIT", "Cargo.toml", "Cargo.lock",
                   ".cargo/config.toml", ".gitignore"]
        for rel in planted:
            self.put(rel, "first line\nmade on EXAMPLE-BOX-7\n")
        self.put("target/release/build.log", "made on EXAMPLE-BOX-7\n")     # not published, not scanned
        self.assertEqual(self.kinds(), sorted((rel, "computer name") for rel in planted))

    def test_path_list_is_the_contract(self):
        path = os.path.join(ROOT, "docs", "plan", "CONTRACTS.md")
        if not os.path.exists(path):
            self.skipTest("docs/plan/CONTRACTS.md is not in this checkout")
        with open(path, encoding="utf-8") as f:
            bullet = next((line for line in f if line.startswith("- **Leak check.**")), None)
        self.assertIsNotNone(bullet, "CONTRACTS.md has no '- **Leak check.**' bullet")
        listed = re.search(r" scans (.*?) for the user profile path", bullet)
        self.assertIsNotNone(listed, "the Leak check bullet no longer reads 'scans ... for the user profile path'")
        self.assertEqual(sorted(p.rstrip("/") for p in re.findall(r"`([^`]+)`", listed[1])), sorted(check_leaks.PATHS))

    def test_ignored_files_are_skipped_in_a_checkout(self):
        if not shutil.which("git"):
            self.skipTest("git is not installed")
        subprocess.run(["git", "init", "--quiet", self.root], check=True)
        self.put(".gitignore", "*.pyc\n")
        self.put("tools/__pycache__/x.pyc", PROFILE.encode())
        self.put("tools/x.py", "# " + PROFILE)
        self.assertEqual(self.kinds(), [("tools/x.py", "profile path")])
        named = self.kinds(["tools/__pycache__/x.pyc"])      # a file named outright is scanned all the same
        self.assertEqual(named, [("tools/__pycache__/x.pyc", "profile path")])

    def test_command_line(self):
        script = os.path.join(HERE, "check_leaks.py")
        env = dict(os.environ, **ENV)

        def run(root):
            return subprocess.run([sys.executable, script, "--root", root], env=env, capture_output=True, text=True)

        self.assertEqual(run(self.root).returncode, 0)
        self.put("bench/results/latest.json", '{"machine": "EXAMPLE-BOX-7", "bin": "C:\\\\Users\\\\Ada Example\\\\bin"}')
        done = run(self.root)
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("bench/results/latest.json: computer name (line 1)", done.stdout)
        self.assertIn("bench/results/latest.json: profile path (line 1)", done.stdout)
        empty = tempfile.mkdtemp(prefix="compurr-legal-")
        self.addCleanup(shutil.rmtree, empty, True)
        self.assertEqual(run(empty).returncode, 2)

    def test_the_tools_do_not_contain_what_they_look_for(self):
        old_names = [(kind, pat) for kind, pat in self.patterns if kind == "old name"]
        for name in ("check_leaks.py", "licenses.py", "test_legal.py"):
            with open(os.path.join(HERE, name), "rb") as f:
                self.assertEqual(check_leaks.scan_bytes(f.read(), old_names), [], name)


class Licences(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.text = licenses.generate()

    def test_proc_macro_subtrees_are_not_linked(self):
        rows = [(0, ("app", "1"), False), (1, ("lib", "1"), False), (2, ("derive", "1"), True),
                (3, ("syn", "2"), False), (2, ("leaf", "1"), False), (1, ("syn", "2"), False)]
        self.assertEqual(licenses.linked(rows), {("app", "1"), ("lib", "1"), ("leaf", "1"), ("syn", "2")})
        self.assertEqual(licenses.linked(rows[:5]), {("app", "1"), ("lib", "1"), ("leaf", "1")})

    def test_file_on_disk_is_current(self):
        with open(os.path.join(ROOT, licenses.OUT), encoding="utf-8") as f:
            self.assertEqual(f.read(), self.text, "run python tools/licenses.py")

    def test_every_crate_of_both_builds_has_a_row(self):
        packages = [arg for package, _ in licenses.BINARIES for arg in ("-p", package)]
        out = licenses.cargo("tree", "--locked", "--target", licenses.TARGET, "-e", "normal,build",
                             "--prefix", "none", *packages)
        crates = set()
        for line in out.splitlines():
            if line.strip():
                name, version = line.split()[:2]
                crates.add((name, version.lstrip("v")))
        self.assertGreater(len(crates), 50)
        own = {p for p, _ in licenses.BINARIES} | {"compurr-core", "compurr-format", "compurr-typed", "compurr-mascot"}
        rows = set()
        for line in self.text.splitlines():
            cells = [c.strip() for c in line.split("|")]
            if len(cells) >= 5 and cells[1] and cells[1] != "Crate" and not cells[1].startswith("-"):
                self.assertTrue(cells[3], "no licence in row: " + line)
                rows.add((cells[1], cells[2]))
        self.assertEqual(rows, {c for c in crates if c[0] not in own})

    def test_statements(self):
        text = self.text
        for needle in ("`cabac 0.15.0` under `LGPL-3.0-or-later`",
                       "cargo build --locked --release -p compurr-app --no-default-features",
                       "cargo build --locked --release -p compurr-cli --no-default-features",
                       "| cabac | 0.15.0 | LGPL-3.0-or-later | yes | yes | Deflate route only |",
                       "| preflate-rs | 0.7.6 | Apache-2.0 | yes | yes | modified, see above, Deflate route only |",
                       "`vendor/preflate-rs/NOTICE` lists every changed file",
                       "Copyright 2021 The Martian Mono Project Authors (https://github.com/evilmartians/mono)",
                       licenses.ARCHIVO_COPYRIGHT, "SIL OPEN FONT LICENSE Version 1.1",
                       "GNU LESSER GENERAL PUBLIC LICENSE"):
            self.assertIn(needle, text)
        self.assertEqual(text.count(licenses.FENCE) % 2, 0)
        self.assertNotIn("\r", text)
        self.assertNotIn(os.path.expanduser("~").lower(), text.lower())

    def test_gpl_text_is_referenced_not_linked(self):
        self.assertIn("which the `cabac` crate does not ship; its text is `LICENSES/GPL-3.0.txt` in this repository",
                      self.text)
        self.assertNotIn("gnu.org/licenses/gpl", self.text)

    def test_crate_without_licence_file_points_at_apache_text(self):
        self.assertIn("Published without a licence file: `lepton_jpeg 0.5.9`. The licence named in the manifest, "
                      "`Apache-2.0`, applies; its text is `LICENSE-APACHE` at the root of this repository.", self.text)
        self.assertIn("| lepton_jpeg | 0.5.9 | Apache-2.0 |", self.text)

    def test_check_fails_when_stale(self):
        folder = tempfile.mkdtemp(prefix="compurr-legal-")
        self.addCleanup(shutil.rmtree, folder, True)
        out, generate = licenses.OUT, licenses.generate
        licenses.OUT, licenses.generate = os.path.join(folder, "T.md"), lambda: self.text
        try:
            with open(os.devnull, "w") as quiet:
                stdout, sys.stdout = sys.stdout, quiet
                try:
                    self.assertEqual(licenses.main(["--check"]), 1)          # missing
                    self.assertFalse(os.path.exists(licenses.OUT))
                    self.assertEqual(licenses.main([]), 0)                   # written
                    self.assertEqual(licenses.main(["--check"]), 0)
                    with open(licenses.OUT, "rb") as f:
                        written = f.read()
                    self.assertEqual(written, self.text.encode("utf-8"))
                    with open(licenses.OUT, "wb") as f:                      # a CRLF checkout is not stale
                        f.write(written.replace(b"\n", b"\r\n"))
                    self.assertEqual(licenses.main(["--check"]), 0)
                    with open(licenses.OUT, "wb") as f:                      # one crate's version changed
                        f.write(written.replace(b"| cabac | 0.15.0 |", b"| cabac | 0.15.1 |"))
                    self.assertEqual(licenses.main(["--check"]), 1)
                    with open(licenses.OUT, "rb") as f:                      # and --check wrote nothing
                        self.assertIn(b"| cabac | 0.15.1 |", f.read())
                finally:
                    sys.stdout = stdout
        finally:
            licenses.OUT, licenses.generate = out, generate


class GplText(unittest.TestCase):
    def test_present_and_unchanged(self):
        with open(os.path.join(ROOT, licenses.GPL_TEXT), "rb") as f:
            data = f.read().replace(b"\r\n", b"\n")          # a CRLF checkout holds the same text
        lines = [line.strip() for line in data.decode("utf-8").splitlines() if line.strip()]
        self.assertEqual(tuple(lines[:2]), licenses.GPL_OPENING)
        self.assertEqual(tuple(lines[:2]), ("GNU GENERAL PUBLIC LICENSE", "Version 3, 29 June 2007"))
        self.assertIn("END OF TERMS AND CONDITIONS", lines)
        self.assertEqual(hashlib.sha256(data).hexdigest(), GPL_SHA256)

    def test_a_missing_or_wrong_text_stops_generation(self):
        folder = tempfile.mkdtemp(prefix="compurr-legal-")
        self.addCleanup(shutil.rmtree, folder, True)
        path = os.path.join(folder, licenses.GPL_TEXT)
        root, licenses.ROOT = licenses.ROOT, folder
        try:
            with self.assertRaises(SystemExit):                                       # missing
                licenses.require_text(licenses.GPL_TEXT, licenses.GPL_OPENING)
            os.makedirs(os.path.dirname(path))
            for wrong in ("GNU LESSER GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n",
                          "GNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991\n", ""):
                with open(path, "w", encoding="utf-8") as f:
                    f.write(wrong)
                with self.assertRaises(SystemExit, msg=wrong):
                    licenses.require_text(licenses.GPL_TEXT, licenses.GPL_OPENING)
            with open(path, "w", encoding="utf-8", newline="\r\n") as f:
                f.write("                    GNU GENERAL PUBLIC LICENSE\n       Version 3, 29 June 2007\n\n  Preamble\n")
            licenses.require_text(licenses.GPL_TEXT, licenses.GPL_OPENING)          # indented, CRLF: fine
        finally:
            licenses.ROOT = root

    def test_only_apache_crates_may_lack_a_licence_file(self):
        note = licenses.no_file_note([("a 1.0.0", "Apache-2.0"), ("b 2.0.0", "Apache-2.0")])
        self.assertEqual(note, "Published without a licence file: `a 1.0.0`, `b 2.0.0`. The licence named in the "
                               "manifest, `Apache-2.0`, applies; its text is `LICENSE-APACHE` at the root of this "
                               "repository.")
        for licence in ("MIT", "MIT OR Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-3-Clause"):
            with self.assertRaises(SystemExit, msg=licence):
                licenses.no_file_note([("a 1.0.0", "Apache-2.0"), ("c 3.0.0", licence)])


class Workflow(unittest.TestCase):
    def test_ci_file(self):
        try:
            import yaml
        except ImportError:
            self.skipTest("PyYAML is not installed")
        with open(os.path.join(ROOT, ".github", "workflows", "ci.yml"), encoding="utf-8") as f:
            source = f.read()
        doc = yaml.safe_load(source)
        self.assertEqual(doc["permissions"], {"contents": "read"})
        self.assertTrue(doc.get("on", doc.get(True)))        # YAML 1.1 reads the key `on` as true
        jobs = list(doc["jobs"].values())
        self.assertEqual([job["runs-on"] for job in jobs], ["windows-latest"])
        steps = jobs[0]["steps"]
        setup = [step for step in steps if step.get("uses", "").startswith("actions/setup-python@")]
        self.assertEqual(len(setup), 1, "tools/build_release.py needs tomllib (Python 3.11 or later)")
        self.assertGreaterEqual(tuple(map(int, str(setup[0]["with"]["python-version"]).split("."))), (3, 11))
        script = "\n".join(step.get("run", "") for step in steps)
        release = 'release="${CARGO_TARGET_DIR:-target}/release"'
        for needle in ("python -B tools/readme/lint.py", "python -B -m unittest discover tools/readme",
                       "python tools/build_release.py\n", "cargo test --workspace --locked",
                       "cargo test --locked -p compurr-core --features fault-injection,failpoints",
                       "cargo test --locked -p compurr-typed --no-default-features",
                       "cargo clippy --workspace --locked -- -D warnings", "cargo fmt --all --check",
                       'cargo tree --locked -p "$package" --no-default-features -e normal',
                       "for package in compurr-app compurr-cli", "grep -E 'cabac|preflate'",
                       "cargo build --locked --release -p compurr-app --no-default-features",
                       "cargo build --locked --release -p compurr-cli --no-default-features",
                       release, 'gate "$release/compurr.exe" 3500000', 'gate "$release/purr.exe" 3000000',
                       "python tools/check_leaks.py || failed=1",
                       'python tools/check_leaks.py "$release/compurr.exe" "$release/purr.exe" || failed=1',
                       "python tools/licenses.py --check", "python tools/test_legal.py"):
            self.assertIn(needle, script)
        self.assertNotIn("cargo build --workspace", script, "a plain release build embeds the profile path")
        self.assertEqual(script.count(release), 2)
        # The gates and the scan of the programs measure the build of the script, before anything else is built.
        order = [script.index(n) for n in ("python tools/build_release.py", 'gate "$release/compurr.exe"',
                                           'python tools/check_leaks.py "$release/compurr.exe"',
                                           "--no-default-features")]
        self.assertEqual(order, sorted(order))


if __name__ == "__main__":
    unittest.main(verbosity=2)
