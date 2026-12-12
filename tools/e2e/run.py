#!/usr/bin/env python3
"""Every end-to-end check of the integration work list (items 3 to 8), one part after another.

    python tools/e2e/run.py [--bin-dir DIR] [--work-root DIR] [--only a,b] [--skip a,b]
                            [--real-drop] [--pictures DIR] [--failpoints-bin-dir DIR]
                            [--fuzz-count 200] [--keep]

Parts, each a script of this folder that can also be run alone:
  app-flow   app_flow.py   the real app and the real worker end to end (item 3)
  hooks      hooks.py      the test-hook paths and one real full-screen window (item 6)
  failures   failures.py   cancel, pause, worker deaths, limits, locked files (item 5)
  captures   captures.py   pictures of every state on a backdrop of the run's own (item 4)
  real-drop  realdrop.py   one drop with the real pointer; only with --real-drop
  fuzz       fuzz.py       hostile archives, --fuzz-count mutants (item 8); when the file exists
  stress     stress.py     5 GiB, 100,000 files, long and odd names (item 7); when the file exists

--bin-dir holds compurr.exe and purr.exe (default: COMPURR_BIN_DIR, else target/release); build
them with `cargo build --release --locked -p compurr-app -p compurr-cli`, and for --real-drop also
`--example dragtest`. The GUI parts hold the GUI mutex and use test namespaces of their own
(COMPURR_TEST=integration-...); only real-drop moves the pointer. --pictures keeps the pictures of
captures and real-drop in DIR. --failpoints-bin-dir is passed to failures.py for its disk-full case.

At the end the run also fails when it left something behind: a process started from --bin-dir or
--failpoints-bin-dir, or the test key or data folder of one of its own test namespaces.
Exit code: 0 when every part that ran passed and nothing was left behind, else 1.
"""
import argparse
import os
import subprocess
import sys
import tempfile
import time

import lib

HERE = os.path.dirname(os.path.abspath(__file__))
PARTS = [("app-flow", "app_flow.py"), ("hooks", "hooks.py"), ("failures", "failures.py"),
         ("captures", "captures.py"), ("real-drop", "realdrop.py"), ("fuzz", "fuzz.py"),
         ("stress", "stress.py")]


def command(name, script, a):
    cmd = [sys.executable, os.path.join(HERE, script), "--bin-dir", a.bin_dir]
    if name == "fuzz":
        cmd += ["--count", str(a.fuzz_count)]
        if a.work_root:
            cmd += ["--work-dir", a.work_root]
        return cmd
    if a.work_root:
        cmd += ["--work-root", a.work_root]
    if a.keep:
        cmd.append("--keep")
    if name == "failures" and a.failpoints_bin_dir:
        cmd += ["--failpoints-bin-dir", a.failpoints_bin_dir]
    if name in ("captures", "real-drop") and a.pictures:
        cmd += ["--out", os.path.join(a.pictures, name)]
    return cmd


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("--bin-dir", default=os.environ.get("COMPURR_BIN_DIR")
                   or os.path.join(lib.REPO, "target", "release"))
    p.add_argument("--work-root", default=None, help="folder for the work folders (default: temp)")
    p.add_argument("--only", default="", help="comma-separated part names")
    p.add_argument("--skip", default="", help="comma-separated part names")
    p.add_argument("--real-drop", action="store_true", help="also run realdrop.py (moves the pointer)")
    p.add_argument("--pictures", default=None, help="keep the pictures of captures and real-drop here")
    p.add_argument("--failpoints-bin-dir", default=None,
                   help="a build with compurr-core/failpoints, for the disk-full case")
    p.add_argument("--fuzz-count", type=int, default=200)
    p.add_argument("--keep", action="store_true", help="keep the work folders")
    a = p.parse_args()
    a.bin_dir = os.path.abspath(a.bin_dir)
    if a.failpoints_bin_dir:
        a.failpoints_bin_dir = os.path.abspath(a.failpoints_bin_dir)
    dirs = [a.bin_dir] + ([a.failpoints_bin_dir] if a.failpoints_bin_dir else [])
    names = [n for n, _ in PARTS]
    only = [n for n in a.only.split(",") if n]
    skip = [n for n in a.skip.split(",") if n]
    for n in only + skip:
        if n not in names:
            raise SystemExit(f"unknown part {n!r}; the parts are {', '.join(names)}")
    for exe in ("compurr.exe", "purr.exe"):
        if not os.path.isfile(os.path.join(a.bin_dir, exe)):
            raise SystemExit(f"{exe} is not in {a.bin_dir}")
    if a.work_root:
        a.work_root = os.path.abspath(a.work_root)
        os.makedirs(a.work_root, exist_ok=True)
    if a.pictures:
        a.pictures = os.path.abspath(a.pictures)

    fd, names_log = tempfile.mkstemp(prefix="compurr-e2e-names-", suffix=".txt", dir=a.work_root)
    os.close(fd)
    os.environ["COMPURR_E2E_NAMES"] = names_log
    pids_before = {pid for d in dirs for pid, _ in lib.running_from(d)}
    rows = []
    for name, script in PARTS:
        if (only and name not in only) or name in skip:
            rows.append(("SKIP", name, 0.0, "not asked for"))
        elif name == "real-drop" and not a.real_drop and name not in only:
            rows.append(("SKIP", name, 0.0, "moves the pointer; ask with --real-drop"))
        elif not os.path.isfile(os.path.join(HERE, script)):
            rows.append(("SKIP", name, 0.0, f"{script} does not exist"))
        else:
            print(f"== {name}: {script}", flush=True)
            start = time.monotonic()
            code = subprocess.run(command(name, script, a)).returncode
            rows.append(("PASS" if code == 0 else "FAIL", name, time.monotonic() - start,
                         "" if code == 0 else f"exit code {code}"))

    left = [f"process {pid} ({path})" for d in dirs for pid, path in lib.running_from(d)
            if pid not in pids_before]
    with open(names_log, encoding="utf-8") as f:
        left += lib.left_overs(f.read().split())
    os.remove(names_log)
    print("== summary", flush=True)
    for status, name, seconds, note in rows:
        print(f"{status} {name} ({seconds:.0f} s)" + (f": {note}" if note else ""), flush=True)
    for item in left:
        print(f"LEFT BEHIND {item}", flush=True)
    failed = [r for r in rows if r[0] == "FAIL"]
    ran = [r for r in rows if r[0] != "SKIP"]
    print(f"e2e: {len(ran) - len(failed)} of {len(ran)} parts passed, "
          f"{len(rows) - len(ran)} not run, {len(left)} left behind", flush=True)
    return 1 if failed or left or not ran else 0


if __name__ == "__main__":
    sys.exit(main())
