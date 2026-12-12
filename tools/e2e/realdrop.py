#!/usr/bin/env python3
"""The single real-drop check, and the drop as this PC shows it (integration items 3 and 4).

    python tools/e2e/realdrop.py [--bin-dir DIR] [--dragtest EXE] [--work-root DIR] [--out DIR]

THIS SCRIPT MOVES THE REAL POINTER for up to 3 s: it runs the app's `dragtest` example once, which
presses the left button on a small window of its own, carries generated temp files onto Loaf and
releases them there (it restores the pointer and aborts if anything else moves it). run.py does
not run this script unless asked with --real-drop. Everything else in tools/e2e needs no pointer.

The app runs with its default settings (only its place on the screen is set), on a backdrop window
of the run's own, and the backdrop's rectangle is recorded for the whole drop: before, while the
files hover over Loaf, while the job runs, and after. The frames that differ from the one before
are saved in --out as frame-<n>-<ms>-<mood>.png, and the last frame of the hover as hover.png. The
summary says which moods were seen and how many different pictures each phase had, which is
whether Loaf visibly reacts under this PC's motion setting.

Checks: dragtest reports a drop with the copy effect, the pointer back where it was, one job, a
clean report, the archive beside the dragged folder, and the extracted copy equal to the input.
Exit code: 0 when the check passed, else 1.
"""
import os
import subprocess
import sys
import tempfile
import threading
import time

import lib
from lib import check


class Recorder(threading.Thread):
    """Grabs the backdrop's rectangle about 20 times a second; keeps a frame when it differs
    from the one before. frames: [(seconds, mood, Picture)]."""

    def __init__(self, app, back):
        super().__init__(daemon=True)
        self.app, self.back = app, back
        self.frames = []
        self.error = None
        self.began = time.monotonic()
        self._halt = threading.Event()

    def run(self):
        while not self._halt.is_set():
            try:
                pic = lib.capture(self.app, self.back)
                if not self.frames or self.frames[-1][2].rgb != pic.rgb:
                    self.frames.append((time.monotonic() - self.began, self.app.mood(), pic))
            except lib.CheckFailed as e:
                self.error = self.error or str(e)
            time.sleep(0.04)

    def stop(self):
        self._halt.set()
        self.join(5)


def seen(moods):
    """The different moods in the order they first appeared, as text."""
    return ", ".join(dict.fromkeys(moods)) or "none"


def drop(args, work):
    work_real = os.path.realpath(work.path).lower()
    check(work_real.startswith(os.path.realpath(tempfile.gettempdir()).lower()),
          "dragtest only drags files inside the temp folder; choose a --work-root there")
    d = work.sub("drop")
    src = lib.mixed_folder(os.path.join(d, "Sample files"), 70)
    lib.write(os.path.join(src, "long text.txt"), lib.big_text(71, 8 << 20))
    app = lib.App(args.exe, "realdrop", settings=lib.PLACE)
    back = recorder = None
    try:
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible")
        motion = lib.wt.BOOL(1)
        lib.user32.SystemParametersInfoW(0x1042, 0, lib.ctypes.byref(motion), 0)
        back = lib.Backdrop.around(app, 50, (0xF3, 0xF6, 0xEE))  # the README's page colour
        recorder = Recorder(app, back)
        recorder.start()
        time.sleep(1.0)
        started = time.monotonic() - recorder.began
        tool = subprocess.Popen([args.dragtest, "--hover-ms", "1500", src], env=app.env,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        first = tool.stdout.readline().strip()
        hover_at = time.monotonic() - recorder.began
        try:
            out, err = tool.communicate(timeout=15)
        except subprocess.TimeoutExpired:
            tool.kill()
            tool.communicate()
            raise lib.CheckFailed("dragtest did not end within 15 s")
        dropped_at = time.monotonic() - recorder.began
        result = (first + " " + out.strip()).strip()
        check(first == "hover", f"dragtest did not reach Loaf: {result} {err.strip()}")
        check(tool.returncode == 0 and "dropped=true" in result and "aborted=false" in result
              and "cursor_restored=true" in result, f"dragtest: {result} {err.strip()}")
        check(app.wait_job_started(15), "the real drop started no job")
        check(app.wait_idle(900), "the job did not end")
        ended_at = time.monotonic() - recorder.began
        time.sleep(1.5)
        recorder.stop()
        check(app.q(lib.FLAGS) == 0 and app.q(lib.WORKERS) == 1,
              f"report flags {app.q(lib.FLAGS)}, {app.q(lib.WORKERS)} workers")
        archive = os.path.join(d, "Sample files.purr")
        check(os.path.isfile(archive) and not lib.parts_in(d), "no archive beside the dragged folder")
        check_dir = os.path.join(d, "check")
        r = lib.purr(args.bin_dir, ["x", "-o", check_dir, archive], app.name)
        check(r.returncode == 0, f"purr x failed: {r.stdout} {r.stderr}")
        diffs = lib.same_tree(src, os.path.join(check_dir, "Sample files"))
        check(not diffs, f"{len(diffs)} differences, first: {diffs[:3]}")
        check(not recorder.error, f"a frame was thrown away: {recorder.error}")

        phases = {"before": (0, started), "hover": (hover_at, dropped_at),
                  "job": (dropped_at, ended_at), "after": (ended_at, 1e9)}
        lines = []
        for name, (lo, hi) in phases.items():
            inside = [f for f in recorder.frames if lo <= f[0] < hi]
            lines.append(f"{name}: {len(inside)} new pictures, moods {seen([f[1] for f in inside])}")
        for i, (t, mood, pic) in enumerate(recorder.frames):
            pic.save(os.path.join(args.out, f"frame-{i:03d}-{round(t * 1000):06d}-{mood}.png"))
        hover = [f for f in recorder.frames if started <= f[0] < dropped_at and f[1] == "alert"]
        check(hover, "Loaf did not look up while the files hovered over it")
        hover[-1][2].save(os.path.join(args.out, "hover.png"))
        setting = "on" if motion.value else "off (Motion resolves to Reduced)"
        print(f"  Windows animations: {setting}", flush=True)
        for line in lines:
            print("  " + line, flush=True)
        print(f"  frames: {args.out} ({len(recorder.frames)} pictures, hover.png)", flush=True)
        return f"{result}; one job, archive correct; {'; '.join(lines)}"
    finally:
        try:
            if recorder and recorder.is_alive():
                recorder.stop()
            if back:
                back.close()
        finally:
            app.close()


def main():
    def extra(p):
        p.add_argument("--dragtest", default=None,
                       help="dragtest.exe (default: examples/dragtest.exe in --bin-dir)")
        p.add_argument("--out", default=None, help="folder for the frames (default: in the work folder)")

    args = lib.arguments(__doc__.split("\n")[0], extra)
    args.dragtest = args.dragtest or os.path.join(args.bin_dir, "examples", "dragtest.exe")
    if not os.path.isfile(args.dragtest):
        raise SystemExit(f"{args.dragtest} is missing: cargo build --release -p compurr-app "
                         f"--example dragtest")
    cases = lib.Cases("real-drop", args.only)
    with lib.GuiLock(), lib.Work(args, "drop") as work:
        if args.out:
            args.out = os.path.abspath(args.out)
            os.makedirs(args.out, exist_ok=True)
        else:
            args.out = work.sub("frames")
        cases.run("drop", lambda: drop(args, work))
    return cases.finish()


if __name__ == "__main__":
    sys.exit(main())
