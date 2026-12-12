"""The test-hook path of bench.py idle and startup, driven against fake_app.py (a stand-in window that
answers the Compurr.Test message), and the result fields of CONTRACTS.md 13.1.

python -B -m unittest discover bench
"""

import argparse
import contextlib
import ctypes
import hashlib
import io
import json
import os
import sys
import tempfile
import threading
import time
import unittest
import winreg

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)

import bench  # noqa: E402
import winproc  # noqa: E402

FAKE = os.path.join(HERE, "fake_app.py")
IDLE_KEYS = {"app", "version", "state", "settle_s", "sample_s", "processes", "valid", "attempts",
             "redraws_during_sample", "timer_arms_during_sample", "timer_armed", "private_working_set_bytes",
             "private_bytes", "working_set_bytes", "cpu_seconds", "cpu_ms_per_minute", "cpu_cycles", "io_write_bytes",
             "gpu_util_percent_mean", "gpu_util_percent_max", "gpu_dedicated_bytes", "dwm_gpu_util_percent_delta",
             "threads", "handles", "gpu_modules_loaded", "network_imports"}
ROW_KEYS = {"tool", "preset", "variant", "threads", "corpus", "argv", "status", "note", "roundtrip", "original_bytes",
            "compressed_bytes", "ratio", "compress", "decompress"}
SIDE_KEYS = {"wall_s", "wall_s_median", "spread", "noisy", "quiet", "reps", "busy_before", "busy_during", "cpu_s",
             "cpu_s_median", "cpu_user_s", "cpu_kernel_s", "cpu_cycles", "peak_working_set_bytes", "peak_commit_bytes",
             "processes"}
AFTER_USE_KEYS = {"job_finished", "worker_gone_s", "worker_processes_after_job", "private_bytes_5s_after_job"}
EXTRA_KEYS = {"busy": {"busy_span_s"}, "after_use": AFTER_USE_KEYS}


def quiet(fn, *a):
    with contextlib.redirect_stdout(io.StringIO()):
        return fn(*a)


def namespace_exists(name):
    try:
        winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test\\" + name).Close()
        return True
    except OSError:
        return os.path.exists(os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", name))


class HookTest(unittest.TestCase):
    def setUp(self):  # the busy and after_use probes copy their input into <cache>\work: never the real cache
        self.tmp = tempfile.TemporaryDirectory()
        self.old = os.environ.get("COMPURR_BENCH_CACHE")
        os.environ["COMPURR_BENCH_CACHE"] = self.tmp.name

    def tearDown(self):
        if self.old is None:
            del os.environ["COMPURR_BENCH_CACHE"]
        else:
            os.environ["COMPURR_BENCH_CACHE"] = self.old
        self.tmp.cleanup()

    def test_counters_through_the_registered_message(self):
        name = bench.test_name()
        bench.prepare_settings(name, 0)
        sp = winproc.Spawned([sys.executable, "-I", "-B", FAKE], env=winproc.env_with(COMPURR_TEST=name))
        try:
            hwnd = bench.wait_owner(name, sp)
            self.assertTrue(hwnd, "owner window CompurrMainTest_<name> not found")
            self.assertEqual(winproc.window_pid(hwnd), sp.pid)
            self.assertEqual(winproc.query(hwnd, "visible"), 0)  # Pinned = 0 was read from the test key
            self.assertGreater(winproc.query(hwnd, "us_to_visible"), 0)
            self.assertEqual(bench.counters(hwnd), [1, 0, 0])
            self.assertEqual(winproc.query(hwnd, "jobs"), 0)
            winproc.send_paths(hwnd, [FAKE])
            self.assertEqual(winproc.query(hwnd, "jobs"), 1)
        finally:
            bench.close_app(sp, hwnd)
            bench.clean_test_namespace(name)
        self.assertFalse(winproc.pid_exists(sp.pid))
        self.assertFalse(namespace_exists(name))

    def test_close_app_waits_for_a_worker_the_app_ends(self):
        # the app's own job kills its worker as the app exits, so the harness's job has counted the worker out before
        # Spawned.close() looks; close_app must still return only after the worker, which holds the app's files, is gone
        name = bench.test_name()
        bench.prepare_settings(name, 1)
        self.addCleanup(bench.clean_test_namespace, name)
        sp = winproc.Spawned([sys.executable, "-I", "-B", FAKE], env=winproc.env_with(COMPURR_TEST=name, FAKE_WORKER=1))
        hwnd = None
        try:
            hwnd = bench.wait_owner(name, sp)
            self.assertTrue(hwnd, "owner window CompurrMainTest_<name> not found")
            end = time.monotonic() + 30
            while len(sp.job.pids()) < 2 and time.monotonic() < end:
                time.sleep(0.05)
            pids = sp.job.pids()
            self.assertGreaterEqual(len(pids), 2, "the stand-in's worker never started")
            time.sleep(1)  # time to fill its memory
        finally:
            bench.close_app(sp, hwnd)
        self.assertEqual([p for p in pids if winproc.pid_exists(p)], [])

    def test_probe_record_and_wake_rejection(self):
        rec = quiet(bench.probe, FAKE, "asleep", 1, 2, None)
        # cmd_idle adds attempts and turns the dwm mean into the delta against its baseline
        self.assertEqual(set(rec), IDLE_KEYS - {"attempts", "dwm_gpu_util_percent_delta"} | {"dwm_gpu_util_percent_mean"})
        self.assertTrue(rec["valid"])
        self.assertEqual((rec["redraws_during_sample"], rec["timer_arms_during_sample"], rec["timer_armed"]), (0, 0, 0))
        self.assertGreater(rec["private_bytes"], 0)
        self.assertGreater(rec["private_working_set_bytes"], 0)
        self.assertEqual(rec["gpu_modules_loaded"], [])
        os.environ["FAKE_WAKES"] = "1"
        try:
            rec = quiet(bench.probe, FAKE, "asleep", 1, 2, None)
        finally:
            del os.environ["FAKE_WAKES"]
        self.assertFalse(rec["valid"])
        self.assertGreater(rec["redraws_during_sample"], 0)
        self.assertEqual(rec["timer_armed"], 1)

    def test_busy_sample_ends_with_the_job(self):
        # the stand-in's pretend job lasts 5 s and FAKE_WAKES redraws twice a second for as long as it lives:
        # a 12 s sample must stop when the job does and count only the redraws up to there
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "input.txt")
            with open(path, "w") as f:
                f.write("x" * 1000)
            os.environ["FAKE_WAKES"] = "1"
            try:
                rec = quiet(bench.probe, FAKE, "busy", 1, 12, path)
            finally:
                del os.environ["FAKE_WAKES"]
        self.assertTrue(3.0 <= rec["busy_span_s"] <= 5.5, rec["busy_span_s"])
        self.assertEqual(rec["sample_s"], rec["busy_span_s"])
        self.assertTrue(4 <= rec["redraws_during_sample"] <= 12, rec["redraws_during_sample"])  # 24 over 12 s
        self.assertFalse(rec["valid"])  # shorter than BUSY_MIN_SPAN_S: its gates read not_measured

    def test_idle_and_startup_commands_write_every_field(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = os.path.join(tmp, "run.json")
            busy = os.path.join(tmp, "input.txt")
            with open(busy, "w") as f:
                f.write("x" * 1000)
            args = ["--app", FAKE, "--results", results]
            least, bench.BUSY_MIN_SPAN_S = bench.BUSY_MIN_SPAN_S, 2  # the stand-in's job lasts 5 s
            try:
                code = quiet(bench.main, ["idle"] + args + ["--settle", "1", "--sample", "2", "--dwm-baseline", "1",
                                                           "--busy-input", busy])
            finally:
                bench.BUSY_MIN_SPAN_S = least
            self.assertEqual(code, 0)
            code = quiet(bench.main, ["startup"] + args + ["--runs", "3", "--gate", "0.5"])
            self.assertEqual(code, 0)
            with open(results, encoding="utf-8") as f:
                doc = json.load(f)
        self.assertEqual([r["state"] for r in doc["idle"]], ["asleep", "tray", "busy", "after_use"])
        for r in doc["idle"]:
            self.assertEqual(set(r), IDLE_KEYS | EXTRA_KEYS.get(r["state"], set()), r["state"])
            self.assertTrue(r["valid"], r["state"])
        self.assertGreaterEqual(doc["idle"][2]["busy_span_s"], 2.0)  # the job outlasted the 2 s sample
        used = doc["idle"][3]  # the stand-in's pretend job ends by itself and starts no worker process
        self.assertEqual((used["job_finished"], used["worker_processes_after_job"]), (True, 0))
        self.assertLess(used["worker_gone_s"], 1.0)
        self.assertGreater(used["private_bytes_5s_after_job"], 0)
        st = doc["startup"][0]
        self.assertTrue({"app", "runs", "ms_to_visible_median", "noisy"} <= set(st))
        self.assertEqual(st["quiet_threshold"], bench.QUIET["threshold"])
        self.assertEqual(st["runs"], 3)
        self.assertGreater(st["ms_to_visible_median"], 0)
        self.assertEqual(set(doc["machine"]), {"cpu", "cores", "threads", "ram_bytes", "os", "disk"})
        self.assertEqual(doc["harness"]["priority_class"], "normal")  # the file the idle probe started
        self.assertNotIn(os.environ["USERPROFILE"].lower(), json.dumps(doc).lower())

    def test_only_the_busy_probe_pins_full_motion(self):
        name = bench.test_name()
        self.addCleanup(bench.clean_test_namespace, name)
        bench.prepare_settings(name, 1, 1)
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test\\" + name) as k:
            self.assertEqual(winreg.QueryValueEx(k, "Motion")[0], 1)
        seen = []
        real = bench.prepare_settings
        bench.prepare_settings = lambda name, pinned, motion=0: seen.append(motion) or real(name, pinned, motion)
        try:
            with tempfile.TemporaryDirectory() as tmp:
                path = os.path.join(tmp, "input.txt")
                with open(path, "w") as f:
                    f.write("x" * 1000)
                quiet(bench.probe, FAKE, "asleep", 1, 1, None)
                quiet(bench.probe, FAKE, "busy", 1, 1, path)
        finally:
            bench.prepare_settings = real
        self.assertEqual(seen, [0, 1])

    def test_startup_waits_with_the_given_threshold(self):
        seen = []
        real = winproc.quiet_gate
        winproc.quiet_gate = lambda threshold, hold_s, timeout_s: seen.append(threshold) or {
            "quiet": True, "waited_s": 0.0, "last_busy": 0.0}
        try:
            with tempfile.TemporaryDirectory() as tmp:
                results = os.path.join(tmp, "run.json")
                code = quiet(bench.main, ["startup", "--app", FAKE, "--results", results, "--runs", "2", "--gate", "5",
                                          "--quiet-threshold", "0.125"])
                with open(results, encoding="utf-8") as f:
                    st = json.load(f)["startup"][0]
        finally:
            winproc.quiet_gate = real
        self.assertEqual((code, seen), (0, [0.125, 0.125]))
        self.assertEqual((st["quiet_threshold"], st["noisy"], st["runs"]), (0.125, False, 2))

    def test_idle_fails_only_when_a_state_got_no_sample(self):
        def probe(app, state, *rest):
            if state == "busy":
                raise OSError("the input could not be copied")
            return {"state": state, "valid": False, "redraws_during_sample": 2, "timer_arms_during_sample": 0,
                    "timer_armed": 0, "dwm_gpu_util_percent_mean": 0.0}
        results = os.path.join(self.tmp.name, "run.json")
        args = ["idle", "--app", FAKE, "--results", results, "--dwm-baseline", "0", "--state"]
        real, bench.probe = bench.probe, probe
        try:
            self.assertEqual(quiet(bench.main, args + ["asleep"]), 0)  # an invalid sample is still a sample
            self.assertEqual(quiet(bench.main, args + ["asleep", "busy"]), 1)
        finally:
            bench.probe = real
        with open(results, encoding="utf-8") as f:
            idle = json.load(f)["idle"]
        self.assertEqual([(r["state"], r["valid"], r["attempts"]) for r in idle], [("asleep", False, 3),
                                                                                  ("busy", False, 3)])
        self.assertIn("could not be copied", idle[1]["note"])  # the failed state's record is stored all the same

    def probe_holding_a_file(self, release_after_s):
        """A busy probe whose test namespace holds a file that this process keeps open, as a killed worker that is
        still exiting does: Python's open() grants no delete sharing, so deleting the folder fails with WinError 32
        until the file is closed, `release_after_s` after the probe began its clean-up (never with None)."""
        name = bench.test_name()
        held = os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", name, "pending", "1234-0123abcd.txt")
        os.makedirs(os.path.dirname(held))
        f = open(held, "w")
        self.addCleanup(bench.clean_test_namespace, name)
        self.addCleanup(f.close)
        busy = os.path.join(self.tmp.name, "input.txt")
        with open(busy, "w") as b:
            b.write("x" * 1000)
        real_name, real_close = bench.test_name, bench.close_app
        timers = []

        def close_app(sp, hwnd):  # the probe's clean-up begins with closing the app
            real_close(sp, hwnd)
            if release_after_s is not None:
                timers.append(threading.Timer(release_after_s, f.close))
                timers[-1].start()
        bench.test_name, bench.close_app = (lambda: name), close_app
        out = io.StringIO()
        try:
            with contextlib.redirect_stdout(out):
                rec = bench.probe(FAKE, "busy", 1, 2, busy)
        finally:
            bench.test_name, bench.close_app = real_name, real_close
            for t in timers:
                t.join()
        return rec, out.getvalue(), name

    def test_a_file_held_past_the_app_costs_no_sample(self):
        rec, out, name = self.probe_holding_a_file(2.0)
        self.assertGreater(rec["busy_span_s"], 0)  # the sample is kept, valid or not
        self.assertFalse(namespace_exists(name))  # the clean-up waited for the file to be let go
        self.assertFalse(os.path.exists(os.path.join(self.tmp.name, "work", "idle-" + name)))
        self.assertNotIn("left behind", out)

    def test_a_file_never_let_go_is_logged_and_the_rest_cleaned(self):
        least, bench.CLEAN_RETRY_S = bench.CLEAN_RETRY_S, 1
        try:
            rec, out, name = self.probe_holding_a_file(None)
        finally:
            bench.CLEAN_RETRY_S = least
        self.assertGreater(rec["busy_span_s"], 0)
        self.assertFalse(os.path.exists(os.path.join(self.tmp.name, "work", "idle-" + name)))
        self.assertIn("left behind", out)
        self.assertIn(name, out)
        self.assertTrue(os.path.exists(os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", name)))
        self.doCleanups()  # closes the file, then removes what the probe could not
        self.assertFalse(namespace_exists(name))


class ResultsSchemaTest(unittest.TestCase):
    def test_summarised_row_has_the_contract_fields(self):
        tools = bench.manifest("tools.toml")["tool"]
        spec = bench.Spec("compurr", tools["compurr"], "balanced", "verify", "default")
        m = {"wall_s": 2.0, "cpu_user_s": 1.0, "cpu_kernel_s": 0.1, "cpu_cycles": 5, "peak_working_set_bytes": 10,
             "peak_commit_bytes": 20, "processes": 2}
        reps = [{"argv": ["x"], "status": "ok", "note": "", "compress": dict(m, wall_s=w), "decompress": dict(m),
                 "compress_quiet": True, "decompress_quiet": True, "compressed_bytes": 50, "roundtrip": "ok",
                 "roundtrip_note": "", "summary": {"routes": [{"route": "jpeg", "files": 1, "bytes_in": 100,
                                                                "bytes_out": 50}], "fallbacks": 1,
                                                    "peak_commit_bytes": 18},
                 "x_summary": {"op": "x", "peak_commit_bytes": 9}}
                for w in (2.0, 2.1, 2.5)]
        row = bench.summarise(spec, "silesia", {"bytes": 100}, reps)
        self.assertEqual(set(row), ROW_KEYS | {"routes", "fallbacks", "purr_peak_commit_bytes", "compress_busy_during",
                                               "decompress_busy_during"})
        self.assertEqual(set(row["compress"]), SIDE_KEYS)
        self.assertEqual(row["compress"]["reps"], 3)
        self.assertEqual(row["compress"]["wall_s_median"], 2.1)
        self.assertTrue(row["compress"]["noisy"])  # spread 23.8% > 10%
        self.assertFalse(row["decompress"]["noisy"])
        # CPU seconds are the sum of user and kernel time, kept for every repetition
        self.assertEqual((row["compress"]["cpu_s"], row["compress"]["cpu_s_median"]), ([1.1, 1.1, 1.1], 1.1))
        self.assertEqual((row["compress"]["quiet"], row["compress"]["busy_before"]), (True, None))
        reps[2]["decompress_quiet"], reps[2]["decompress_busy"] = False, 0.57
        busy = bench.summarise(spec, "silesia", {"bytes": 100}, reps)["decompress"]
        self.assertEqual((busy["noisy"], busy["quiet"], busy["busy_before"], busy["cpu_s_median"]), (True, False, 0.57, 1.1))
        reps[2]["decompress_quiet"] = True
        self.assertEqual(row["compress"]["busy_during"], None)  # a repetition from before the field existed
        for r, during in zip(reps, (0.02, 0.31, 0.1)):
            r["compress_busy_during"] = during
        both = bench.summarise(spec, "silesia", {"bytes": 100}, reps)
        self.assertEqual(both["compress"]["busy_during"], 0.31)  # the largest; the row keeps every repetition's
        self.assertEqual(both["compress_busy_during"], [0.02, 0.31, 0.1])
        self.assertEqual((row["ratio"], row["fallbacks"]), (0.5, 1))
        self.assertEqual(row["purr_peak_commit_bytes"], {"compress": 18, "decompress": 9})
        one = bench.summarise(spec, "silesia", {"bytes": 100}, reps[:1])
        self.assertTrue(one["compress"]["noisy"] and one["decompress"]["noisy"])  # one repetition is never clean
        reps[1]["roundtrip"], reps[1]["roundtrip_note"] = "failed", "content differs: a"
        row = bench.summarise(spec, "silesia", {"bytes": 100}, reps)
        self.assertEqual((row["status"], row["roundtrip"], row["note"]), ("failed", "failed", "content differs: a"))

    def test_machine_block_counts_logical_processors(self):
        m = bench.machine_info()
        self.assertEqual(set(m), {"cpu", "cores", "threads", "ram_bytes", "os", "disk"})
        self.assertEqual(m["threads"], os.cpu_count())  # 8 on the project machine, whatever the CPU's name suggests
        self.assertGreaterEqual(m["threads"], m["cores"])

    def test_compare_trees_is_bit_exact(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = os.path.join(tmp, "a"), os.path.join(tmp, "b")
            for root in (a, b):
                os.makedirs(os.path.join(root, "sub"))
                with open(os.path.join(root, "sub", "f.bin"), "wb") as f:
                    f.write(b"\0" * 100)
            src = bench.tree_hashes(a)
            self.assertEqual(bench.compare_trees(*src, b), (True, ""))
            with open(os.path.join(b, "sub", "f.bin"), "r+b") as f:
                f.write(b"\1")
            self.assertEqual(bench.compare_trees(*src, b)[0], False)
            os.remove(os.path.join(b, "sub", "f.bin"))
            self.assertIn("missing 1", bench.compare_trees(*src, b)[1])

    def test_compare_trees_wants_empty_folders(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = os.path.join(tmp, "a"), os.path.join(tmp, "b")
            for root in (a, b):
                os.makedirs(os.path.join(root, "full"))
                with open(os.path.join(root, "full", "f.txt"), "w") as f:
                    f.write("x")
            os.makedirs(os.path.join(a, "empty", "deeper"))
            src = bench.tree_hashes(a)
            self.assertEqual(src[2], [os.path.join("empty", "deeper")])
            ok, note = bench.compare_trees(*src, b)
            self.assertFalse(ok)
            self.assertIn("empty folder", note)
            os.makedirs(os.path.join(b, "empty", "deeper"))
            self.assertEqual(bench.compare_trees(*src, b), (True, ""))

    def test_unstartable_tool_is_a_failed_row(self):
        with tempfile.TemporaryDirectory() as tmp:
            old = os.environ.get("COMPURR_BENCH_CACHE")
            os.environ["COMPURR_BENCH_CACHE"] = tmp
            try:
                os.makedirs(os.path.join(tmp, "corpora", "tiny"))
                with open(os.path.join(tmp, "corpora", "tiny", "a.txt"), "w") as f:
                    f.write("abc")
                tools = bench.manifest("tools.toml")["tool"]
                spec = bench.Spec("7zip", tools["7zip"], "mx9", "", "default")
                hashes = bench.tree_hashes(os.path.join(tmp, "corpora", "tiny"))
                rec = bench.one_rep(spec, os.path.join(tmp, "missing", "7za.exe"), "tiny", 0, 30, hashes)
            finally:
                if old is None:
                    del os.environ["COMPURR_BENCH_CACHE"]
                else:
                    os.environ["COMPURR_BENCH_CACHE"] = old
        self.assertEqual(rec["status"], "failed")
        self.assertIn("could not start", rec["note"])

    def test_a_repetition_removes_what_a_killed_one_left(self):
        with tempfile.TemporaryDirectory() as tmp:
            old = os.environ.get("COMPURR_BENCH_CACHE")
            os.environ["COMPURR_BENCH_CACHE"] = tmp
            name = bench.test_name()
            try:
                os.makedirs(os.path.join(tmp, "corpora", "tiny"))
                os.makedirs(os.path.join(tmp, "work"))
                with open(os.path.join(tmp, "corpora", "tiny", "a.txt"), "w") as f:
                    f.write("abc")
                part = os.path.join(tmp, "work", "tiny-compurr-balanced-verify-default.purr.part-0123abcd")
                other = os.path.join(tmp, "work", "tiny-compurr-light-verify-default.purr.part-0123abcd")
                for p in (part, other):
                    with open(p, "w") as f:
                        f.write("left by a killed run")
                left = os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", name, "pending")
                os.makedirs(left)
                tools = bench.manifest("tools.toml")["tool"]
                spec = bench.Spec("compurr", tools["compurr"], "balanced", "verify", "default")
                hashes = bench.tree_hashes(os.path.join(tmp, "corpora", "tiny"))
                rec = bench.one_rep(spec, os.path.join(tmp, "missing", "purr.exe"), "tiny", 0, 30, hashes, name)
                self.assertEqual(rec["status"], "failed")  # there is no purr.exe here; the clean-up still ran
                self.assertFalse(os.path.exists(part))
                self.assertTrue(os.path.exists(other))  # another row's part file is not this row's to delete
                self.assertFalse(namespace_exists(name))
            finally:
                bench.clean_test_namespace(name)
                if old is None:
                    del os.environ["COMPURR_BENCH_CACHE"]
                else:
                    os.environ["COMPURR_BENCH_CACHE"] = old

    def test_fetch_keeps_a_copy_checked_against_the_mirror(self):
        with tempfile.TemporaryDirectory() as tmp:
            old = os.environ.get("COMPURR_BENCH_CACHE")
            os.environ["COMPURR_BENCH_CACHE"] = tmp
            try:
                os.makedirs(os.path.join(tmp, "downloads", "d"))
                with open(os.path.join(tmp, "downloads", "d", "c.zip"), "wb") as f:
                    f.write(b"mirror copy")
                sha = bench.sha256_file(os.path.join(tmp, "downloads", "d", "c.zip"))
                entry = {"url": "https://invalid.example/c.zip", "sha256": "0" * 64,
                         "mirror": "https://invalid.example/m.zip", "mirror_sha256": sha}
                path, why = bench.fetch_one("download", "d", entry)  # no network: the cached copy is kept
            finally:
                if old is None:
                    del os.environ["COMPURR_BENCH_CACHE"]
                else:
                    os.environ["COMPURR_BENCH_CACHE"] = old
        self.assertEqual((os.path.basename(path), why), ("c.zip", ""))

    def test_spawned_resumes_its_own_thread_quickly(self):
        sp = winproc.Spawned(["C:/Windows/System32/cmd.exe", "/c", "exit"])
        try:
            self.assertLess(sp.spawn_gap_s(), 0.05)
            self.assertTrue(sp.wait(10))
        finally:
            sp.close()
        with self.assertRaises(OSError):
            winproc.Spawned([os.path.join(HERE, "no-such-program.exe")])

    def test_spawned_close_returns_after_every_process_of_its_job(self):
        # the app's worker, killed with the job, can outlive the app: close() must wait for it as well. The child
        # holds 64 MiB, as a worker holds its buffers, which makes its exit slower than its parent's
        child = "b = bytearray(b'x') * (64 << 20); import time; time.sleep(120)"
        parent = "import subprocess, sys, time; subprocess.Popen([sys.executable, '-I', '-c', %r]); time.sleep(120)"
        sp = winproc.Spawned([sys.executable, "-I", "-c", parent % child])
        try:
            end = time.monotonic() + 30
            while len(sp.job.pids()) < 2 and time.monotonic() < end:
                time.sleep(0.05)
            pids = sp.job.pids()
            self.assertGreaterEqual(len(pids), 2, "the child never started")
            time.sleep(1)  # time to fill its memory
        finally:
            sp.close()
        self.assertEqual([p for p in pids if winproc.pid_exists(p)], [])


class PriorityClassTest(unittest.TestCase):
    """PLAN.md 21.9 D4: a measured process, and every process it starts, runs in the normal priority class,
    whatever the class of the shell that started the harness. A child inherits a below-normal or idle class
    unless its creator names one, and every agent shell on the project machine is below normal."""

    BELOW_NORMAL = 0x4000
    # The child writes its own class, then that of a worker it starts the way the app starts one, to argv[1].
    CHILD = ("import ctypes, subprocess, sys\n"
             "c = 'import ctypes; print(hex(ctypes.windll.kernel32.GetPriorityClass(ctypes.c_void_p(-1))))'\n"
             "own = hex(ctypes.windll.kernel32.GetPriorityClass(ctypes.c_void_p(-1)))\n"
             "worker = subprocess.run([sys.executable, '-I', '-c', c], capture_output=True, text=True).stdout\n"
             "open(sys.argv[1], 'w').write(own + ' ' + worker)\n")

    def setUp(self):
        me = ctypes.c_void_p(-1)  # GetCurrentProcess()
        self.addCleanup(winproc.k32.SetPriorityClass, me, winproc.k32.GetPriorityClass(me))
        self.assertTrue(winproc.k32.SetPriorityClass(me, self.BELOW_NORMAL))
        self.assertEqual(winproc.k32.GetPriorityClass(me), self.BELOW_NORMAL)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = os.path.join(tmp.name, "class.txt")
        self.argv = [sys.executable, "-I", "-B", "-c", self.CHILD, self.out]

    def classes(self, start):
        """What the child wrote, from up to 3 starts. Process Lasso's ProBalance, which runs on the project machine,
        lowers the class of a busy process for a while (3 of 60 starts of this child on a loaded machine) and then
        restores the class it found, never a higher one: a retry passes a start it caught, never a below-normal one."""
        for _ in range(3):
            start()
            with open(self.out, encoding="utf-8") as f:
                got = f.read().split()
            if got == ["0x20", "0x20"]:
                break
        return got

    def test_run_starts_the_tool_in_the_normal_class(self):
        def start():
            self.assertEqual(winproc.run(self.argv, timeout_s=60)["exit_code"], 0)
        self.assertEqual(self.classes(start), ["0x20", "0x20"])

    def test_spawned_starts_the_app_in_the_normal_class(self):
        def start():
            sp = winproc.Spawned(self.argv)
            try:
                self.assertTrue(sp.wait(60))
            finally:
                sp.close()
        self.assertEqual(self.classes(start), ["0x20", "0x20"])


class PhotoFetchTest(unittest.TestCase):
    """The CC0 photo fetch is polite: nothing checked is asked for twice, one request at a time, and a
    refused request waits for the server's Retry-After and gets one retry."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.saved = (os.environ.get("COMPURR_BENCH_CACHE"), bench.BENCH, bench.urllib.request.urlopen, bench.time.sleep)
        os.environ["COMPURR_BENCH_CACHE"] = os.path.join(self.tmp.name, "cache")
        bench.BENCH = self.tmp.name
        self.data = {"%03d.jpg" % i: bytes([i]) * (100 + i) for i in (1, 2, 3)}
        self.items = [{"file": n, "url": "https://files.example/" + n, "bytes": len(d),
                       "sha1": hashlib.sha1(d).hexdigest(), "sha256": ""} for n, d in self.data.items()]
        self.write_listing()
        self.asked, self.slept, self.refuse = [], [], {}
        bench.urllib.request.urlopen = self.urlopen
        bench.time.sleep = self.slept.append

    def tearDown(self):
        cache, bench.BENCH, bench.urllib.request.urlopen, bench.time.sleep = self.saved
        if cache is None:
            del os.environ["COMPURR_BENCH_CACHE"]
        else:
            os.environ["COMPURR_BENCH_CACHE"] = cache
        self.tmp.cleanup()

    def write_listing(self):
        with open(os.path.join(self.tmp.name, "photos-cc0.json"), "w", encoding="utf-8") as f:
            json.dump({"files": self.items}, f)

    def urlopen(self, req, timeout=None):
        name = req.full_url.rsplit("/", 1)[1]
        self.asked.append(name)
        self.assertEqual(req.get_header("User-agent"), "benchmark-fetch/1.0")  # nothing about the user or project
        if self.refuse.get(name, 0) > 0:
            self.refuse[name] -= 1
            raise bench.urllib.error.HTTPError(req.full_url, 429, "Too Many Requests", {"Retry-After": "600"}, None)
        return contextlib.closing(io.BytesIO(self.data[name]))

    def have(self):
        return sorted(os.listdir(os.path.join(self.tmp.name, "cache", "downloads", "photos")))

    def test_checked_files_are_kept_and_a_refusal_is_waited_out_once(self):
        os.makedirs(os.path.join(self.tmp.name, "cache", "downloads", "photos"))
        with open(os.path.join(self.tmp.name, "cache", "downloads", "photos", "001.jpg"), "wb") as f:
            f.write(self.data["001.jpg"])
        self.refuse = {"002.jpg": 1, "003.jpg": 2}
        state = {}
        self.assertFalse(quiet(bench.fetch_photos, state))
        # 001 was never asked for; 002 was refused, waited out and fetched; 003 was refused twice and given up
        self.assertEqual(self.asked, ["002.jpg", "002.jpg", "003.jpg", "003.jpg"])
        self.assertEqual(self.slept, [605, 10, 605])  # Retry-After plus 5 s, and the pause between requests
        self.assertEqual(self.have(), ["001.jpg", "002.jpg"])
        self.assertEqual((state["photos"]["have"], state["photos"]["ready"]), (2, False))
        self.assertIn("HTTP 429 (Retry-After 600)", state["photos"]["why"])

    def test_complete_set_needs_pinned_hashes_and_no_network(self):
        state = {}
        self.assertFalse(quiet(bench.fetch_photos, state))  # all three fetched, none pinned yet
        self.assertEqual((self.asked, self.have()), (list(self.data), list(self.data)))
        self.assertIn("no pinned sha256", state["photos"]["why"])
        for it in self.items:
            it["sha256"] = hashlib.sha256(self.data[it["file"]]).hexdigest()
        self.write_listing()
        self.asked.clear()
        self.assertTrue(quiet(bench.fetch_photos, state))
        self.assertEqual((self.asked, state["photos"]["ready"]), ([], True))
        self.items[0]["sha256"] = "0" * 64  # a file that no longer matches its pin is fetched again and refused
        self.write_listing()
        self.assertFalse(quiet(bench.fetch_photos, state))
        self.assertEqual(self.asked, ["001.jpg"])


class BackgroundBusyTest(unittest.TestCase):
    """busy_during: what everything outside the measured job used of the machine while the job ran."""

    def test_arithmetic(self):
        # GetSystemTimes deltas in 100 ns units: idle, kernel (idle included), user. 8e7 units in all, 6e7
        # idle, so 2e7 busy, of which the job had 1e7: the rest kept 1/8 of the machine busy
        before, after = (0, 0, 0), (6e7, 7e7, 1e7)
        self.assertAlmostEqual(winproc.background_busy(before, after, 1e7), 0.125)
        self.assertEqual(winproc.background_busy(before, after, 3e7), 0.0)  # tick rounding never goes below 0
        self.assertEqual(winproc.background_busy(before, before, 0), 0.0)

    def test_run_reports_it(self):
        m = winproc.run([sys.executable, "-I", "-B", "-c", "pass"])
        self.assertEqual(m["exit_code"], 0)
        self.assertTrue(0.0 <= m["busy_during"] <= 1.0, m["busy_during"])


def fake_rec(wall=0.5, hold=True, busy=0.01, gate=5, threshold=0.125):
    """One repetition as one_rep returns it, its quiet fields set by the harness's own rule."""
    m = {"wall_s": wall, "cpu_user_s": 0.1, "cpu_kernel_s": 0.0, "cpu_cycles": 1, "peak_working_set_bytes": 1,
         "peak_commit_bytes": 1, "processes": 1}
    rec = {"argv": ["x"], "status": "ok", "note": "", "compressed_bytes": 10, "roundtrip": "ok", "roundtrip_note": ""}
    for side in bench.SIDES:
        rec[side] = dict(m)
        bench.gate_fields(rec, side, {"quiet": hold, "waited_s": 0.0, "last_busy": busy}, busy, gate, threshold)
    return rec


class QuietRuleTest(unittest.TestCase):
    """CONTRACTS.md 13.1: quiet only with a hold before the step and busy_during at or under 1 / logical processors."""

    def test_defaults(self):
        n = bench.logical_processors()
        self.assertEqual(n, os.cpu_count())  # 8 on the project machine
        self.assertEqual(bench.QUIET, {"threshold": 1 / n, "hold_s": 1, "wait_s": 60})

    def test_verdict(self):
        t = 1 / 8
        self.assertTrue(bench.quiet_verdict(True, 0.125, t))  # at the threshold is quiet
        self.assertFalse(bench.quiet_verdict(True, 0.126, t))  # busy while the step ran
        self.assertFalse(bench.quiet_verdict(False, 0.0, t))  # no hold before the step
        self.assertFalse(bench.quiet_verdict(True, None, t))  # nothing says what the machine did meanwhile

    def test_the_hold_from_injected_cpu_readings(self):
        real = winproc.total_cpu_busy
        self.addCleanup(setattr, winproc, "total_cpu_busy", real)
        readings = iter([0.5, 0.2, 0.125])
        winproc.total_cpu_busy = lambda step_s: next(readings)
        g = winproc.quiet_gate(1 / 8, 1, 60)
        self.assertEqual((g["quiet"], g["last_busy"]), (True, 0.125))  # one 1 s reading at the threshold is the hold
        readings = iter([0.126])
        g = winproc.quiet_gate(1 / 8, 1, 0)
        self.assertEqual((g["quiet"], g["last_busy"]), (False, 0.126))
        readings = iter([0.1, 0.3, 0.1, 0.1, 0.9])
        self.assertTrue(winproc.quiet_gate(1 / 8, 2, 60)["quiet"])  # a 2 s hold needs two calm readings in a row
        self.assertEqual(next(readings), 0.9)

    def test_one_rep_verdict_from_injected_readings(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        old = os.environ.get("COMPURR_BENCH_CACHE")
        os.environ["COMPURR_BENCH_CACHE"] = tmp.name
        self.addCleanup(lambda: os.environ.pop("COMPURR_BENCH_CACHE") if old is None
                        else os.environ.__setitem__("COMPURR_BENCH_CACHE", old))
        os.makedirs(os.path.join(tmp.name, "corpora", "tiny"))
        with open(os.path.join(tmp.name, "corpora", "tiny", "a.txt"), "w") as f:
            f.write("abc" * 100)
        hashes = bench.tree_hashes(os.path.join(tmp.name, "corpora", "tiny"))
        spec = bench.Spec("wintar", bench.manifest("tools.toml")["tool"]["wintar"], "zip", "", "default")
        gate, busy = winproc.quiet_gate, winproc.background_busy
        self.addCleanup(setattr, winproc, "quiet_gate", gate)
        self.addCleanup(setattr, winproc, "background_busy", busy)
        for hold, during, wait, quiet_, missed in ((True, 0.1, 5, True, False), (True, 0.2, 5, False, False),
                                                    (False, 0.0, 5, False, True), (False, 0.0, 0, False, False)):
            winproc.quiet_gate = lambda threshold, hold_s, timeout_s, h=hold: {
                "quiet": h, "waited_s": 0.0, "last_busy": 0.05 if h else 0.4}
            winproc.background_busy = lambda before, after, job_cpu, d=during: d
            rec = bench.one_rep(spec, bench.WINTAR, "tiny", wait, 30, hashes, None, 1 / 8)
            self.assertEqual((rec["status"], rec["roundtrip"]), ("ok", "ok"))
            for side in bench.SIDES:
                self.assertEqual((rec[side + "_hold"], rec[side + "_busy_during"], rec[side + "_quiet"],
                                  rec[side + "_missed"]), (hold and bool(wait), during, quiet_, missed), (side, hold, during))


class ReleaseSetTest(unittest.TestCase):
    """CONTRACTS.md 13.1, the release set: which rows run and how many repetitions each gets."""

    def setUp(self):
        self.tools = bench.manifest("tools.toml")
        self.ready = {tid: "x" for tid, t in self.tools["tool"].items() if t.get("role") != "helper"}
        self.specs = bench.build_specs(self.tools, self.ready, argparse.Namespace(
            tool=None, preset=None, variant=None, threads=["default", "t1"]))

    def test_composition(self):
        t1 = [(s.tid, s.preset, s.variant) for s in self.specs if s.threads == "t1"]
        self.assertEqual([x for x in t1 if x[0] == "compurr"], [("compurr", "balanced", "verify"),
                                                                ("compurr", "light", "verify")])  # no ablation at t1
        self.assertIn(("compurr", "balanced", "noverify"), [(s.tid, s.preset, s.variant) for s in self.specs])
        self.assertEqual((len(self.specs), len(t1)), (34, 14))  # 20 default-thread settings and 14 one-thread ones

    def test_planned_reps_and_the_30_s_rule(self):
        for s in self.specs:
            key = bench.rep_key("silesia", s)
            always = s.tid == "compurr" and s.variant == "verify"
            self.assertEqual(bench.planned_reps(s, key, 3, []), 1 if s.threads == "t1" else 3, s.slug())
            # every row had a long first repetition: only Compurr verify at default threads keeps its 3
            self.assertEqual(bench.planned_reps(s, key, 3, [key]), 3 if always and s.threads == "default" else 1,
                             s.slug())
            long_rec, short_rec = fake_rec(wall=bench.LONG_STEP_S), fake_rec(wall=bench.LONG_STEP_S - 0.1)
            self.assertEqual(bench.long_first_rep(s, long_rec), s.threads == "default" and not always, s.slug())
            self.assertFalse(bench.long_first_rep(s, short_rec))

    def test_printed_plan(self):
        with tempfile.TemporaryDirectory() as tmp:
            old, real = os.environ.get("COMPURR_BENCH_CACHE"), bench.ready_tools
            os.environ["COMPURR_BENCH_CACHE"] = tmp
            bench.ready_tools = lambda args: (self.tools, self.ready, [])
            out = io.StringIO()
            try:
                with contextlib.redirect_stdout(out):
                    code = bench.main(["run", "--release-set", "--dry-run"])
            finally:
                bench.ready_tools = real
                if old is None:
                    del os.environ["COMPURR_BENCH_CACHE"]
                else:
                    os.environ["COMPURR_BENCH_CACHE"] = old
            self.assertEqual(os.listdir(tmp), [])  # nothing was measured or written
        text = out.getvalue()
        self.assertEqual(code, 0)
        self.assertIn("16 corpora x 34 tool settings = 544 rows, 1,088 timings (compress and extract of each row); "
                      "2,368 timed steps at most, 1,216 at least", text)
        self.assertIn("recorded as the release set: yes", text)
        self.assertRegex(text, r"silesia +compurr-balanced-verify-default +3\n")
        self.assertRegex(text, r"silesia +compurr-balanced-verify-t1 +1\n")
        self.assertRegex(text, r"silesia +7zip-mx9-default +3, or 1 when a step of its first takes 30 s or more\n")
        self.assertNotIn("compurr-balanced-noverify-t1", text)


class NoisyRuleTest(unittest.TestCase):
    """CONTRACTS.md 13.1: when a timing planned with 3 or with 1 repetition is noisy."""

    spec = bench.Spec("7zip", {"kind": "archive", "title": "7-Zip"}, "mx9", "", "default")

    def side(self, walls, planned, quiet=(), quick=False):
        reps = [fake_rec(wall=w) for w in walls]
        for i in quiet:  # these repetitions were not quiet
            reps[i].update(compress_quiet=False, compress_busy_during=0.4)
        return bench.summarise(self.spec, "silesia", {"bytes": 100}, reps, planned, quick)["compress"]

    def test_planned_three(self):
        t = self.side([1.0, 1.0, 1.05], 3)
        self.assertEqual((t["noisy"], t["quiet"], t["reps"]), (False, True, 3))
        self.assertTrue(self.side([1.0, 1.0, 1.2], 3)["noisy"])  # spread 20% > 10%
        self.assertTrue(self.side([1.0, 1.0, 1.0], 3, quiet=[1])["noisy"])  # a repetition was not quiet
        self.assertTrue(self.side([1.0, 1.0], 3)["noisy"])  # fewer than 3 ran

    def test_planned_one(self):
        t = self.side([40.0], 1)
        self.assertEqual((t["noisy"], t["quiet"], t["reps"], t["wall_s"]), (False, True, 1, [40.0]))
        t = self.side([40.0], 1, quiet=[0])
        self.assertEqual((t["noisy"], t["quiet"], t["busy_during"]), (True, False, 0.4))

    def test_quick_is_always_noisy(self):
        self.assertTrue(self.side([1.0], 1, quick=True)["noisy"])
        self.assertTrue(self.side([1.0, 1.0, 1.0], 3, quick=True)["noisy"])


class ResumeTest(unittest.TestCase):
    """bench.py run writes its results after every row and resumes an interrupted run."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.old = os.environ.get("COMPURR_BENCH_CACHE")
        os.environ["COMPURR_BENCH_CACHE"] = self.tmp.name
        for cid in ("canterbury", "enwik8", "silesia"):  # tiny stand-ins under real corpus ids
            os.makedirs(os.path.join(self.tmp.name, "corpora", cid))
            with open(os.path.join(self.tmp.name, "corpora", cid, "a.txt"), "w") as f:
                f.write(cid * 500)
        self.argv = ["run", "--quick", "--gate", "0", "--tool", "wintar", "--corpus", "canterbury", "enwik8", "silesia"]
        self.real = bench.one_rep
        self.calls = []

    def tearDown(self):
        bench.one_rep = self.real
        if self.old is None:
            del os.environ["COMPURR_BENCH_CACHE"]
        else:
            os.environ["COMPURR_BENCH_CACHE"] = self.old
        self.tmp.cleanup()

    def run_until(self, stop_at=None, extra=()):
        def one_rep(spec, exe, cid, *rest):
            if cid == stop_at:
                raise KeyboardInterrupt
            self.calls.append(cid)
            return self.real(spec, exe, cid, *rest)
        bench.one_rep = one_rep
        code = quiet(bench.main, self.argv + list(extra))
        with open(os.path.join(self.tmp.name, "runs", "latest.json"), encoding="utf-8") as f:
            return code, json.load(f)

    def states(self):
        return [n for n in os.listdir(os.path.join(self.tmp.name, "runs")) if n.endswith(".state.json")]

    def fake_run(self, argv, plan):
        """bench.py run with a stand-in for one_rep: plan(call number, slug) gives (wall seconds, quiet hold)."""
        def one_rep(spec, exe, cid, gate, timeout_s, hashes, name=None, threshold=None):
            wall, hold = plan(len(self.calls), spec.slug())
            self.calls.append((cid, spec.slug()))
            return fake_rec(wall, hold, gate=gate, threshold=threshold)
        bench.one_rep = one_rep
        code = quiet(bench.main, argv)
        with open(os.path.join(self.tmp.name, "runs", "latest.json"), encoding="utf-8") as f:
            return code, json.load(f)

    def test_planned_reps_in_a_run(self):
        tools = bench.manifest("tools.toml")
        real = bench.ready_tools, bench.tool_versions
        bench.ready_tools = lambda args: (tools, {"compurr": sys.executable, "7zip": sys.executable}, [])
        bench.tool_versions = lambda tools, ready, args: {}
        self.addCleanup(setattr, bench, "ready_tools", real[0])
        self.addCleanup(setattr, bench, "tool_versions", real[1])
        long = {"compurr-balanced-verify-default", "compurr-balanced-noverify-default", "7zip-mx9-default"}
        code, doc = self.fake_run(["run", "--gate", "5", "--tool", "compurr", "7zip", "--preset", "balanced", "mx9",
                                   "--variant", "verify", "noverify", "--threads", "default", "t1",
                                   "--corpus", "canterbury"], lambda n, slug: (40.0 if slug in long else 0.5, True))
        self.assertEqual(code, 0)
        runs = {}
        for _, slug in self.calls:
            runs[slug] = runs.get(slug, 0) + 1
        self.assertEqual(runs, {"compurr-balanced-verify-default": 3, "compurr-balanced-verify-t1": 1,
                                "compurr-balanced-noverify-default": 1, "7zip-mx9-default": 1, "7zip-mx9-t1": 1})
        for r in doc["results"]:
            slug = "-".join(x for x in (r["tool"], r["preset"], r["variant"], r["threads"]) if x)
            for side in bench.SIDES:
                self.assertEqual((r[side]["reps"], len(r[side]["wall_s"]), r[side]["noisy"]),
                                 (runs[slug], runs[slug], False), slug)
        self.assertEqual((doc["harness"]["complete"], doc["harness"]["rows_finished"], doc["harness"]["missed_windows"],
                          doc["harness"]["release_set"]), (True, 5, 0, False))

    def test_a_missed_window_is_measured_once_more_at_the_end(self):
        argv = ["run", "--reps", "1", "--gate", "5", "--tool", "wintar", "--corpus", "canterbury", "enwik8", "silesia"]
        code, doc = self.fake_run(argv, lambda n, slug: (0.5, n != 0))  # the first timing finds no quiet hold
        self.assertEqual(code, 0)
        self.assertEqual([c for c, _ in self.calls], ["canterbury", "enwik8", "silesia", "canterbury"])
        self.assertEqual(doc["harness"]["missed_windows"], 0)  # the second measurement had its hold
        for r in doc["results"]:
            self.assertTrue(r["compress"]["quiet"] and r["decompress"]["quiet"] and not r["compress"]["noisy"])
        self.calls.clear()
        code, doc = self.fake_run(argv, lambda n, slug: (0.5, n not in (0, 3)))  # missed again: measured once more only
        self.assertEqual((code, len(self.calls)), (0, 4))
        self.assertEqual(doc["harness"]["missed_windows"], 2)  # compress and extract of the first row stayed missed
        first = doc["results"][0]
        self.assertEqual((first["compress"]["quiet"], first["compress"]["noisy"]), (False, True))

    def test_ten_missed_windows_in_a_row_stop_the_run_and_the_same_command_resumes_it(self):
        argv = ["run", "--gate", "5", "--tool", "wintar", "--corpus", "canterbury", "enwik8", "silesia"]
        code, doc = self.fake_run(argv, lambda n, slug: (0.5, False))
        self.assertEqual(code, bench.STOPPED_BUSY)
        self.assertEqual(len(self.calls), 5)  # 5 repetitions, a compress and an extract window each
        self.assertEqual((doc["harness"]["complete"], doc["harness"]["missed_windows"]), (False, 10))
        self.assertEqual(len(self.states()), 1)
        first_id = doc["run_id"]
        self.calls.clear()
        code, doc = self.fake_run(argv, lambda n, slug: (0.5, True))
        self.assertEqual((code, doc["run_id"]), (0, first_id))
        self.assertEqual(len(self.calls), 4 + 5)  # the 4 repetitions left, then the 5 missed ones once more
        self.assertEqual((doc["harness"]["complete"], doc["harness"]["missed_windows"]), (True, 0))
        for r in doc["results"]:
            self.assertEqual((r["compress"]["reps"], len(r["compress"]["wall_s"]), r["compress"]["noisy"]), (3, 3, False))
        self.assertEqual(self.states(), [])

    def test_a_hold_ends_the_streak(self):
        argv = ["run", "--gate", "5", "--tool", "wintar", "--corpus", "canterbury", "enwik8", "silesia"]
        code, doc = self.fake_run(argv, lambda n, slug: (0.5, n == 4))  # 8 missed, a hold, then more missed
        self.assertEqual(code, bench.STOPPED_BUSY)
        self.assertEqual(len(self.calls), 10)  # stopped only at the 10th missed window after the hold

    def test_interrupted_run_keeps_its_rows_and_resumes(self):
        code, doc = self.run_until(stop_at="silesia")
        self.assertEqual(code, 130)
        self.assertEqual([r["corpus"] for r in doc["results"]], ["canterbury", "enwik8"])  # written row by row
        self.assertEqual((doc["harness"]["complete"], doc["harness"]["rows_finished"], doc["harness"]["rows_planned"]),
                         (False, 2, 3))
        self.assertEqual(len(self.states()), 1)
        first_id, first_rows = doc["run_id"], doc["results"]
        probe = [{"app": "compurr", "state": "asleep", "valid": True}]  # an idle probe between the two starts
        quiet(bench.store_section, "idle", probe, argparse.Namespace(results=None, bin_dir=None))
        code, doc = self.run_until()
        self.assertEqual(code, 0)
        self.assertEqual(doc["idle"], probe)
        self.assertEqual(self.calls, ["canterbury", "enwik8", "silesia"])  # nothing finished was measured again
        self.assertEqual(doc["run_id"], first_id)
        self.assertEqual(doc["results"][:2], first_rows)
        self.assertEqual([r["corpus"] for r in doc["results"]], ["canterbury", "enwik8", "silesia"])
        self.assertEqual((doc["harness"]["complete"], doc["harness"]["rows_finished"]), (True, 3))
        self.assertEqual(self.states(), [])
        for r in doc["results"]:
            self.assertEqual((r["status"], r["roundtrip"]), ("ok", "ok"))
            for side in ("compress", "decompress"):
                self.assertEqual(len(r[side]["cpu_s"]), 1)
                self.assertFalse(r[side]["quiet"])  # --gate 0: no quiet window was waited for
        self.assertNotIn(os.environ["USERPROFILE"].lower(), json.dumps(doc).lower())

    def test_a_narrowed_release_set_is_not_the_release_set(self):
        def ns(**kw):
            return argparse.Namespace(**dict({"release_set": True, "corpus": None, "tool": None, "preset": None,
                                              "variant": None, "threads": None, "reps": None}, **kw))
        self.assertTrue(bench.whole_release_set(ns()))
        self.assertTrue(bench.whole_release_set(ns(reps=3)))
        for kw in ({"corpus": ["silesia"]}, {"tool": ["wintar"]}, {"preset": ["zip"]}, {"variant": ["verify"]},
                   {"threads": ["default"]}, {"reps": 1}, {"release_set": False}):
            self.assertFalse(bench.whole_release_set(ns(**kw)), kw)
        self.argv = ["run", "--release-set", "--gate", "0", "--tool", "wintar", "--corpus", "canterbury"]
        code, doc = self.run_until()
        self.assertEqual((code, len(doc["results"]), doc["harness"]["reps"]), (0, 1, 3))  # release defaults apply
        self.assertFalse(doc["harness"]["release_set"])

    def test_the_run_file_records_the_priority_class(self):
        code, doc = self.run_until()
        self.assertEqual((code, doc["harness"]["priority_class"]), (0, "normal"))  # D4: a record, nothing reads it

    def test_quiet_threshold_reaches_the_gate_and_the_record(self):
        seen = []
        real = winproc.quiet_gate
        winproc.quiet_gate = lambda threshold, hold_s, timeout_s: seen.append((threshold, hold_s)) or {
            "quiet": True, "waited_s": 0.0, "last_busy": 0.0}
        # 1.0 lets any busy_during through, so the verdict follows the hold whatever else this machine runs
        self.argv = ["run", "--quick", "--gate", "1", "--tool", "wintar", "--corpus", "canterbury",
                     "--quiet-threshold", "1.0"]
        try:
            code, doc = self.run_until()
        finally:
            winproc.quiet_gate = real
        self.assertEqual((code, seen), (0, [(1.0, 1), (1.0, 1)]))  # before the compress and before the extract
        self.assertEqual(doc["harness"]["quiet"], {"threshold": 1.0, "hold_s": 1, "wait_s": 1})
        for side in ("compress", "decompress"):
            t = doc["results"][0][side]
            self.assertTrue(t["quiet"])
            self.assertTrue(0.0 <= t["busy_during"] <= 1.0, t["busy_during"])

    def test_the_default_threshold_keeps_the_plan_of_older_runs(self):
        self.run_until(stop_at="enwik8")
        [st] = self.states()
        with open(os.path.join(self.tmp.name, "runs", st), encoding="utf-8") as f:
            self.assertNotIn("quiet_threshold", json.load(f)["plan"])  # an interrupted older run still resumes
        self.calls.clear()
        code, doc = self.run_until(extra=["--quiet-threshold", "0.2"])
        self.assertEqual((code, self.calls), (0, ["canterbury", "enwik8", "silesia"]))  # another plan
        self.assertEqual(doc["harness"]["quiet"]["threshold"], 0.2)

    def test_another_plan_or_fresh_starts_a_new_run(self):
        _, doc = self.run_until(stop_at="enwik8")
        self.assertEqual(len(doc["results"]), 1)
        self.calls.clear()
        code, _ = self.run_until(extra=["--fresh"])
        self.assertEqual((code, self.calls, self.states()), (0, ["canterbury", "enwik8", "silesia"], []))
        self.run_until(stop_at="silesia")
        self.calls.clear()
        self.argv = self.argv[:-1]  # the same command without the last corpus is another plan
        code, doc = self.run_until()
        self.assertEqual((code, self.calls), (0, ["canterbury", "enwik8"]))
        self.assertEqual(len(self.states()), 1)  # the other plan's interrupted run is still there to resume


if __name__ == "__main__":
    unittest.main()
