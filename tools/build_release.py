"""Builds the release programs without the build machine's profile path inside them.

Panic messages of dependency crates carry their source paths, which live under the user profile
(the cargo registry). This script adds --remap-path-prefix=<profile>=~ through
CARGO_ENCODED_RUSTFLAGS, whose arguments are separated by 0x1F so a profile path with a space
works. The profile path is read from the environment when the script runs and is never written to
a file. The variable replaces the rustflags of .cargo/config.toml, so those are read and kept.

    python tools/build_release.py                  # cargo build --locked --release -p compurr-app -p compurr-cli
    python tools/build_release.py --no-default-features      # the same without the LGPL code
    python tools/build_release.py <cargo build arguments>    # anything else is passed to cargo build

Check the result with: python tools/check_leaks.py <target>/release/compurr.exe <target>/release/purr.exe
"""

import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "x86_64-pc-windows-msvc"
DEFAULT = ["--locked", "--release", "-p", "compurr-app", "-p", "compurr-cli"]


def main():
    profile = os.environ.get("USERPROFILE")
    if not profile:
        sys.exit("USERPROFILE is not set")
    with open(ROOT / ".cargo" / "config.toml", "rb") as f:
        flags = list(tomllib.load(f)["target"][TARGET]["rustflags"])
    flags.append(f"--remap-path-prefix={profile}=~")
    env = dict(os.environ, CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))

    args = sys.argv[1:]
    if not args or args == ["--no-default-features"]:
        args = DEFAULT + args
    cargo = shutil.which("cargo") or str(Path(profile, ".cargo", "bin", "cargo.exe"))
    sys.exit(subprocess.call([cargo, "build", *args], cwd=ROOT, env=env))


if __name__ == "__main__":
    main()
