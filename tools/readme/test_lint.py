"""Checks for the release links and documentation that people actually see."""
import json
from statistics import median
import unittest

import lint


class Readme(unittest.TestCase):
    page = (lint.ROOT / "README.md").read_text(encoding="utf-8")

    def test_current_page(self):
        self.assertEqual(list(lint.problems(self.page)), [])

    def test_published_sizes_match_the_release_run(self):
        bench = lint.ROOT / "bench"
        notes = (bench / "EXAMPLES.md").read_text(encoding="utf-8")
        cases = json.loads((bench / "results/examples-0.1.0.json").read_text(encoding="utf-8"))["cases"]
        for case, row in cases.items():
            sizes = [row["bytes"], median(row["balanced"]["archive_bytes"]),
                     median(row["light"]["archive_bytes"]), row["zip_bytes"]]
            columns = " | ".join(f"{value:,}" for value in sizes)
            with self.subTest(case=case):
                self.assertIn(f'| {row["files"]} | {columns} |', notes)
                if case == "source":
                    for value in sizes[:3]:
                        self.assertIn(f"{value:,}", self.page)

    def test_bad_links_and_unsupported_content(self):
        for fragment in ("[anchor](#missing)", "[file](../outside.exe)", "[other](https://example.com)",
                         '<img src="https://badgen.net/example">', "<script>", "OWNER/test",
                         "90% smaller", "<!--stat:idle_cpu-->", "assets/readme/bench-size.svg"):
            with self.subTest(fragment=fragment):
                self.assertTrue(list(lint.problems(self.page + "\n" + fragment)))

    def test_checks_release_and_limitations(self):
        for required in (lint.DOWNLOAD, lint.RELEASE, "unsigned", "skipped files", "no password or encryption",
                         "separate backup", "--salvage", "--no-default-features"):
            with self.subTest(required=required):
                self.assertTrue(list(lint.problems(self.page.replace(required, ""))))
