"""Check a locally built Compurr ZIP. Executes the packaged CLI on Windows."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid
import zipfile


def digest(data):
    return hashlib.sha256(data).hexdigest()


def extract_binaries(kit, destination):
    # Only read known entries. Never unpack arbitrary paths into the working tree.
    with zipfile.ZipFile(kit) as archive:
        names = archive.namelist()
        if len(names) != len(set(names)):
            raise ValueError("Duplicate ZIP entries")
        rows = archive.read("SHA256SUMS.txt").decode().splitlines()
        manifest = {name: sha for sha, name in (row.split("  ", 1) for row in rows)}
        if len(rows) != len(manifest) or set(manifest) != set(names) - {"SHA256SUMS.txt"}:
            raise ValueError("Incomplete ZIP manifest")
        for name, expected in manifest.items():
            data = archive.read(name)
            if digest(data) != expected:
                raise ValueError(f"Bad checksum for {name}")
            if name in ("purr.exe", "compurr.exe"):
                (destination / name).write_bytes(data)
        for name in ("purr.exe", "compurr.exe"):
            if name not in manifest:
                raise ValueError(f"Missing {name}")
        return manifest["purr.exe"]


def snapshot(folder):
    return {f.relative_to(folder).as_posix(): digest(f.read_bytes())
            for f in folder.rglob("*") if f.is_file()}


def exercise(root, invoke):
    src = root / "Notes"
    nested = src / "Mix 手紙"
    nested.mkdir(parents=True)
    (nested / "empty.dat").touch()
    (nested / "café.txt").write_bytes(b"Loaf watches the rain.\n" * 32768)
    (src / "sample.bin").write_bytes(bytes(range(256)) * 1024)
    expected = snapshot(src)
    size = sum(f.stat().st_size for f in src.rglob("*") if f.is_file())
    archive = root / "Notes.purr"
    start = time.monotonic()
    invoke("c", src)
    elapsed = time.monotonic() - start
    invoke("t", archive)
    if snapshot(src) != expected:
        raise ValueError("Originals changed")
    # The existing destination deliberately differs from the archived folder.
    (src / "sample.bin").write_bytes(b"new work")
    before = snapshot(src)
    invoke("x", archive)
    if snapshot(src) != before or snapshot(root / "Notes (2)") != expected:
        raise ValueError("Collision handling or restored file hashes differ")
    return {"input_bytes": size, "archive_bytes": archive.stat().st_size,
            "compression_seconds": round(elapsed, 4)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="Compurr test ") as temp:
        root = Path(temp)
        binary_hash = extract_binaries(args.kit, root)
        env = dict(os.environ, COMPURR_TEST="integration-" + uuid.uuid4().hex[:20])

        def invoke(*command):
            subprocess.run([root / "purr.exe", *command], cwd=root, env=env,
                           check=True, timeout=120, stdin=subprocess.DEVNULL)

        results = exercise(root, invoke)
        results.update(cli_sha256=binary_hash, zip_sha256=digest(args.kit.read_bytes()),
                       corpus="synthetic-v1", provisional=True)
        args.report.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
        print(results)


if __name__ == "__main__":
    main()
