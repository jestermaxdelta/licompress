#!/usr/bin/env python3
"""Failure paths of the real app with the real worker (integration work-list item 5).

    python tools/e2e/failures.py [--bin-dir DIR] [--work-root DIR] [--only a,b] [--keep]
                                 [--failpoints-bin-dir DIR] [--load N]

Cases:
  cancel         a cancel in the middle of a generic-lane job: the part file is gone within the
                 limit of CONTRACTS.md 7 (2 s), the app reports the job over within 3 s, no
                 archive, no worker left.
  cancel-typed   the same while one long typed unit (a large gzip stream) is being encoded.
  pause          pause stops the worker's CPU use, resume finishes the job with a correct archive.
  kill-compress  the worker is ended mid-compress: exactly one safe-mode retry, a correct archive,
                 the safe-mode note in the report, no part file.
  kill-extract   the worker is ended while the second of three archives is extracted: the first
                 is not extracted again, the second fails with the extract text, the third extracts.
  budget         an archive written with --budget 1024 that needs more than 256 MiB to decode is
                 extracted by the app at 256 MiB: it works and the worker's peak commit stays
                 within the archive's stated need x 1.10.
  low-budget     the 128 MiB Balanced setting packs a mixed folder without a safe-mode retry.
  over-limit     the running compress worker meets a memory limit it cannot stay under (a nested
                 Job Object, because the app accepts no budget below 128 MiB): handled as a worker
                 death, with the safe-mode retry.
  unwritable     the input's folder cannot be written: the archive goes to Downloads.
  locked         half of one file is byte-range locked by another process: a warning naming the
                 file, and a correct archive of everything else.
  second         a second instance: a plain start and a `--tray` start exit 0 and leave one app; a
                 PATH start while a job runs queues a second job.
  disk-full      needs --failpoints-bin-dir (a compurr.exe built with
                 `--features compurr-core/failpoints`): the output meets ERROR_DISK_FULL, the
                 report says so and nothing is left. Not run without it: the failpoints are a
                 compile-time feature of the engine, there is no environment variable for them.

--load N keeps N busy Python processes (normal priority) running while the app of `cancel` and
`cancel-typed` works and is cancelled, so the two time limits are checked on a loaded machine.

Every app runs in a test namespace of its own, the run holds the GUI mutex, and no pointer or
keyboard input is made. Timings are read while other programs may be running: the limits checked
are the contract's own, never a speed. Exit code: 0 when every case that ran passed, else 1.
"""
import ctypes
import ctypes.wintypes as wt
import gzip
import json
import os
import secrets
import subprocess
import sys
import time

import lib
from lib import check

# CONTRACTS.md 7: the part file is deleted within 2 s of the cancel flag; 10: the app ends the
# worker's Job Object 2 s after the cancel if it is still there. The job is then reported over
# within 3 s (PLAN.md 21.6): the 2 s kill and a second for the worker to die and the app to see it.
PART_GONE_S = 2.0
JOB_OVER_S = 3.0
SAFE_NOTE = "Compurr had to start over in safe mode. The archive is complete and was checked."
WORKING = ("gulp", "knead-a", "knead-b", "paused")

LOCK_HALF = r"""
import ctypes, ctypes.wintypes as wt, os, sys
k = ctypes.WinDLL("kernel32", use_last_error=True)
k.CreateFileW.restype = wt.HANDLE
k.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD,
                          wt.HANDLE]
k.LockFileEx.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, ctypes.c_void_p]
class OVERLAPPED(ctypes.Structure):
    _fields_ = [("Internal", ctypes.c_size_t), ("InternalHigh", ctypes.c_size_t),
                ("Offset", wt.DWORD), ("OffsetHigh", wt.DWORD), ("hEvent", wt.HANDLE)]
size = os.path.getsize(sys.argv[1])
h = k.CreateFileW(sys.argv[1], 0xC0000000, 7, None, 3, 0, None)
o = OVERLAPPED(Offset=size // 2)
ok = k.LockFileEx(h, 3, 0, size - size // 2, 0, ctypes.byref(o))  # exclusive, fail at once
print("locked" if ok else "failed %d" % ctypes.get_last_error(), flush=True)
sys.stdin.read()
"""

# One busy process of --load; it also ends by itself when its input closes (this script ended).
BURN = r"""
import os, sys, threading
threading.Thread(target=lambda: (sys.stdin.read(), os._exit(0)), daemon=True).start()
while True:
    pass
"""


class Load:
    """`n` busy Python processes for as long as the block runs."""

    def __init__(self, n):
        self.n, self.procs = n, []

    def __enter__(self):
        for _ in range(self.n):
            self.procs.append(subprocess.Popen([sys.executable, "-c", BURN], stdin=subprocess.PIPE))
        return self

    def __exit__(self, *exc):
        for p in self.procs:
            p.kill()
        for p in self.procs:
            p.wait()


def start(args, tag, settings=None, exe=None):
    app = lib.App(exe or args.exe, tag, settings=dict(lib.PLACE, **(settings or {})))
    try:
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible")
    except BaseException:
        app.close()
        raise
    return app


def entries(folder):
    return set(os.listdir(folder))


def wait_part(folder, prefix="", timeout=120):
    """Waits for a part file or folder in `folder` whose name starts with `prefix`."""
    def there():
        return any(os.path.basename(p).startswith(prefix) for p in lib.parts_in(folder))
    check(lib.wait_until(there, timeout, 0.01), f"no part {prefix!r}... appeared in {timeout} s")


def worker_of(app):
    pid = app.q(lib.WORKER_PID)
    check(pid > 0 and app.q(lib.JOBS) > 0, "the job was over before the case could act on it")
    return pid


def last_json(r):
    lines = [line for line in r.stdout.splitlines() if line.startswith("{")]
    check(lines, f"purr printed no JSON line: exit {r.returncode}, {r.stdout[-200:]} {r.stderr[-200:]}")
    return json.loads(lines[-1])


def unpacked(args, name, archive, into):
    """Extracts `archive` with purr.exe into the new folder `into`; returns the one entry in it."""
    r = lib.purr(args.bin_dir, ["x", "-o", into, archive], name)
    check(r.returncode == 0, f"purr x failed with {r.returncode}: {r.stdout[-200:]} {r.stderr[-200:]}")
    inside = os.listdir(into)
    check(len(inside) == 1, f"purr x made {inside}")
    return os.path.join(into, inside[0])


def same(a, b, skip=()):
    diffs = lib.same_tree(a, b, skip)
    check(not diffs, f"{len(diffs)} differences, first: {diffs[:3]}")


def bulk(folder, seed, mib):
    """A folder for the generic lane: one large text file and a little binary data."""
    lib.write(os.path.join(folder, "long.txt"), lib.big_text(seed, mib << 20))
    lib.write(os.path.join(folder, "table.bin"), lib.binary_bytes(seed + 1, 300_000))
    return folder


def cancelled(app, folder, pid, lane):
    """Cancels the running job and checks everything a cancel promises. Returns a note."""
    began = time.monotonic()
    app.command(lib.CMD_CANCEL)
    gone = lib.wait_until(lambda: not lib.parts_in(folder), 8, 0.01)
    took = time.monotonic() - began
    check(gone, "the part file was still there 8 s after the cancel")
    check(took <= PART_GONE_S, f"the part file was gone only {took:.2f} s after the cancel")
    # 60 s is a liveness limit, so a late end is measured and named rather than cut off.
    check(app.wait_idle(60), "the job did not end within 60 s of the cancel")
    over = time.monotonic() - began
    check(over <= JOB_OVER_S, f"the job was reported over only {over:.2f} s after the cancel "
                              f"(part file gone after {took:.2f} s)")
    check(lib.wait_until(lambda: not lib.pid_alive(pid), 30),
          "the worker was still alive 30 s after the job ended")
    check(app.q(lib.FLAGS) == lib.F_CANCELLED, f"report flags {app.q(lib.FLAGS)}, not cancelled")
    check(not [n for n in entries(folder) if n.endswith(".purr")], "a cancelled job left an archive")
    check(lib.wait_until(lambda: app.mood() not in WORKING, 1),
          f"Loaf still shows {app.mood()!r} 1 s after the cancelled job ended")
    return (f"{lane}: part file gone {took:.2f} s after the cancel, job over after {over:.2f} s,"
            " no archive, no worker")


def cancel(args, work):
    d = work.sub("cancel")
    src = bulk(os.path.join(d, "bulk"), 40, 48)
    before = lib.tree(src)
    with Load(args.load):
        app = start(args, "cancel")
        try:
            check(app.test_drop([src]) == 1, "the drop was not accepted")
            wait_part(d)
            time.sleep(0.5)
            note = cancelled(app, d, worker_of(app), "generic lane")
        finally:
            app.close()
    check(lib.tree(src) == before, "the cancelled job changed the input")
    return note


def cancel_typed(args, work):
    d = work.sub("cancel-typed")
    src = lib.write(os.path.join(d, "large.gz"),
                    gzip.compress(lib.big_text(41, 32 << 20), 6, mtime=0))
    # What the engine does with this file, so the cancel below is known to meet a typed unit.
    probe = os.path.join(d, "probe.purr")
    name = lib.namespace("typedprobe")
    try:
        j = last_json(lib.purr(args.bin_dir, ["c", "--json", "--no-verify", "-o", probe, src], name))
    finally:
        lib.cleanup_namespace(name)
    os.remove(probe)
    routes = {r["route"]: r["files"] for r in j["routes"]}
    unit_ms = j["typed_unit_max_ms"]
    check(routes == {"deflate": 1}, f"the gzip file went through {routes}, not one typed unit")
    check(unit_ms >= 1500, f"the typed unit took only {unit_ms} ms, too short to cancel inside it")
    with Load(args.load):  # after the probe, so its time is not the load's
        app = start(args, "canceltyped")
        try:
            check(app.test_drop([src]) == 1, "the drop was not accepted")
            wait_part(d)
            time.sleep(0.3)
            return cancelled(app, d, worker_of(app), f"inside a typed unit of {unit_ms} ms")
        finally:
            app.close()


def pause(args, work):
    d = work.sub("pause")
    src = bulk(os.path.join(d, "bulk"), 42, 32)
    app = start(args, "pause")
    try:
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        wait_part(d)
        time.sleep(0.5)
        pid = worker_of(app)
        app.command(lib.CMD_PAUSE)
        check(lib.wait_until(lambda: app.mood() == "paused", 3), f"Loaf shows {app.mood()!r}")
        time.sleep(2.2)  # the generic lane acts within 2 s
        cpu = lib.cpu_seconds(pid)
        time.sleep(2.0)
        used = lib.cpu_seconds(pid) - cpu
        check(app.q(lib.JOBS) == 1 and lib.pid_alive(pid), "the paused job ended")
        check(used < 0.05, f"the paused worker used {used:.2f} s of CPU in 2 s")
        app.command(lib.CMD_PAUSE)
        check(lib.wait_until(lambda: app.mood() != "paused", 3), "Loaf still shows the pause")
        check(app.wait_idle(900), "the resumed job did not end")
        check(app.q(lib.FLAGS) == 0 and app.q(lib.WORKERS) == 1, "the resumed job was not clean")
        archive = os.path.join(d, "bulk.purr")
        check(os.path.isfile(archive) and not lib.parts_in(d), "no archive, or a part file left")
        same(src, unpacked(args, app.name, archive, os.path.join(d, "check")))
        return f"paused worker used {used:.3f} s of CPU in 2 s; resumed, archive correct"
    finally:
        app.close()


def kill_compress(args, work):
    d = work.sub("kill-compress")
    src = lib.mixed_folder(os.path.join(d, "mixed"), 43)
    lib.write(os.path.join(src, "long.txt"), lib.big_text(44, 24 << 20))
    app = start(args, "killc")
    try:
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        wait_part(d)
        time.sleep(0.3)
        lib.kill_pid(worker_of(app))
        check(app.wait_idle(1200), "the job did not end after the worker was ended")
        check(app.q(lib.WORKERS) == 2, f"{app.q(lib.WORKERS)} workers ran, not the first and one retry")
        check(app.q(lib.FLAGS) == lib.F_SAFE_NOTE, f"report flags {app.q(lib.FLAGS)}, not the safe note")
        check(entries(d) == {"mixed", "mixed.purr"}, f"the folder holds {sorted(entries(d))}")
        text = lib.report_text(app)
        check(text and SAFE_NOTE in text, f"the report does not carry the safe-mode note: {text!r}")
        same(src, unpacked(args, app.name, os.path.join(d, "mixed.purr"), os.path.join(d, "check")))
        return "one safe-mode retry, archive correct, the note is in the report, no part file"
    finally:
        app.close()


def kill_extract(args, work):
    d = work.sub("kill-extract")
    srcs = {"one": lib.mixed_folder(os.path.join(d, "src", "one"), 45),
            "two": bulk(os.path.join(d, "src", "two"), 46, 48),
            "three": lib.mixed_folder(os.path.join(d, "src", "three"), 47)}
    out = os.path.join(d, "archives")
    os.makedirs(out)
    name = lib.namespace("killxmake")
    try:
        for n, src in srcs.items():
            r = lib.purr(args.bin_dir, ["c", "-o", os.path.join(out, n + ".purr"), src], name)
            check(r.returncode == 0, f"purr c failed for {n}: {r.stderr[-200:]}")
    finally:
        lib.cleanup_namespace(name)
    app = start(args, "killx")
    try:
        archives = [os.path.join(out, n + ".purr") for n in ("one", "two", "three")]
        check(app.test_drop(archives) == 1, "the drop was not accepted")
        wait_part(out, "two.part-")
        check(os.path.isdir(os.path.join(out, "one")), "the first archive was not extracted first")
        lib.kill_pid(worker_of(app))
        check(app.wait_idle(600), "the session did not end after the worker was ended")
        check(app.q(lib.WORKERS) == 2, f"{app.q(lib.WORKERS)} workers ran, not two")
        check(app.q(lib.FLAGS) & lib.F_FAILED, f"report flags {app.q(lib.FLAGS)}: no failure")
        want = {"one.purr", "two.purr", "three.purr", "one", "three"}
        check(entries(out) == want, f"the folder holds {sorted(entries(out))}")
        same(srcs["one"], os.path.join(out, "one"))
        same(srcs["three"], os.path.join(out, "three"))
        text = lib.report_text(app)
        line = 'Something went wrong while extracting "two.purr". Nothing was extracted.'
        check(text and line in text, f"the report does not say what failed: {text!r}")
        return "first kept and not extracted twice, second failed with the extract text, third extracted"
    finally:
        app.close()


def budget(args, work):
    d = work.sub("budget")
    src = os.path.join(d, "wide")
    # A gzip stream is one typed unit whose decode memory grows with its inflated size. Under
    # 1024 MiB the writer takes this one as a typed unit that needs more than 256 MiB to decode;
    # under 256 MiB it would have stored the file as it is.
    lib.write(os.path.join(src, "large.gz"), gzip.compress(lib.big_text(48, 80 << 20), 6, mtime=0))
    archive = os.path.join(d, "arch", "wide.purr")
    os.makedirs(os.path.dirname(archive))
    name = lib.namespace("budgetmake")
    try:
        # No verify pass here: `purr t` below reads the whole archive back anyway.
        made = last_json(lib.purr(args.bin_dir, ["c", "--json", "--no-verify", "--budget", 1024,
                                                 "-o", archive, src], name))
        check(made["exit"] == 0, f"purr c --budget 1024 ended with {made['exit']}")
        tested = last_json(lib.purr(args.bin_dir, ["t", "--json", "--budget", 256, archive], name))
        check(tested["exit"] == 0, f"purr t ended with {tested['exit']}")
        need = tested["decode_need_bytes"]
    finally:
        lib.cleanup_namespace(name)
    routes = {r["route"]: r["files"] for r in made["routes"]}
    check(need > 256 << 20, f"the archive's stated need is {need} bytes (routes {routes}), not "
                            f"above 256 MiB, so the case says nothing")
    app = start(args, "budget", {"BudgetMiB": 256})
    try:
        check(app.reg("BudgetMiB") == 256, "the app does not run at 256 MiB")
        check(app.test_drop([archive]) == 1, "the drop was not accepted")
        check(app.wait_job_started(15), "no job started")
        watch = lib.PeakWatch(app.q(lib.WORKER_PID))
        check(watch.h, "the worker could not be opened")
        check(app.wait_idle(1800, tick=watch.sample), "the extraction did not end")
        peak = watch.sample()
        watch.close()
        check(app.q(lib.FLAGS) == 0 and app.q(lib.WORKERS) == 1, "the extraction was not clean")
        same(src, os.path.join(d, "arch", "wide"))
        limit = need * 1.10
        check(0 < peak <= limit, f"worker peak commit {peak} over {limit:.0f} (stated need {need})")
        return (f"routes {routes}; stated need {need / 2**20:.1f} MiB, above the app's 256 MiB; "
                f"worker peak commit {peak / 2**20:.1f} MiB, within need x 1.10; trees equal")
    finally:
        app.close()


def low_budget(args, work):
    d = work.sub("low-budget")
    src = lib.mixed_folder(os.path.join(d, "mixed"))
    app = start(args, "lowbudget", {"BudgetMiB": 128, "Profile": 1})
    try:
        check(app.reg("BudgetMiB") == 128, "the 128 MiB setting was lost")
        check(app.test_drop([src]) == 1 and app.wait_job_started(15), "the drop did not start")
        check(app.wait_idle(180), "the job did not finish")
        check(app.q(lib.FLAGS) == 0 and app.q(lib.WORKERS) == 1, "warnings, failure or safe-mode retry")
        same(src, unpacked(args, app.name, src + ".purr", os.path.join(d, "check")))
        return "128 MiB Balanced, one worker process, trees equal"
    finally:
        app.close()


def over_limit(args, work):
    d = work.sub("over-limit")
    src = bulk(os.path.join(d, "bulk"), 50, 24)
    app = start(args, "overlimit")
    job = None
    try:
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        wait_part(d)
        time.sleep(0.3)
        job = lib.cap_memory(worker_of(app), 4 << 20)
        check(app.wait_idle(1200), "the job did not end")
        check(app.q(lib.WORKERS) == 2, f"{app.q(lib.WORKERS)} workers ran: the limit did not end the first")
        check(app.q(lib.FLAGS) == lib.F_SAFE_NOTE, f"report flags {app.q(lib.FLAGS)}, not the safe note")
        check(entries(d) == {"bulk", "bulk.purr"}, f"the folder holds {sorted(entries(d))}")
        same(src, unpacked(args, app.name, os.path.join(d, "bulk.purr"), os.path.join(d, "check")))
        return "the worker died at its memory limit; one safe-mode retry made a correct archive"
    finally:
        if job:
            lib.kernel32.CloseHandle(job)
        app.close()


class GUID(ctypes.Structure):
    _fields_ = [("a", wt.DWORD), ("b", wt.WORD), ("c", wt.WORD), ("d", ctypes.c_ubyte * 8)]


def downloads_folder():
    """FOLDERID_Downloads, where the engine falls back to."""
    shell32 = ctypes.WinDLL("shell32")
    ole32 = ctypes.WinDLL("ole32")
    ole32.CoTaskMemFree.argtypes = [ctypes.c_void_p]
    fid = GUID(0x374DE290, 0x123F, 0x4565,
               (ctypes.c_ubyte * 8)(0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B))
    out = ctypes.c_wchar_p()
    hr = shell32.SHGetKnownFolderPath(ctypes.byref(fid), 0, None, ctypes.byref(out))
    check(hr == 0 and out.value, "the Downloads folder could not be found")
    path = out.value
    ole32.CoTaskMemFree(ctypes.cast(out, ctypes.c_void_p))
    return path


def icacls(*args):
    r = subprocess.run(["icacls", *args], capture_output=True, text=True)
    check(r.returncode == 0, f"icacls {args[1:]} failed: {r.stdout} {r.stderr}")


def unwritable(args, work):
    d = work.sub("unwritable")
    parent = os.path.join(d, "no-entry")
    name = "compurr-e2e-" + secrets.token_hex(4)  # a name of this run's own, also in Downloads
    src = lib.mixed_folder(os.path.join(parent, name), 51)
    landed = os.path.join(downloads_folder(), name + ".purr")
    check(not os.path.exists(landed), f"{landed} already exists")
    app = start(args, "unwritable")
    denied = False
    try:
        # Nobody may add a file or a folder to the input's parent (the Everyone group, by SID).
        icacls(parent, "/deny", "*S-1-1-0:(WD,AD)")
        denied = True
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        check(app.wait_job_started(15), "no job started")
        check(app.wait_idle(600), "the job did not end")
        check(entries(parent) == {name}, f"something was written to the folder: {sorted(entries(parent))}")
        check(os.path.isfile(landed), f"no archive in Downloads (report flags {app.q(lib.FLAGS)})")
        check(app.q(lib.FLAGS) == 0 and app.q(lib.WORKERS) == 1, "the job was not clean")
        same(src, unpacked(args, app.name, landed, os.path.join(d, "check")))
        return "the folder refused the part file; the archive went to Downloads and is correct"
    finally:
        app.close()
        if denied:
            icacls(parent, "/remove:d", "*S-1-1-0")
        # The archive and any part file of it: the only files this case can put into Downloads.
        downloads = os.path.dirname(landed)
        for n in os.listdir(downloads):
            p = os.path.join(downloads, n)
            if n.startswith(name + ".purr") and os.path.isfile(p):
                os.remove(p)


def locked(args, work):
    d = work.sub("locked")
    src = lib.mixed_folder(os.path.join(d, "papers"), 52)
    big = lib.write(os.path.join(src, "held.txt"), lib.big_text(53, 8 << 20))
    holder = subprocess.Popen([sys.executable, "-c", LOCK_HALF, big], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
    app = None
    try:
        answer = holder.stdout.readline().strip()
        check(answer == "locked", f"the second half of the file could not be locked: {answer}")
        app = start(args, "locked")
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        check(app.wait_job_started(15), "no job started")
        check(app.wait_idle(900), "the job did not end")
        check(app.q(lib.FLAGS) == lib.F_WARNINGS, f"report flags {app.q(lib.FLAGS)}, not a warning")
        check(app.q(lib.WORKERS) == 1, "the worker was restarted")
        check(entries(d) == {"papers", "papers.purr"}, f"the folder holds {sorted(entries(d))}")
        text = lib.report_text(app)
        check(text and "held.txt" in text, f"the report does not name the file: {text!r}")
    finally:
        holder.stdin.close()
        holder.wait(10)
        if app:
            copy = None
            try:
                copy = unpacked(args, app.name, os.path.join(d, "papers.purr"), os.path.join(d, "check"))
            finally:
                app.close()
    same(src, copy, skip=("held.txt",))
    check(not os.path.exists(os.path.join(copy, "held.txt")), "half a file was archived")
    return "warning names the locked file; it was left out whole and every other file is correct"


def second(args, work):
    d = work.sub("second")
    first = bulk(os.path.join(d, "a", "first"), 54, 16)
    other = lib.mixed_folder(os.path.join(d, "b", "other"), 55)
    app = start(args, "second")
    try:
        mine = lambda: [p for p, parent, exe in lib.processes()
                        if exe.lower() == "compurr.exe" and parent == os.getpid()]
        for extra in ((), ("--tray",)):
            p = app.second(*extra)
            check(p.wait(15) == 0, f"a second start {extra} ended with {p.returncode}")
        check(mine() == [app.proc.pid], f"instances of this run: {mine()}")
        check(app.q(lib.VISIBLE) == 1 and app.q(lib.JOBS) == 0, "the second starts changed the app")
        check(app.test_drop([first]) == 1, "the drop was not accepted")
        wait_part(os.path.join(d, "a"))
        p = app.second(other)
        check(p.wait(15) == 0, f"the PATH start ended with {p.returncode}")
        check(lib.wait_until(lambda: app.q(lib.JOBS) == 2, 5, 0.01), "the forwarded path was not queued")
        check(app.wait_idle(900), "the two jobs did not end")
        check(app.q(lib.FLAGS) == 0, f"report flags {app.q(lib.FLAGS)}")
        same(first, unpacked(args, app.name, os.path.join(d, "a", "first.purr"), os.path.join(d, "c1")))
        same(other, unpacked(args, app.name, os.path.join(d, "b", "other.purr"), os.path.join(d, "c2")))
        return "plain and --tray second starts exit 0 and leave one app; a PATH start queued a second job"
    finally:
        app.close()


def disk_full(args, work):
    exe = os.path.join(args.failpoints_bin_dir, "compurr.exe")
    check(os.path.isfile(exe), f"no compurr.exe in {args.failpoints_bin_dir}")
    d = work.sub("disk-full")
    # The marker is in the part file's name, so the output meets ERROR_DISK_FULL after 4096 bytes.
    src = bulk(os.path.join(d, "diskfull-4096"), 56, 4)
    app = start(args, "diskfull", exe=exe)
    try:
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        check(app.wait_job_started(15), "no job started")
        check(app.wait_idle(600), "the job did not end")
        check(app.q(lib.FLAGS) == lib.F_FAILED, f"report flags {app.q(lib.FLAGS)}, not a failure")
        check(app.q(lib.WORKERS) == 1, "a full disk was retried in safe mode")
        check(entries(d) == {"diskfull-4096"}, f"the folder holds {sorted(entries(d))}")
        # A job this short can end inside the drop's 90 ms gulp, so the mood is waited for.
        check(lib.wait_until(lambda: app.mood() == "sad", 1), f"Loaf shows {app.mood()!r}")
        text = lib.report_text(app)
        drive = os.path.splitdrive(os.path.abspath(d))[0]
        line = f"Not enough space on {drive}. Your files are untouched."
        check(text and line in text, f"the report does not say the disk is full: {text!r}")
        return f"report: {line!r}; nothing left behind"
    finally:
        app.close()


def main():
    def extra(p):
        p.add_argument("--failpoints-bin-dir", default=os.environ.get("COMPURR_FAILPOINTS_BIN_DIR"),
                       help="folder with a compurr.exe built with --features compurr-core/failpoints")
        p.add_argument("--load", type=int, default=0,
                       help="busy processes to keep running during cancel and cancel-typed")

    args = lib.arguments(__doc__.split("\n")[0], extra)
    cases = lib.Cases("failures", args.only)
    with lib.GuiLock(), lib.Work(args, "fail") as work:
        for name, fn in (("cancel", cancel), ("cancel-typed", cancel_typed), ("pause", pause),
                         ("kill-compress", kill_compress), ("kill-extract", kill_extract),
                         ("budget", budget), ("low-budget", low_budget), ("over-limit", over_limit),
                         ("unwritable", unwritable), ("locked", locked), ("second", second)):
            cases.run(name, lambda fn=fn: fn(args, work))
        if args.failpoints_bin_dir:
            cases.run("disk-full", lambda: disk_full(args, work))
        else:
            cases.skip("disk-full", "no --failpoints-bin-dir: the engine's failpoints are a "
                                    "compile-time feature, not an environment variable")
    return cases.finish()


if __name__ == "__main__":
    sys.exit(main())
