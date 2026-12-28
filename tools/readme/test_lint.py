"""Checks for the release links and documentation that people actually see."""
import unittest

import lint


class Readme(unittest.TestCase):
    page = (lint.ROOT / "README.md").read_text(encoding="utf-8")

    def test_current_page(self):
        self.assertEqual(list(lint.problems(self.page)), [])

    def test_bad_links_and_unsupported_content(self):
        for fragment in ("[anchor](#missing)", "[file](../outside.exe)", "[other](https://example.com)",
                         '<img src="https://badgen.net/example">', "<script>", "OWNER/test",
                         "12.34% smaller", "STATES_TABLE"):
            with self.subTest(fragment=fragment):
                self.assertTrue(list(lint.problems(self.page + "\n" + fragment)))

    def test_other_pages_have_no_broken_links(self):
        for name in lint.build.PAGES[1:]:
            with self.subTest(name=name):
                page = lint.ROOT / name
                self.assertEqual(list(lint.broken_links(page.read_text(encoding="utf-8"), page.parent)), [])
        self.assertTrue(list(lint.broken_links("[gone](missing.md)", lint.ROOT)))

    def test_checks_release_and_limitations(self):
        for required in (lint.DOWNLOAD, lint.RELEASE, "unsigned", "skipped files", "no password or encryption",
                         "separate backup", "--salvage", "--no-default-features"):
            with self.subTest(required=required):
                self.assertTrue(list(lint.problems(self.page.replace(required, ""))))
