#!/usr/bin/env python3
"""The real app end to end with the real worker (integration work-list item 3).

    python tools/e2e/app_flow.py [--bin-dir DIR] [--work-root DIR] [--only a,b] [--keep]

Cases:
  pinned  Loaf pinned: a mixed folder is dropped through the test hook, the archive appears beside
          it under the name CONTRACTS.md 12 gives, the archive is dropped and extracted, and both
          trees are compared file by file by hash. Then one file and three items, for the other
          two name rules.
  tray    the same round trip in tray-only mode (`--tray`, Pinned = 0, a tray click shows Loaf).
  path    `compurr.exe PATH`: to a running instance, as the first start, an archive as PATH, and
          five PATH starts within a second, which must become one job.

Every app runs in a test namespace of its own (COMPURR_TEST=integration-...), the run holds the
GUI mutex, and no pointer or keyboard input is made. Exit code: 0 when every case passed, else 1.
"""
import os
import sys
import time

import lib
from lib import check


def job(app, timeout=900, fresh=False):
    """Waits for the job that was just handed to the app to start and to end. `fresh`: it is the
    app's first job, which may already be over (the worker count says that it started)."""
    started = lambda: app.q(lib.JOBS) > 0 or (fresh and app.q(lib.WORKERS) > 0)
    check(lib.wait_until(started, 15, 0.01), "no job started within 15 s")
    check(app.wait_idle(timeout), f"the job did not end within {timeout} s")


def entries(folder):
    return set(os.listdir(folder))


def compress(app, paths, expect, start=None, before=None):
    """Hands `paths` to the app (a test drop unless `start` does it, or the app was started with
    them and `before` lists the folder as it was) and checks that exactly the archive `expect`
    appeared, with a clean report. Returns the archive's path."""
    folder = os.path.dirname(expect)
    fresh = before is not None
    if not fresh:
        before = entries(folder)
        if start:
            start()
        else:
            check(app.test_drop(paths) == 1, "the drop was not accepted with the copy effect")
    job(app, fresh=fresh)
    new = entries(folder) - before
    check(new == {os.path.basename(expect)},
          f"expected only {os.path.basename(expect)!r} to appear, found {sorted(new)}")
    check(app.q(lib.FLAGS) == 0, f"report flags {app.q(lib.FLAGS)} after a clean job")
    check(app.q(lib.WORKERS) == 1, f"{app.q(lib.WORKERS)} workers ran for one clean job")
    # A small job can end inside the drop's 90 ms gulp (CONTRACTS.md 10), so the mood is waited for.
    check(lib.wait_until(lambda: app.mood() == "loaf", 1),
          f"Loaf shows {app.mood()!r} 1 s after a finished job, not the loaf")
    check(not lib.parts_in(folder), "a part file was left behind")
    return expect


def extract(app, archive, expect, start=None):
    """Hands the archive to the app and checks that exactly `expect` appeared."""
    folder = os.path.dirname(expect)
    before = entries(folder)
    if start:
        start()
    else:
        check(app.test_drop([archive]) == 1, "the archive drop was not accepted")
    job(app)
    new = entries(folder) - before
    check(new == {os.path.basename(expect)},
          f"expected only {os.path.basename(expect)!r} to appear, found {sorted(new)}")
    check(app.q(lib.FLAGS) == 0, f"report flags {app.q(lib.FLAGS)} after a clean extraction")
    check(not lib.parts_in(folder), "a part folder was left behind")
    return expect


def same(a, b):
    diffs = lib.same_tree(a, b)
    check(not diffs, f"{len(diffs)} differences, first: {diffs[:3]}")


def tested(args, archive, name):
    r = lib.purr(args.bin_dir, ["t", archive], name)
    check(r.returncode == 0, f"purr t says the archive is not sound: {r.stdout} {r.stderr}")


def round_trip(args, app, folder, seed):
    """A mixed folder: drop, archive beside it, drop the archive, compare. Returns a note."""
    src = lib.mixed_folder(os.path.join(folder, "mixed"), seed)
    archive = compress(app, [src], os.path.join(folder, "mixed.purr"))
    tested(args, archive, app.name)
    out = extract(app, archive, os.path.join(folder, "mixed (2)"))
    same(src, out)
    files = sum(1 for v in lib.tree(src).values() if v is not None)
    return f"{files} files, {os.path.getsize(archive)} bytes archived, trees equal"


def pinned(args, work):
    d = work.sub("pinned")
    app = lib.App(args.exe, "flow", settings=lib.PLACE)
    try:
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible when pinned")
        note = round_trip(args, app, d, 1)

        # One file: `<name>.purr` beside it; the extracted copy gets ` (2)` before the extension.
        one = lib.write(os.path.join(d, "single", "report.txt"), lib.text_bytes(21, 120_000))
        archive = compress(app, [one], one + ".purr")
        out = extract(app, archive, os.path.join(d, "single", "report (2).txt"))
        same(one, out)

        # Three items: `<first> and 2 more.purr` in the first one's folder; more than one
        # top-level entry extracts into a folder named after the archive.
        many = os.path.join(d, "many")
        first = lib.write(os.path.join(many, "alpha.txt"), lib.text_bytes(22, 50_000))
        second = lib.mixed_folder(os.path.join(many, "beta"), 2)
        third = lib.write(os.path.join(many, "gamma.bin"), lib.binary_bytes(23, 70_000))
        archive = compress(app, [first, second, third],
                           os.path.join(many, "alpha.txt and 2 more.purr"))
        out = extract(app, archive, os.path.join(many, "alpha.txt and 2 more"))
        check(entries(out) == {"alpha.txt", "beta", "gamma.bin"}, f"entries {sorted(entries(out))}")
        for item in (first, second, third):
            same(item, os.path.join(out, os.path.basename(item)))
        return note + "; one-file and three-item names as in CONTRACTS 12"
    finally:
        app.close()


def tray(args, work):
    d = work.sub("tray")
    app = lib.App(args.exe, "flowtray", settings={"Pinned": 0}, args=["--tray"])
    try:
        time.sleep(0.5)
        check(app.q(lib.VISIBLE) == 0, "Loaf is visible after a --tray start")
        check(app.q(lib.SUSPENDED) == 1, "a hidden Loaf is not suspended")
        check(app.q(lib.TRAY) == 1, "no tray icon")
        app.tray_click()
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 3), "a tray click did not show Loaf")
        left, top, n = app.rect()
        _, (wl, wt, wr, wb) = lib.monitor_at(left + n // 2, top + n // 2)
        check(wl <= left and wt <= top and left + n <= wr and top + n <= wb,
              "Loaf is not inside the work area")
        note = round_trip(args, app, d, 3)
        # Tray mode: Loaf leaves 10 s after the last interaction.
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 0, 14, 0.1),
              "Loaf did not leave 10 s after the last interaction")
        check(app.reg("Pinned") == 0, "the Pinned setting changed")
        return note + "; Loaf came for the tray click and left afterwards"
    finally:
        app.close()


def ended(proc, what):
    try:
        code = proc.wait(15)
    except Exception:
        proc.kill()
        raise lib.CheckFailed(f"{what} did not end within 15 s")
    check(code == 0, f"{what} ended with exit code {code}")


def path(args, work):
    d = work.sub("path")
    # As the first start: the app itself starts the job.
    src = lib.mixed_folder(os.path.join(d, "first", "start"), 4)
    archive = os.path.join(d, "first", "start.purr")
    before = entries(os.path.dirname(archive))
    app = lib.App(args.exe, "flowpath", settings=lib.PLACE, args=[src])
    try:
        compress(app, None, archive, before=before)
        tested(args, archive, app.name)

        # To the running instance: a folder, then the archive it made (what "open" does).
        src = lib.mixed_folder(os.path.join(d, "second", "sent"), 5)
        archive = compress(app, None, os.path.join(d, "second", "sent.purr"),
                           start=lambda: ended(app.second(src), "the second instance"))
        out = extract(app, archive, os.path.join(d, "second", "sent (2)"),
                      start=lambda: ended(app.second(archive), "the second instance"))
        same(src, out)

        # Five starts within a second: one job, one archive with all five in it.
        five = os.path.join(d, "five")
        items = [lib.write(os.path.join(five, f"item-{i}.txt"), lib.text_bytes(30 + i, 200_000))
                 for i in range(5)]
        listed = entries(five)
        began = time.monotonic()
        seconds = [app.second(p) for p in items]
        took = time.monotonic() - began
        most = 0

        def watch():
            nonlocal most
            most = max(most, app.q(lib.JOBS))
            return most > 0

        for s in seconds:
            ended(s, "a second instance")
        check(lib.wait_until(watch, 15, 0.01), "no job started")
        check(lib.wait_until(lambda: not watch() or app.q(lib.JOBS) == 0, 600, 0.02),
              "the job did not end")
        new = sorted(entries(five) - listed)
        check(took < 1.0, f"starting five instances took {took:.2f} s on this machine, "
                          f"so the check says nothing (made {new})")
        check(most == 1, f"{most} jobs were queued at once for five forwarded paths")
        check(len(new) == 1 and new[0].endswith(" and 4 more.purr")
              and new[0][:-len(" and 4 more.purr")] in {os.path.basename(p) for p in items},
              f"five forwarded paths made {new}")
        check(app.q(lib.FLAGS) == 0 and app.q(lib.WORKERS) == 1, "the job was not clean")
        out = os.path.join(d, "five-out")
        r = lib.purr(args.bin_dir, ["x", "-o", out, os.path.join(five, new[0])], app.name)
        check(r.returncode == 0, f"purr x failed: {r.stdout} {r.stderr}")
        inner = os.path.join(out, os.listdir(out)[0]) if len(os.listdir(out)) == 1 else out
        for item in items:
            same(item, os.path.join(inner, os.path.basename(item)))
        return (f"first start, forwarded folder and archive, five starts in {took * 1000:.0f} ms "
                f"-> {new[0]!r}")
    finally:
        app.close()


def main():
    args = lib.arguments(__doc__.split("\n")[0])
    cases = lib.Cases("app-flow", args.only)
    with lib.GuiLock(), lib.Work(args, "flow") as work:
        for name, fn in (("pinned", pinned), ("tray", tray), ("path", path)):
            cases.run(name, lambda fn=fn: fn(args, work))
    return cases.finish()


if __name__ == "__main__":
    sys.exit(main())
