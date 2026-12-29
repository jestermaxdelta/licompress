"""Build a local portable kit from the two verified release executables."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
LIMITS = {"compurr.exe": 3_800_000, "purr.exe": 3_000_000}
START = """Compurr for Windows x64

Extract this ZIP into a folder you want to keep. Start compurr.exe.
The app runs by itself. You can keep purr.exe for command-line use.

Drop files or folders onto Loaf. Your originals stay in place. A .purr archive
appears beside the first item after a verification pass. Drop the archive back
onto Loaf to restore it. A taken filename gets a number. Check the result badge
for skipped files. Keep separate backups of anything important.

Right-click Loaf or the tray icon for settings.
  Fast           Quick, and smaller than a ZIP. For low resource use, set
                 Memory budget to 128 MiB and Quiet mode to Always in Settings.
  Balanced       Takes longer and makes the smallest archive.
  Pin Loaf       Turn this off to keep just the tray icon. Click it to bring
                 Loaf back for a drop.

The memory budget controls the worker. Extracting an archive made with a larger
budget may require more. Some compressed media may grow by the archive overhead.
Other people need Compurr on Windows x64 to open .purr files. No encryption.
This build is unsigned.

From PowerShell in this folder
  .\\purr.exe c --eco --budget 128 "C:\\Data\\Reports"
  .\\purr.exe t "C:\\Data\\Reports.purr"
  .\\purr.exe x "C:\\Data\\Reports.purr"

The source folder contains the build inputs. Run python tools/build_release.py
there with Python 3.12, Rust 1.100.1 (MSVC) and the Visual Studio C++ build
tools. Cargo fetches the dependencies pinned in Cargo.lock. To rebuild with
your own changes to the bundled LGPL cabac source, add this line under
[patch.crates-io] in Cargo.toml and run cargo build --release
  cabac = { path = "vendor/cabac" }
See THIRD-PARTY-LICENSES.md and LICENSES for notices and license texts.
"""


def files(bin_dir):
    for name, limit in LIMITS.items():
        data = (bin_dir / name).read_bytes()
        if not data.startswith(b"MZ") or len(data) > limit:
            raise ValueError(f"{name} missing PE header or exceeds {limit} bytes")
        yield name, data
    yield "START HERE.txt", START.replace("\n", "\r\n").encode()
    for name in ("LICENSE-MIT", "LICENSE-APACHE", "THIRD-PARTY-LICENSES.md", "LICENSES/GPL-3.0.txt"):
        yield name, (ROOT / name).read_bytes()
    for name in ("Cargo.toml", "Cargo.lock", "rustfmt.toml", ".cargo/config.toml", "tools/build_release.py",
                 "assets/win/compurr.ico", "docs/agents/typed/preflate-rs-0.7.6-bounded-recreate.patch"):
        yield "source/" + name, (ROOT / name).read_bytes()
    patches = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["patch"]["crates-io"]
    for folder in ("crates", *sorted(p["path"] for p in patches.values())):
        for p in sorted((ROOT / folder).rglob("*")):
            if p.is_file() and (p.suffix in {".rs", ".toml", ".manifest", ".rc", ".jpg", ".md", ".txt"}
                                or p.name in {"LICENSE", "NOTICE"}):
                yield "source/" + p.relative_to(ROOT).as_posix(), p.read_bytes()
    # Ship the exact locked LGPL source. Verify the registry archive before reading it.
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    pkg = next(p for p in lock["package"] if p["name"] == "cabac")
    stem = "cabac-" + pkg["version"]
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    crate = next((p for p in (home / "registry/cache").glob(f"*/{stem}.crate")
                  if hashlib.sha256(p.read_bytes()).hexdigest() == pkg["checksum"]), None)
    if crate is None:
        raise FileNotFoundError(f"Run cargo fetch --locked to cache {stem}")
    import tarfile
    with tarfile.open(crate) as src:
        for member in src:
            if member.isfile():
                rel = Path(member.name).relative_to(stem)
                if ".." in rel.parts or rel.drive:
                    raise ValueError(member.name)
                yield "source/vendor/cabac/" + rel.as_posix(), src.extractfile(member).read()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    args = parser.parse_args()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    out = ROOT / "target" / f"Compurr-{version}-windows-x64.zip"
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        path = Path(tmp) / out.name
        checksums = []
        with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
            for name, data in files(args.bin_dir):
                archive.writestr(name, data)
                checksums.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
            archive.writestr("SHA256SUMS.txt", "".join(checksums))
        with zipfile.ZipFile(path) as archive:
            if archive.testzip() is not None or len(set(archive.namelist())) != len(archive.namelist()):
                raise ValueError("Failed ZIP integrity or uniqueness check")
        subprocess.run([sys.executable, "-B", "tools/check_leaks.py", str(path.relative_to(ROOT))],
                       cwd=ROOT, check=True)
        path.replace(out)
    print(out, out.stat().st_size, hashlib.sha256(out.read_bytes()).hexdigest())


if __name__ == "__main__":
    main()
