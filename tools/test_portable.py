import shutil
import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile

from verify_portable import digest, exercise, extract_binaries


class PortableTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.kit = self.root / "test.zip"

    def test_manifest(self):
        with ZipFile(self.kit, "w") as kit:
            kit.writestr("SHA256SUMS.txt", "".join(
                f"{digest(b'data')}  {name}\n" for name in ("purr.exe", "compurr.exe")))
            kit.writestr("purr.exe", b"data")
            kit.writestr("compurr.exe", b"data")
        self.assertEqual(extract_binaries(self.kit, self.root), digest(b"data"))
        with ZipFile(self.kit, "a") as kit:
            kit.writestr("extra", b"oops")
        with self.assertRaisesRegex(ValueError, "Incomplete"):
            extract_binaries(self.kit, self.root)

    def test_bad_checksum(self):
        with ZipFile(self.kit, "w") as kit:
            kit.writestr("SHA256SUMS.txt", "invalid  purr.exe\n")
            kit.writestr("purr.exe", b"wrong")
        with self.assertRaisesRegex(ValueError, "checksum"):
            extract_binaries(self.kit, self.root)

    def test_collision_check(self):
        def fake(action, path):
            if action == "c":
                shutil.copytree(path, self.root / "saved")
                (self.root / "Notes.purr").write_bytes(b"x")
            if action == "x":
                shutil.copytree(self.root / "saved", self.root / "Notes (2)")
        self.assertEqual(exercise(self.root, fake)["archive_bytes"], 1)

    def test_loss_detected(self):
        with self.assertRaisesRegex(ValueError, "Collision"):
            exercise(self.root, lambda *args: None)
