"""Unit tests for report.py and privacy.py on a synthetic results file that includes Compurr rows.

python -B -m unittest discover bench
"""

import contextlib
import hashlib
import io
import json
import os
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import privacy  # noqa: E402
import report  # noqa: E402

SIL = 211938580
STAT_KEYS = {"value", "unit", "text", "label", "source"}
CHART_IDS = set(report.CHART_IDS)
TABLE_IDS = set(report.TABLE_COLUMNS)


def side(wall, peak, noisy=False):
    return {"wall_s": [wall] * 3, "wall_s_median": wall, "spread": 0.0, "noisy": noisy, "quiet": not noisy,
            "busy_before": 0.61 if noisy else 0.01, "cpu_s": [wall + 0.1] * 3, "cpu_s_median": wall + 0.1,
            "cpu_user_s": wall, "cpu_kernel_s": 0.1, "cpu_cycles": 1, "peak_working_set_bytes": peak,
            "peak_commit_bytes": peak, "processes": 1}


def row(tool, corpus, preset, size, orig, cw, dw, peak, variant="", threads="default", noisy=False, **extra):
    r = {"tool": tool, "preset": preset, "variant": variant, "threads": threads, "corpus": corpus,
         "argv": ["{tools}/x.exe"], "status": "ok", "note": "", "roundtrip": "ok", "original_bytes": orig,
         "compressed_bytes": size, "ratio": size / orig, "compress": side(cw, peak, noisy),
         "decompress": side(dw, peak // 2, noisy)}
    if tool == "compurr":
        r["routes"], r["fallbacks"] = [], 0
    r.update(extra)
    return r


def make_doc():
    ph, of, sc, ve = 250_000_000, 80_000_000, 60_000_000, 140_000_000
    results = [
        row("compurr", "silesia", "balanced", 44_900_000, SIL, 30.0, 7.0, 251_000_000, "verify",
            routes=[{"route": "generic", "files": 12, "bytes_in": SIL, "bytes_out": 44_900_000}], typed_unit_max_ms=4200),
        row("compurr", "silesia", "light", 66_800_000, SIL, 2.0, 1.0, 96_000_000, "verify"),
        row("compurr", "silesia", "balanced", 44_900_000, SIL, 0.1, 0.1, 1_000_000, "noverify"),
        row("compurr", "silesia", "balanced", 44_900_000, SIL, 30.0, 7.0, 251_000_000, "notyped"),
        row("compurr", "silesia", "balanced", 44_100_000, SIL, 31.0, 7.5, 900_000_000, "budget1g",
            decode_need_bytes=450 * 2 ** 20),
        row("7zip", "silesia", "mx9", 48_688_182, SIL, 29.0, 1.4, 2_010_000_000),
        row("bandizip", "silesia", "7z-l9", 49_100_000, SIL, 40.0, 1.5, 700_000_000),
        row("7zip", "silesia", "mx9-ppmd", 45_800_000, SIL, 24.0, 22.0, 1_290_000_000),
        row("zstd", "silesia", "l3", 66_500_000, SIL, 0.5, 0.3, 12_000_000),
        row("zstd", "silesia", "l3", 66_500_000, SIL, 0.9, 0.4, 9_000_000, threads="t1"),
        row("compurr", "photos", "balanced", int(ph * 0.81), ph, 9.1, 8.7, 244_000_000, "verify",
            routes=[{"route": "jpeg", "files": 39, "bytes_in": ph, "bytes_out": int(ph * 0.81)}]),
        row("compurr", "photos", "balanced", int(ph * 0.99), ph, 9.0, 8.0, 200_000_000, "notyped"),
        row("7zip", "photos", "mx9", int(ph * 0.988), ph, 6.2, 0.3, 890_000_000),
        row("compurr", "office", "balanced", int(of * 0.52), of, 5.0, 2.0, 200_000_000, "verify"),
        row("7zip", "office", "mx9", int(of * 0.754), of, 4.0, 0.5, 600_000_000),
        row("compurr", "screenshots", "balanced", int(sc * 0.80), sc, 5.0, 2.0, 200_000_000, "verify"),
        row("7zip", "screenshots", "mx9", int(sc * 0.964), sc, 4.0, 0.5, 600_000_000),
        row("compurr", "versions", "balanced", 43_000_000, ve, 20.0, 3.0, 250_000_000, "verify"),
        row("xz", "versions", "l9e", 29_000_000, ve, 60.0, 1.0, 700_000_000),
    ]
    return {
        "schema": 1, "run_id": "2026-12-05T14-03-11Z",
        "machine": {"cpu": "AMD Ryzen 7 7800X3D", "cores": 8, "threads": 8, "ram_bytes": 34359738368,
                    "os": "Windows 11 Home 10.0.26200", "disk": "NVMe SSD"},
        "harness": {"python": "3.12.10", "reps": 3},
        "build": {"version": "0.1.0", "purr_exe_sha256": "aa", "purr_exe_bytes": 2_200_064,
                  "compurr_exe_sha256": "bb", "compurr_exe_bytes": 2_600_960},
        "tools": {"7zip": {"version": "26.06", "exe": "{tools}/7zip/x64/7za.exe", "sha256": "", "url": ""},
                  "zstd": {"version": "1.6.0", "exe": "", "sha256": "", "url": ""},
                  "xz": {"version": "5.8.4", "exe": "", "sha256": "", "url": ""},
                  "bandizip": {"version": "7.47", "exe": "", "sha256": "", "url": ""}},
        "corpora": {"silesia": {"title": "Silesia", "files": 12, "bytes": SIL, "sha256": "", "licence": "", "recipe": "",
                                "typed": ""},
                    "photos": {"title": "Photos", "files": 39, "bytes": ph, "typed": "jpeg"},
                    "office": {"title": "Office", "files": 200, "bytes": of, "typed": "deflate"},
                    "screenshots": {"title": "Screenshots", "files": 60, "bytes": sc, "typed": "png"},
                    "versions": {"title": "Versions folder", "files": 10, "bytes": ve, "typed": ""}},
        "results": results,
        "idle": [
            {"app": "compurr", "state": s, "valid": True, "attempts": 1, "private_bytes": pb, "sample_s": 60.0,
             "cpu_ms_per_minute": cpu, "redraws_during_sample": rd, "timer_arms_during_sample": 0, "timer_armed": 0,
             "io_write_bytes": 0, "gpu_dedicated_bytes": 0, "gpu_modules_loaded": [], "network_imports": []}
            for s, pb, cpu, rd in (("asleep", 1_900_000, 0.1, 0), ("tray", 1_800_000, 0.1, 0))]
        + [{"app": "compurr", "state": "busy", "valid": True, "attempts": 1, "private_bytes": 2_400_000,
            "sample_s": 60.0, "busy_span_s": 60.0, "cpu_ms_per_minute": 900.0, "redraws_during_sample": 240,
            "timer_arms_during_sample": 0, "timer_armed": 0, "io_write_bytes": 0, "gpu_dedicated_bytes": 0,
            "gpu_modules_loaded": [], "network_imports": []}],
        "startup": [{"app": "compurr", "runs": 15, "ms_to_visible_median": 21.0, "noisy": False}],
        "not_measured": [{"tool": "bandizip", "why": "no console program", "cited": ""}],
    }


def run_report(*args):
    with contextlib.redirect_stdout(io.StringIO()):
        return report.main(*args)


def gate_of(stats, gid):
    """A budget entry, one of its parts, or a route gate, by id."""
    every = [e for g in stats["gates"] for e in [g] + g.get("parts", [])] + stats["route_gates"]
    return next(g for g in every if g["id"] == gid)


def noisy_side(doc, tool, corpus, preset, variant, which):
    """Marks one timing as taken without a quiet window."""
    t = report.find(doc, tool, corpus, preset, variant)[which]
    t.update(noisy=True, quiet=False, busy_before=0.61)


class StatsTest(unittest.TestCase):
    def setUp(self):
        self.doc = make_doc()
        self.s = report.build(self.doc)

    def test_header_and_schema(self):
        s = self.s
        self.assertEqual(set(s), {"schema", "sample", "provisional", "provisional_why", "noisy_timings", "quiet",
                                  "run_id", "date", "version", "machine", "build", "stats",
                                  "charts", "tables", "omitted", "gates", "route_gates"})
        self.assertEqual((s["schema"], s["sample"], s["date"], s["version"]), (1, False, "2026-12-05", "0.1.0"))
        self.assertEqual(s["machine"], "AMD Ryzen 7 7800X3D, 8 logical processors, 32 GB RAM, Windows 11 26200")
        self.assertEqual(report.validate(s), [])
        self.assertEqual(set(s["build"]), {"purr_exe_sha256", "compurr_exe_sha256", "purr_exe_bytes", "compurr_exe_bytes"})
        for sid, st in s["stats"].items():
            self.assertEqual(set(st), STAT_KEYS, sid)
        self.assertTrue(set(s["charts"]) <= CHART_IDS)
        for cid, ch in s["charts"].items():
            self.assertEqual(set(ch), {"title", "unit", "lower_is_better", "note", "rows"}, cid)
            for r in ch["rows"]:
                self.assertEqual(set(r), {"label", "value", "text", "ours"})
        self.assertEqual(set(s["tables"]), TABLE_IDS)
        self.assertEqual(s["tables"]["full_results"]["columns"],
                         ["Corpus", "Tool", "Setting", "Size", "% of original", "Compress", "Extract", "Peak memory"])
        self.assertEqual(s["tables"]["losses"]["columns"], ["Corpus", "Measure", "Compurr", "Best", "Best tool and setting"])
        for o in s["omitted"]:
            self.assertEqual(set(o), {"id", "why"})

    def test_stat_values(self):
        st = self.s["stats"]
        self.assertEqual(st["exe_size"]["text"], "2.6 MB")
        self.assertEqual(st["idle_memory"]["text"], "1.9 MB")
        self.assertEqual(st["idle_cpu"]["text"], "0.1 ms")
        self.assertEqual(st["job_memory"]["text"], "251 MB")
        self.assertEqual(st["silesia_ratio"]["text"], "21.2%")
        self.assertEqual(st["silesia_vs_7z_ultra"]["text"], "7.7%")
        self.assertEqual(st["ram_vs_7z_ultra"]["text"], "8x")
        self.assertEqual(st["jpeg_saved"]["text"], "19%")
        self.assertEqual(st["office_vs_7z_ultra"]["text"], "31%")
        self.assertEqual(st["extract_speed"]["text"], "30 MB/s")
        self.assertEqual(st["typed_cancel_worst"]["text"], "4.2 s")
        self.assertIn("7-Zip 26.06 -mx9", st["silesia_vs_7z_ultra"]["label"])

    def test_claim_gates_omit_with_reason(self):
        om = {o["id"]: o["why"] for o in self.s["omitted"]}
        self.assertNotIn("screenshots_vs_7z_ultra", self.s["stats"])
        self.assertTrue(om["screenshots_vs_7z_ultra"].startswith("gate failed: 17.0% < 25%"))
        self.assertTrue(om["wav_vs_7z_ultra"].startswith("missing"))
        doc = make_doc()
        z9 = report.find(doc, "7zip", "silesia", "mx9")
        z9["compressed_bytes"] = 46_000_000
        z9["compress"]["peak_commit_bytes"] = 900_000_000
        ph = report.find(doc, "compurr", "photos", "balanced", "verify")
        ph["ratio"] = 0.90
        s = report.build(doc)
        om = {o["id"]: o["why"] for o in s["omitted"]}
        for sid in ("silesia_vs_7z_ultra", "ram_vs_7z_ultra", "jpeg_saved"):
            self.assertNotIn(sid, s["stats"])
            self.assertTrue(om[sid].startswith("gate failed"), om[sid])

    def test_idle_gates_and_invalid_sample(self):
        doc = make_doc()
        doc["idle"][0]["private_bytes"] = 4_500_000
        doc["idle"][0]["cpu_ms_per_minute"] = 12.0
        s = report.build(doc)
        self.assertNotIn("idle_memory", s["stats"])
        self.assertNotIn("idle_cpu", s["stats"])
        self.assertEqual((gate_of(s, "idle_memory")["result"], gate_of(s, "idle_memory")["status"]), ("fail", "fail"))
        self.assertEqual(gate_of(s, "idle_cpu")["value"], "12.00 ms")
        doc["idle"][0]["valid"] = False
        s = report.build(doc)
        self.assertTrue(any(o["why"].startswith("invalid") for o in s["omitted"] if o["id"] == "idle_memory"))
        self.assertEqual([r["label"] for r in s["charts"]["idle_memory"]["rows"]], ["tray", "busy"])

    def test_noisy_timings_never_become_stats(self):
        doc = make_doc()
        noisy_side(doc, "compurr", "silesia", "balanced", "verify", "decompress")
        s = report.build(doc)
        self.assertNotIn("extract_speed", s["stats"])
        self.assertTrue(any(o["id"] == "extract_speed" and o["why"].startswith("noisy") for o in s["omitted"]))
        g = gate_of(s, "silesia_extract_balanced")
        self.assertEqual((g["result"], g["status"], g["value"]), ("not measured", "not_measured", ""))
        # no wall-clock figure for a timing without a quiet window: the reason and the CPU seconds instead
        self.assertEqual(g["note"], "not quiet (machine 61% busy before the timing); "
                                    "CPU 7.1 s (29.9 MB per CPU second)")
        self.assertEqual(gate_of(s, "silesia_ratio")["status"], "pass")  # sizes need no quiet window
        self.assertEqual(gate_of(s, "job_memory_compress")["status"], "pass")
        self.assertEqual(report.validate(s), [])
        full = s["tables"]["full_results"]["rows"]
        self.assertIn("noisy", [r[6] for r in full if r[0] == "Silesia" and r[2] == "Balanced"])

    def test_a_timing_without_a_quiet_record_judges_no_speed(self):
        doc = make_doc()  # a timing from an older run file, which has no quiet field at all
        del report.find(doc, "compurr", "silesia", "balanced", "verify")["decompress"]["quiet"]
        g = gate_of(report.build(doc), "silesia_extract_balanced")
        self.assertEqual((g["result"], g["value"]), ("not measured", ""))
        self.assertEqual(g["note"], "no record of a quiet window; CPU 7.1 s (29.9 MB per CPU second)")
        self.assertEqual(gate_of(report.build(make_doc()), "silesia_extract_balanced")["result"], "pass")

    def test_a_timing_without_a_quiet_record_feeds_no_stat_or_table(self):
        def build(drop):
            doc = make_doc()
            doc["harness"].update(release_set=True, complete=True)  # a finished release run
            if drop:  # an older run file: the timing is not flagged noisy but has no quiet field at all
                del report.find(doc, "compurr", "silesia", "balanced", "verify")["decompress"]["quiet"]
            return report.build(doc)
        base, old = build(False), build(True)
        self.assertEqual((base["provisional"], base["provisional_why"]), (False, ""))  # with the field: as before
        self.assertEqual(base["stats"]["extract_speed"]["text"], "30 MB/s")
        self.assertEqual(base["tables"]["full_results"]["rows"][0][:7],
                         ["Silesia", "Compurr 0.1.0", "Balanced", "44.9 MB", "21.2%", "30 s", "7.0 s"])
        self.assertNotIn("extract_speed", old["stats"])
        self.assertIn("noisy: Silesia Balanced extract, no record of a quiet window",
                      [o["why"] for o in old["omitted"] if o["id"] == "extract_speed"])
        self.assertEqual(old["tables"]["full_results"]["rows"][0][5:7], ["30 s", "noisy"])
        self.assertEqual((old["provisional"], old["provisional_why"]),
                         (True, "1 of 9 timings that a stat or gate reads are noisy or not quiet (first: Silesia, "
                                "Balanced, extract: no record of a quiet window)"))
        self.assertEqual(report.validate(old), [])

    def test_wording(self):
        text = json.dumps(self.s).lower()
        self.assertNotIn("best setting of each tool", text)


class ChartTest(unittest.TestCase):
    def test_size_and_peak_charts(self):
        s = report.build(make_doc())
        sil = s["charts"]["size_silesia"]
        labels = [r["label"] for r in sil["rows"]]
        self.assertEqual(labels[0], "Compurr 0.1.0 Balanced")
        self.assertIn("7-Zip 26.06 -mx9 -m0=PPMd", labels)
        self.assertNotIn("Compurr 0.1.0 Balanced, no verify", labels)
        self.assertNotIn("zstd 1.6.0 -3, 1 thread", labels)
        self.assertEqual(sil["title"], "Silesia corpus, 211.9 MB")
        self.assertEqual([r["value"] for r in sil["rows"]], sorted(r["value"] for r in sil["rows"]))
        self.assertTrue(all(r["ours"] == r["label"].startswith("Compurr") for r in sil["rows"]))
        self.assertEqual(s["charts"]["peak_ram"]["rows"][0]["text"], "12 MB")
        self.assertEqual(s["charts"]["peak_ram"]["rows"][-1]["text"], "2,010 MB")
        self.assertEqual([r["label"] for r in s["charts"]["idle_memory"]["rows"]], ["asleep", "tray", "busy"])
        self.assertIn("size_photos", s["charts"])

    def test_chart_without_competitor_is_omitted(self):
        doc = make_doc()
        doc["results"] = [r for r in doc["results"] if not (r["corpus"] == "office" and r["tool"] != "compurr")]
        s = report.build(doc)
        self.assertNotIn("size_office", s["charts"])
        self.assertIn("size_office", [o["id"] for o in s["omitted"]])


class LossesTest(unittest.TestCase):
    def losses(self, doc):
        return {(r[0], r[1], r[2].split(":")[0]): r for r in report.build(doc)["tables"]["losses"]["rows"]}

    def test_per_corpus_and_measure(self):
        L = self.losses(make_doc())
        self.assertNotIn(("Silesia", "Compressed size", "Balanced"), L)
        self.assertEqual(L[("Silesia", "Compress time", "Balanced")][3:], ["0.50 s", "zstd 1.6.0 -3"])
        self.assertEqual(L[("Silesia", "Extract time", "Balanced")][2:], ["Balanced: 7.0 s", "0.30 s", "zstd 1.6.0 -3"])
        self.assertEqual(L[("Silesia", "Peak memory", "Balanced")][3:], ["9 MB", "zstd 1.6.0 -3, 1 thread"])
        self.assertEqual(L[("Silesia", "Compressed size", "Light")][3:], ["45.8 MB", "7-Zip 26.06 -mx9 -m0=PPMd"])
        self.assertEqual(L[("Versions folder", "Compressed size", "Balanced")][2:],
                         ["Balanced: 43.0 MB", "29.0 MB", "xz 5.8.4 -9e"])
        self.assertNotIn(("Photos", "Compressed size", "Balanced"), L)
        self.assertIn(("Photos", "Extract time", "Balanced"), L)

    def test_compurr_variants_are_not_rivals(self):
        L = self.losses(make_doc())
        self.assertFalse(any("Compurr" in r[4] for r in L.values()))

    def test_noisy_timings_take_no_part(self):
        doc = make_doc()
        for r in doc["results"]:
            if r["corpus"] == "silesia" and r["tool"] == "zstd":
                r["compress"]["noisy"] = True
        L = self.losses(doc)
        self.assertEqual(L[("Silesia", "Compress time", "Light")][4], "7-Zip 26.06 -mx9 -m0=PPMd") if \
            ("Silesia", "Compress time", "Light") in L else None
        self.assertNotEqual(L[("Silesia", "Compress time", "Balanced")][4], "zstd 1.6.0 -3")
        doc = make_doc()
        report.find(doc, "compurr", "silesia", "light", "verify")["decompress"]["noisy"] = True
        self.assertNotIn(("Silesia", "Extract time", "Light"), self.losses(doc))

    def test_failed_compurr_row_is_a_loss(self):
        doc = make_doc()
        r = report.find(doc, "compurr", "office", "balanced", "verify")
        r["status"], r["roundtrip"] = "failed", "skipped"
        L = self.losses(doc)
        self.assertEqual(L[("Office", "Compressed size", "Balanced")][2], "Balanced: failed")
        full = report.build(doc)["tables"]["full_results"]["rows"]
        self.assertIn(["Office", "Compurr 0.1.0", "Balanced", "failed", "", "", "", ""], full)


class GatesTest(unittest.TestCase):
    def test_one_entry_per_budget(self):
        s = report.build(make_doc())
        self.assertEqual([g["id"] for g in s["gates"]], report.BUDGET_IDS)
        self.assertEqual(len(report.BUDGET_IDS), 25)  # the rows of the table in PLAN.md section 8
        for g in s["gates"]:
            self.assertIn(g["status"], ("pass", "fail", "not_measured"), g["id"])
            self.assertEqual(g["result"], g["status"].replace("_", " "), g["id"])
        # budgets this harness does not measure say so; they are never passed by default
        for gid in ("cancel_part_file", "mascot_frame", "idle_memory_after_job", "idle_memory_after_dialogs"):
            g = gate_of(s, gid)
            self.assertEqual((g["status"], g["value"]), ("not_measured", ""), gid)
            self.assertTrue(g["note"], gid)
        empty = report.build({"schema": 1, "run_id": "2026-12-05T14-03-11Z", "machine": make_doc()["machine"]})
        self.assertEqual([g["id"] for g in empty["gates"]], report.BUDGET_IDS)
        self.assertEqual({g["status"] for g in empty["gates"]}, {"not_measured"})
        self.assertEqual(report.validate(empty), [])

    def test_budget_and_extract_gates(self):
        s = report.build(make_doc())
        self.assertEqual(gate_of(s, "silesia_extract_balanced")["result"], "pass")
        self.assertEqual(gate_of(s, "silesia_extract_light")["result"], "pass")
        g = gate_of(s, "silesia_speed_balanced")  # 7.1 MB/s: under the 8 MB/s target, over the 4 MB/s gate
        self.assertEqual((g["result"], g["target_met"], g["value"], g["target"], g["gate"]),
                         ("pass", False, "7.1 MB/s", "8.0 MB/s", "4.0 MB/s"))
        self.assertEqual((gate_of(s, "silesia_speed_light")["result"], gate_of(s, "silesia_speed_light")["target_met"]),
                         ("pass", True))
        self.assertEqual(gate_of(s, "silesia_ratio")["result"], "pass")
        g = gate_of(s, "compurr_exe_size")
        self.assertEqual((g["result"], g["value"]), ("pass", "2.60 MB (2,600,960 bytes)"))
        self.assertEqual(gate_of(s, "purr_exe_size")["result"], "pass")
        self.assertEqual(gate_of(s, "startup")["result"], "pass")
        self.assertEqual(gate_of(s, "idle_wakes")["result"], "pass")
        self.assertEqual((gate_of(s, "ui_cpu_busy")["result"], gate_of(s, "ui_cpu_busy")["target_met"]), ("pass", False))
        self.assertEqual(gate_of(s, "route_jpeg_photos")["result"], "pass")
        self.assertEqual(gate_of(s, "route_deflate_office")["result"], "not measured")
        doc = make_doc()
        report.find(doc, "compurr", "silesia", "balanced", "verify")["decompress"]["wall_s_median"] = 30.0
        report.find(doc, "compurr", "silesia", "light", "verify")["decompress"]["wall_s_median"] = 1.5
        for r in doc["results"]:
            if r["tool"] == "compurr":
                r["decompress"]["peak_commit_bytes"] = 300 * 2 ** 20
        doc["startup"][0]["noisy"] = True
        doc["build"]["purr_exe_bytes"] = 3_121_664
        s = report.build(doc)
        self.assertEqual(gate_of(s, "silesia_extract_balanced")["result"], "fail")
        self.assertEqual((gate_of(s, "silesia_extract_light")["result"], gate_of(s, "silesia_extract_light")["target_met"]),
                         ("pass", False))
        self.assertEqual(gate_of(s, "job_memory_extract_same_budget")["result"], "not measured")  # over 256, need unknown
        self.assertEqual(gate_of(s, "startup")["result"], "not measured")
        self.assertEqual(gate_of(s, "purr_exe_size")["result"], "fail")
        for r in doc["results"]:
            if r["tool"] == "compurr":
                r["decode_need_bytes"] = 200 * 2 ** 20
        s = report.build(doc)
        self.assertEqual(gate_of(s, "job_memory_extract_same_budget")["result"], "fail")
        self.assertEqual(gate_of(s, "job_memory_extract")["result"], "fail")  # one failed part fails the budget
        self.assertEqual(report.validate(s), [])

    def test_busy_and_1gib_extract_gates(self):
        s = report.build(make_doc())
        self.assertEqual(gate_of(s, "busy_redraws")["result"], "pass")
        self.assertEqual(gate_of(s, "busy_redraws")["value"], "4.00 a second")
        self.assertEqual(gate_of(s, "ui_memory_busy")["result"], "pass")
        self.assertEqual(gate_of(s, "ui_during_job")["result"], "pass")
        self.assertEqual(gate_of(s, "job_memory_compress")["result"], "pass")  # the 1 GiB row is not judged at 256
        g = gate_of(s, "job_memory_extract_1g")
        self.assertEqual((g["result"], g["target"], g["gate"]), ("pass", "450.0 MiB", "495.0 MiB"))
        doc = make_doc()
        del report.find(doc, "compurr", "silesia", "balanced", "budget1g")["decode_need_bytes"]
        doc["idle"][2]["redraws_during_sample"] = 480
        doc["idle"][2]["private_bytes"] = 5_600_000
        s = report.build(doc)
        g = gate_of(s, "job_memory_extract_1g")  # a missing field is "not measured", never a guess
        self.assertEqual(g["result"], "not measured")
        self.assertIn("no decode_need_bytes", g["note"])
        self.assertEqual(gate_of(s, "job_memory_extract")["result"], "not measured")
        self.assertEqual(gate_of(s, "busy_redraws")["result"], "fail")
        self.assertEqual(gate_of(s, "ui_memory_busy")["result"], "fail")
        self.assertEqual(gate_of(s, "ui_during_job")["result"], "fail")

    def test_busy_values_are_over_the_job_not_the_sample(self):
        doc = make_doc()  # three Silesia drops measured at the gate: an 18 s job, 38 redraws, 30 ms of CPU
        doc["idle"][2].update(sample_s=18.0, busy_span_s=18.0, redraws_during_sample=38, cpu_ms_per_minute=100.0)
        s = report.build(doc)
        g = gate_of(s, "busy_redraws")
        self.assertEqual((g["value"], g["result"], g["note"]), ("2.11 a second", "pass", "over 18.0 s of a running job"))
        self.assertEqual(gate_of(s, "ui_cpu_busy")["value"], "0.17%")
        self.assertEqual(gate_of(s, "ui_memory_busy")["note"], "over 18.0 s of a running job")
        doc["idle"][2]["redraws_during_sample"] = 360  # 20 a second: 6 over a 60 s sample, which once passed
        self.assertEqual(gate_of(report.build(doc), "busy_redraws")["result"], "fail")
        del doc["idle"][2]["busy_span_s"]  # a record of the harness that sampled a fixed 60 s
        doc["idle"][2].update(sample_s=60.0, redraws_during_sample=38)
        s = report.build(doc)
        for gid in ("busy_redraws", "ui_cpu_busy", "ui_memory_busy", "ui_during_job"):
            self.assertEqual(gate_of(s, gid)["result"], "not measured", gid)
        self.assertIn("busy_span_s", gate_of(s, "busy_redraws")["note"])
        self.assertEqual([r["label"] for r in s["charts"]["idle_memory"]["rows"]], ["asleep", "tray"])
        self.assertEqual(report.validate(s), [])
        doc["idle"][2].update(valid=False, attempts=3, sample_s=4.0, busy_span_s=4.0)  # a job too short to judge
        g = gate_of(report.build(doc), "busy_redraws")
        self.assertEqual(g["result"], "not measured")
        self.assertIn("ran for 4.0 s", g["note"])

    def test_busy_probe_with_no_sample_says_so(self):
        doc = make_doc()  # what bench.py idle stores when all 3 busy attempts failed: no sample at all
        doc["idle"][2] = {"app": "compurr", "state": "busy", "valid": False, "attempts": 3,
                          "note": "the owner window CompurrMainTest_bench-0123 never appeared"}
        s = report.build(doc)
        for gid in ("busy_redraws", "ui_cpu_busy", "ui_memory_busy"):
            g = gate_of(s, gid)
            self.assertEqual((g["result"], g["note"]), (
                "not measured", "no busy sample in 3 attempts: the probe failed (see the idle record's note)"), gid)
        self.assertNotIn("never appeared", json.dumps(s["gates"]))  # the record's own note stays in the run file
        self.assertEqual(report.validate(s), [])

    def test_after_use_record(self):
        doc = make_doc()
        doc["idle"].append(dict(doc["idle"][0], state="after_use", private_bytes=2_300_000, timer_armed=1,
                                job_finished=True, worker_gone_s=0.4, worker_processes_after_job=0,
                                private_bytes_5s_after_job=2_500_000))
        s = report.build(doc)
        g = gate_of(s, "idle_memory_after_job")
        self.assertEqual((g["result"], g["value"], g["target"], g["gate"]), ("pass", "2.30 MB", "2.50 MB", "4.00 MB"))
        # the dialogs and the pill click are not this harness's to drive, so the budget as a whole stays open
        self.assertIn("integration run", gate_of(s, "idle_memory_after_dialogs")["note"])
        self.assertEqual(gate_of(s, "idle_memory_after_use")["result"], "not measured")
        self.assertEqual((gate_of(s, "worker_gone")["result"], gate_of(s, "worker_gone")["value"]), ("pass", "0.40 s"))
        self.assertEqual(gate_of(s, "after_job")["result"], "pass")
        doc["idle"][-1].update(worker_gone_s=5.0, worker_processes_after_job=1, private_bytes=4_100_000)
        s = report.build(doc)
        self.assertEqual(gate_of(s, "worker_gone")["result"], "fail")
        self.assertEqual(gate_of(s, "after_job")["result"], "fail")
        self.assertEqual(gate_of(s, "idle_memory_after_job")["result"], "fail")
        self.assertEqual(gate_of(s, "idle_memory_after_use")["result"], "fail")

    def test_typed_speed_gates(self):
        doc = make_doc()
        s = report.build(doc)
        parts = {p["id"]: p for p in gate_of(s, "typed_compress_speed")["parts"]}
        self.assertEqual(list(parts), ["typed_speed_office", "typed_speed_pdf", "typed_speed_gzip", "typed_speed_photos",
                                       "typed_speed_wav", "typed_speed_bmp", "typed_speed_screenshots",
                                       "typed_speed_web-png"])
        self.assertEqual((parts["typed_speed_office"]["value"], parts["typed_speed_office"]["target"],
                          parts["typed_speed_office"]["gate"]), ("16.0 MB/s", "6.0 MB/s", "2.0 MB/s"))
        self.assertEqual(parts["typed_speed_wav"]["note"], "no row")
        self.assertEqual(gate_of(s, "typed_compress_speed")["result"], "not measured")  # some corpora were not run
        self.assertEqual([p["id"] for p in gate_of(s, "typed_extract_speed")["parts"]],
                         ["typed_extract_photos", "typed_extract_office"])
        self.assertEqual(gate_of(s, "typed_extract_office")["value"], "40.0 MB/s")
        report.find(doc, "compurr", "office", "balanced", "verify")["compress"]["wall_s_median"] = 50.0
        s = report.build(doc)
        self.assertEqual(gate_of(s, "typed_speed_office")["result"], "fail")  # 1.6 MB/s under the 2 MB/s gate
        self.assertEqual(gate_of(s, "typed_compress_speed")["result"], "fail")
        noisy_side(doc, "compurr", "office", "balanced", "verify", "compress")
        s = report.build(doc)
        g = gate_of(s, "typed_speed_office")  # the same slow number without a quiet window judges nothing
        self.assertEqual((g["result"], g["value"]), ("not measured", ""))
        self.assertIn("not quiet", g["note"])
        self.assertIn("CPU 5.1 s", g["note"])

    def test_typed_fields_missing_or_present(self):
        doc = make_doc()
        s = report.build(doc)
        self.assertEqual((gate_of(s, "typed_cancel_worst")["result"], gate_of(s, "typed_cancel_worst")["value"]),
                         ("pass", "4.2 s"))
        self.assertTrue(gate_of(s, "typed_cancel_worst")["gate"].startswith("none"))
        for r in doc["results"]:
            r.pop("typed_unit_max_ms", None)
        s = report.build(doc)
        g = gate_of(s, "typed_cancel_worst")
        self.assertEqual((g["result"], g["note"]), ("not measured", "purr c --json reports no typed_unit_max_ms"))
        self.assertNotIn("typed_cancel_worst", s["stats"])
        self.assertIn("typed_cancel_worst", [o["id"] for o in s["omitted"]])

    def test_route_gates(self):
        doc = make_doc()
        on = report.find(doc, "compurr", "photos", "balanced", "verify")
        on["compress"]["peak_commit_bytes"] = 300 * 2 ** 20
        s = report.build(doc)
        self.assertEqual(gate_of(s, "route_jpeg_photos")["result"], "fail")
        self.assertIn("over the budget", gate_of(s, "route_jpeg_photos")["note"])
        on["roundtrip"], on["status"] = "failed", "failed"
        s = report.build(doc)
        self.assertEqual(gate_of(s, "route_jpeg_photos")["result"], "fail")
        self.assertEqual(report.validate(s), [])

    def test_quick_runs_give_only_noisy_timings(self):
        for harness in ({"reps": 1, "quick": True}, {"reps": 2}):
            doc = make_doc()
            doc["harness"].update(harness)
            s = report.build(doc)
            self.assertNotIn("extract_speed", s["stats"])
            self.assertEqual(gate_of(s, "silesia_extract_balanced")["result"], "not measured")
            self.assertEqual({r[5] for r in s["tables"]["full_results"]["rows"] if r[5]}, {"noisy"})
            self.assertIn("job_memory", s["stats"])  # sizes and memory stay valid
            self.assertFalse(any(r[1].endswith("time") for r in s["tables"]["losses"]["rows"]))
            cpu = s["tables"]["cpu_seconds"]["rows"]  # CPU seconds are published whatever the timings are
            self.assertEqual(cpu[0], ["Silesia", "Compurr 0.1.0", "Balanced", "30 s", "7.1 s", "yes"])
            self.assertEqual(len(cpu), len([r for r in doc["results"]]))

    def test_only_a_finished_release_run_is_not_provisional(self):
        doc = make_doc()
        s = report.build(doc)
        self.assertEqual((s["provisional"], s["provisional_why"]),
                         (True, "not the release set of corpora and thread classes"))
        doc["harness"].update(release_set=True, complete=True)
        self.assertEqual(report.build(doc)["provisional"], False)
        doc["harness"].update(quick=True, reps=1, complete=False)
        self.assertTrue(report.build(doc)["provisional_why"].startswith(
            "a --quick development run; 1 of 3 repetitions; the run was interrupted and is not finished; "
            "9 of 9 timings that a stat or gate reads are noisy or not quiet"))
        doc["harness"].update(quick=False, reps=3, complete=True)
        doc["results"][0]["compress"]["quiet"] = False  # a busy machine: the times of a release run are provisional too
        why = report.build(doc)["provisional_why"]
        self.assertEqual(why, "1 of 9 timings that a stat or gate reads are noisy or not quiet (first: Silesia, "
                              "Balanced, compress: not quiet (machine 1% busy before the timing))")

    def test_fmt_time(self):
        self.assertEqual([report.fmt_time(x) for x in (38.2, 142.0, 9.0, 1.44, 0.5, 0.05)],
                         ["38 s", "140 s", "9.0 s", "1.4 s", "0.50 s", "0.050 s"])


class ProvisionalRuleTest(unittest.TestCase):
    """CONTRACTS.md 13.2: which noisy timings make stats.json provisional; noisy_timings; the quiet block;
    timings planned as one run."""

    def release(self):
        """A finished release run whose zstd one-thread row ran once, as the release set plans it."""
        doc = make_doc()
        doc["harness"].update(release_set=True, complete=True, quiet={"threshold": 0.125, "hold_s": 1, "wait_s": 60})
        z1 = report.find(doc, "zstd", "silesia", "l3", threads="t1")
        for side in ("compress", "decompress"):
            z1[side].update(reps=1, wall_s=z1[side]["wall_s"][:1], cpu_s=z1[side]["cpu_s"][:1])
        return doc

    def full(self, s, setting):
        return next(r for r in s["tables"]["full_results"]["rows"] if r[0] == "Silesia" and r[2] == setting)

    def test_a_noisy_competitor_one_thread_timing_is_counted_and_not_provisional(self):
        doc = self.release()
        s = report.build(doc)
        self.assertEqual((s["provisional"], s["noisy_timings"]), (False, 0))
        self.assertEqual(self.full(s, "-3, 1 thread")[5:7], ["0.90 s (1 run)", "0.40 s (1 run)"])
        report.find(doc, "zstd", "silesia", "l3", threads="t1")["compress"].update(noisy=True, quiet=False,
                                                                                  busy_during=0.3)
        s = report.build(doc)
        self.assertEqual((s["provisional"], s["provisional_why"], s["noisy_timings"]), (False, "", 1))
        self.assertEqual(self.full(s, "-3, 1 thread")[5:7], ["noisy (1 run)", "0.40 s (1 run)"])
        self.assertEqual(report.validate(s), [])

    def test_a_noisy_compurr_verify_timing_makes_it_provisional(self):
        doc = self.release()
        noisy_side(doc, "compurr", "silesia", "light", "verify", "compress")
        s = report.build(doc)
        self.assertEqual((s["provisional"], s["noisy_timings"]), (True, 1))
        self.assertEqual(s["provisional_why"], "1 of 9 timings that a stat or gate reads are noisy or not quiet "
                                               "(first: Silesia, Light, compress: not quiet (machine 61% busy "
                                               "before the timing))")
        self.assertEqual(report.validate(s), [])

    def test_a_one_run_timing_never_feeds_a_stat_or_gate(self):
        doc = self.release()
        report.find(doc, "compurr", "silesia", "balanced", "verify")["decompress"].update(reps=1, wall_s=[7.0])
        s = report.build(doc)
        self.assertNotIn("extract_speed", s["stats"])
        g = gate_of(s, "silesia_extract_balanced")
        self.assertEqual((g["result"], g["note"]), ("not measured", "planned as one run, which judges no gate; "
                                                                    "CPU 7.1 s (29.9 MB per CPU second)"))
        self.assertTrue(s["provisional_why"].startswith("1 of 9 timings that a stat or gate reads"))
        self.assertEqual(self.full(s, "Balanced")[6], "7.0 s (1 run)")  # the tables still show it

    def test_losses_leave_out_noisy_timings(self):
        doc = self.release()
        report.find(doc, "zstd", "silesia", "l3")["compress"].update(noisy=True)
        losses = {(r[0], r[1], r[2].split(":")[0]): r for r in report.build(doc)["tables"]["losses"]["rows"]}
        self.assertEqual(losses[("Silesia", "Compress time", "Balanced")][3:],
                         ["0.90 s (1 run)", "zstd 1.6.0 -3, 1 thread"])  # a clean single run may show a loss
        report.find(doc, "zstd", "silesia", "l3", threads="t1")["compress"].update(noisy=True)
        s = report.build(doc)
        losses = {(r[0], r[1], r[2].split(":")[0]): r for r in s["tables"]["losses"]["rows"]}
        self.assertEqual(losses[("Silesia", "Compress time", "Balanced")][3:], ["24 s", "7-Zip 26.06 -mx9 -m0=PPMd"])
        self.assertEqual((s["noisy_timings"], s["provisional"]), (2, False))

    def test_quiet_block(self):
        doc = self.release()
        self.assertIsNone(report.build(doc)["quiet"])  # no timing recorded busy_during
        doc["results"][0]["compress_busy_during"] = [0.1, 0.2, 0.3]  # every repetition of a row
        doc["results"][1]["decompress"]["busy_during"] = 0.4  # an older row: the timing's own value
        s = report.build(doc)
        self.assertEqual(s["quiet"], {"threshold": 0.125, "logical_processors": 8, "busy_mean": 0.25})
        self.assertEqual(report.validate(s), [])
        del doc["harness"]["quiet"]
        self.assertIsNone(report.build(doc)["quiet"])
        s["quiet"] = {"threshold": 0.125}
        self.assertIn("the quiet block is neither null nor three numbers: threshold, logical_processors, busy_mean",
                      report.validate(s))


class CheckTest(unittest.TestCase):
    def test_write_then_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            res = os.path.join(tmp, "run.json")
            with open(res, "w", encoding="utf-8") as f:
                json.dump(make_doc(), f)
            out = os.path.join(tmp, "results", "stats.json")
            bins = os.path.join(tmp, "bin")
            os.makedirs(bins)
            self.assertEqual(run_report(res, out, True, bins), 1)  # nothing written yet
            self.assertEqual(run_report(res, out, False, bins), 0)
            self.assertEqual(sorted(os.listdir(os.path.dirname(out))),
                             ["2026-12-05T14-03-11Z.json", "latest.json", "stats.json"])
            with open(out, encoding="utf-8") as f:
                self.assertEqual(report.validate(json.load(f)), [])
            self.assertEqual(run_report(res, out, True, bins), 0)
            doc = make_doc()
            doc["results"][0]["compressed_bytes"] = 44_000_000
            with open(res, "w", encoding="utf-8") as f:
                json.dump(doc, f)
            self.assertEqual(run_report(res, out, True, bins), 1)  # drift
            run_report(res, out, False, bins)
            with open(os.path.join(bins, "purr.exe"), "wb") as f:
                f.write(b"a different build")
            self.assertEqual(run_report(res, out, True, bins), 1)  # binary changed since the run
            doc["build"]["purr_exe_sha256"] = hashlib.sha256(b"a different build").hexdigest()
            with open(res, "w", encoding="utf-8") as f:
                json.dump(doc, f)
            run_report(res, out, False, bins)
            self.assertEqual(run_report(res, out, True, bins), 0)


class PrivacyTest(unittest.TestCase):
    def test_profile_path_and_user_name_are_scrubbed(self):
        profile = os.environ["USERPROFILE"]
        user = os.environ["USERNAME"]
        host = os.environ.get("COMPUTERNAME", "")
        short = privacy.winproc.short_path(profile)
        doc = make_doc()
        doc["results"][0]["argv"] = [profile + "\\AppData\\Local\\compurr-bench-cache\\tools\\x.exe",
                                     short + "\\x", profile.replace("\\", "/").upper() + "/y"]
        doc["results"][0]["note"] = "user %s on %s wrote %s" % (user, host, profile.lower())
        doc["corpora"]["silesia"]["recipe"] = "from " + profile + "\\Downloads"
        doc["tools"]["7zip"]["exe"] = profile + "\\x\\7za.exe"
        with tempfile.TemporaryDirectory() as tmp:
            res = os.path.join(tmp, "in.json")
            with open(res, "w", encoding="utf-8") as f:
                json.dump(doc, f)
            out = os.path.join(tmp, "out", "stats.json")
            run_report(res, out, False, tmp, privacy.Scrubber())
            folder = os.path.dirname(out)
            written = sorted(os.listdir(folder))
            self.assertEqual(len(written), 3)
            needles = {profile, profile.replace("\\", "/"), short, short.replace("\\", "/"), user, host}
            needles.add(os.path.basename(profile))
            for name in written:
                with open(os.path.join(folder, name), encoding="utf-8") as f:
                    text = f.read().lower()
                loaded = json.dumps(json.loads(text)).lower()
                for n in needles:
                    if n:
                        self.assertNotIn(n.lower(), text, name)
                        self.assertNotIn(n.lower().replace("\\", "\\\\"), loaded, name)
            with open(os.path.join(folder, "latest.json"), encoding="utf-8") as f:
                self.assertIn("{home}", f.read())

    def test_names_are_replaced_as_whole_words_only(self):
        s = privacy.Scrubber(profile="", user="dev", host="data")
        self.assertEqual(s.text("device dev developer C:/x/Dev/y data-set metadata"),
                         "device {user} developer C:/x/{user}/y {host}-set metadata")

    def test_placeholders(self):
        with tempfile.TemporaryDirectory() as tmp:
            s = privacy.Scrubber({"corpus": os.path.join(tmp, "corpora"), "out": os.path.join(tmp, "work")},
                                 profile="", user="", host="")
            got = s({"argv": [os.path.join(tmp, "work", "a.7z"), os.path.join(tmp, "corpora").replace("\\", "/")]})
            self.assertEqual(got, {"argv": ["{out}\\a.7z", "{corpus}"]})


class JpegSetTest(unittest.TestCase):
    """The web JPEG set stands in for the CC0 photo set and is never called by the other word."""

    def web_doc(self):
        doc = make_doc()
        for r in doc["results"]:
            if r["corpus"] == "photos":
                r["corpus"] = "web-jpeg"
        doc["corpora"]["web-jpeg"] = dict(doc["corpora"].pop("photos"), title="Web JPEGs")
        return doc

    def test_cc0_photo_set(self):
        s = report.build(make_doc())
        self.assertEqual(s["stats"]["jpeg_saved"]["label"], "saved on the photo set, bit-exact")
        self.assertEqual(s["charts"]["size_photos"]["title"], "Photo set, 250.0 MB of JPEG")

    def test_web_jpegs_are_named_as_such(self):
        s = report.build(self.web_doc())
        self.assertEqual(s["stats"]["jpeg_saved"]["label"], "saved on web JPEGs, bit-exact")
        self.assertIn("corpus=web-jpeg", s["stats"]["jpeg_saved"]["source"])
        self.assertEqual(s["charts"]["size_photos"]["title"], "Web JPEGs, 250.0 MB")
        self.assertEqual(gate_of(s, "typed_speed_web-jpeg")["what"], "Web JPEGs")
        self.assertEqual(gate_of(s, "route_jpeg_web-jpeg")["result"], "pass")
        self.assertEqual(report.validate(s), [])
        # the word appears only inside the contract's fixed chart id
        text = json.dumps(s).lower().replace('"size_photos"', "")
        self.assertNotIn("photo", text)

    def test_missing_web_jpegs(self):
        doc = self.web_doc()
        doc["results"] = [r for r in doc["results"] if r["corpus"] != "web-jpeg"]
        s = report.build(doc)
        why = {o["id"]: o["why"] for o in s["omitted"]}
        self.assertIn("web JPEGs", why["jpeg_saved"])
        self.assertIn("web JPEGs", why["size_photos"])
        self.assertNotIn("photo", (why["jpeg_saved"] + why["size_photos"]).lower())

    def test_validator_rejects_the_wrong_word(self):
        s = report.build(self.web_doc())
        s["stats"]["jpeg_saved"]["label"] = "saved on the photo set, bit-exact"
        self.assertIn("the web JPEG set is called photos somewhere", report.validate(s))


class ValidateTest(unittest.TestCase):
    def test_problems_are_named(self):
        s = report.build(make_doc())
        s["gates"].pop(3)
        s["stats"]["made_up"] = dict(s["stats"]["exe_size"])
        del s["stats"]["exe_size"]
        s["tables"]["losses"]["rows"].append(["too", "short"])
        s["gates"][0]["status"] = "target missed"
        s["machine"] = "a CPU, 32 GB RAM, Windows 11 26200"
        problems = "\n".join(report.validate(s))
        for needle in ("one entry per PLAN.md 8 budget", "unknown stat id made_up", "exe_size is neither present nor",
                       "table losses has a row", "gate idle_memory has status", "logical processor count"):
            self.assertIn(needle, problems)

    def test_user_identity_is_a_problem(self):
        s = report.build(make_doc())
        s["tables"]["not_measured"]["rows"].append(["x", os.environ["USERPROFILE"] + "\\tool.exe", ""])
        self.assertIn("the document holds the user profile path, the user name or the computer name", report.validate(s))


class SampleTest(unittest.TestCase):
    def test_sample_is_generated_valid_and_complete(self):
        """stats.sample.json is what `bench.py report --sample` writes now, passes the checker a real
        stats.json passes, and holds every id the harness can emit."""
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "stats.sample.json")
            self.assertEqual(run_report(None, path, False, "", None, True), 0)
            self.assertEqual(run_report(None, path, True, "", None, True), 0)
            with open(path, encoding="utf-8") as f:
                sample = json.load(f)
        self.assertTrue(sample["sample"])
        self.assertEqual(report.validate(sample), [])
        self.assertEqual(set(sample["stats"]), set(report.STAT_IDS))
        self.assertEqual(set(sample["charts"]), set(report.CHART_IDS))
        self.assertEqual(set(sample["tables"]), set(report.TABLE_COLUMNS))
        self.assertEqual([g["id"] for g in sample["gates"]], report.BUDGET_IDS)
        self.assertEqual(sample["omitted"], [])
        real = report.build(make_doc())
        self.assertEqual(set(sample), set(real))
        for g, h in zip(sample["gates"], real["gates"]):
            self.assertEqual(set(g), set(h), g["id"])


if __name__ == "__main__":
    unittest.main()
