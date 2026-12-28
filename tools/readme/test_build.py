"""Run with python -B -m unittest discover tools/readme."""
import unittest
import xml.etree.ElementTree as ET

import build
import lint


class Artwork(unittest.TestCase):
    def test_complete_and_self_contained(self):
        art = dict(build.artwork())
        self.assertFalse(build.MISSING)
        for name, svg in art.items():
            with self.subTest(name=name):
                self.assertEqual(lint.svg_problems(build.ROOT / name), [])
                self.assertEqual(svg, (build.ROOT / name).read_text(encoding="utf-8"))
                self.assertTrue(ET.fromstring(svg).get("viewBox"))

    def test_both_themes_have_static_fallback(self):
        art = dict(build.artwork())
        for theme in ("dark", "light"):
            hero = art[f"assets/readme/hero-{theme}.svg"]
            self.assertIn("@keyframes", hero)
            self.assertIn("prefers-reduced-motion:reduce", hero)
            self.assertIn("animation:none!important", hero)
            self.assertIn(f"assets/readme/night-{theme}.svg", art)

    def test_only_repo_art_is_referenced(self):
        text = (build.ROOT / "README.md").read_text(encoding="utf-8")
        for name in dict(build.artwork()):
            if name != "assets/icon.svg":
                self.assertIn(name, text)
        for theme in ("dark", "light"):
            self.assertIn(f"assets/readme/captures/demo-{theme}.gif", text)

    def test_tables_match_the_results(self):
        for name, text in build.pages():
            with self.subTest(name=name):
                self.assertEqual(text, (build.ROOT / name).read_text(encoding="utf-8"))
        self.assertIn("**", build.size_table(build.load_results(), ("zip", "balanced")))
