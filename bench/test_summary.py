"""summary.py turns run files into the published results and refuses what must not be published.

python -B -m unittest discover bench
"""
import contextlib
import copy
import hashlib
import io
import json
import os
import sys
import tempfile
import unittest
import zipfile
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)

import summary  # noqa: E402

PROGRAM = b"stand-in for purr.exe"
SIDE = {"wall_s": [1.0], "wall_s_median": 1.0, "cpu_s_median": 2.0, "quiet": True, "spread": 0.0,
        "peak_commit_bytes": 7}
ROW = {"tool": "compurr", "preset": "balanced", "corpus": "text", "status": "ok", "roundtrip": "ok", "note": "",
       "compressed_bytes": 40, "compress": SIDE, "decompress": SIDE, "routes": []}
RUN = {"build": {"version": "9.9.9", "purr_exe_sha256": hashlib.sha256(PROGRAM).hexdigest()}, "machine": {},
       "tools": {}, "results": [ROW],
       "corpora": {"text": {"title": "Text", "recipe": "made up", "files": 1, "bytes": 100}}}


class SummaryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = tmp.name
        self.zip = os.path.join(self.dir, "Compurr.zip")
        with zipfile.ZipFile(self.zip, "w") as z:
            z.writestr("purr.exe", PROGRAM)

    def publish(self, *runs):
        paths = []
        for i, run in enumerate(runs):
            paths.append(os.path.join(self.dir, "%d.json" % i))
            with open(paths[-1], "w", encoding="utf-8") as f:
                json.dump(run, f)
        out = os.path.join(self.dir, "out.json")
        argv = ["summary.py", "--zip", self.zip, "--sizes", *paths, "--speed", paths[0], "--out", out]
        with mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()):
            summary.main()
        with open(out, encoding="utf-8") as f:
            return json.load(f)

    def changed(self, row=None, **build):
        run = copy.deepcopy(RUN)
        run["results"][0].update(row or {})
        run["build"].update(build)
        return run

    def test_publishes_sizes_speed_and_the_download(self):
        out = self.publish(RUN)
        self.assertEqual(out["corpora"]["text"]["packed"], {"balanced": 40})
        self.assertEqual(out["speed"]["text"]["balanced"]["compress"]["wall_s"], 1.0)
        self.assertEqual(out["build"]["zip_bytes"], os.path.getsize(self.zip))

    def test_refuses_what_must_not_be_published(self):
        for why, runs in {"a failed round trip": [self.changed({"roundtrip": "mismatch"})],
                          "two builds": [RUN, self.changed(purr_exe_sha256="0" * 64)],
                          "another download": [self.changed(purr_exe_sha256="0" * 64)]}.items():
            with self.subTest(why), self.assertRaises(SystemExit):
                self.publish(*runs)


if __name__ == "__main__":
    unittest.main()
