"""Placeholder results for bench/results/stats.sample.json (`bench.py report --sample`).

Every number here is made up. The file exists so that the README generator can be built and tested
before a real run: it goes through the same report code and the same validator as a real run, so it
holds every stat, chart, table and gate id the harness can emit. Nothing in it is a measurement.
"""

MB = 1_000_000
MIB = 1 << 20
JPEG = "photos"  # the CC0 photo set; see report.JPEG_SETS for the web JPEG set that stands in when it is missing

# id: (title, files, bytes, typed route)
CORPORA = {
    "silesia": ("Silesia", 12, 211_938_580, ""),
    JPEG: ("Photos", 39, 249_859_452, "jpeg"),
    "web-jpeg": ("Web JPEGs", 100, 8_100_000, "jpeg"),
    "office": ("Office", 200, 76_900_000, "deflate"),
    "screenshots": ("Screenshots", 60, 60_000_000, "png"),
    "web-png": ("Web PNG", 100, 39_000_000, "png"),
    "wav": ("WAV", 4, 90_600_000, "pcm"),
    "pdf": ("PDF", 100, 92_000_000, "deflate"),
    "bmp": ("BMP", 100, 36_000_000, "pixels"),
    "gzip": ("gzip", 12, 68_000_000, "deflate"),
    "versions": ("Versions folder", 10, 140_000_000, ""),
}


def side(wall, cpu, peak_mb, reps=3):
    walls = [wall, round(wall * 1.02, 4), round(wall * 0.99, 4)][:reps]
    return {"wall_s": walls, "wall_s_median": wall, "spread": 0.03 if reps == 3 else 0.0,
            "noisy": False, "quiet": True, "reps": reps, "busy_before": 0.01, "busy_during": 0.03,
            "cpu_s": [cpu] * reps, "cpu_s_median": cpu,
            "cpu_user_s": round(cpu / 2, 4), "cpu_kernel_s": round(cpu / 2, 4), "cpu_cycles": int(cpu * 4.2e9),
            "peak_working_set_bytes": int(peak_mb * MB * 0.9), "peak_commit_bytes": int(peak_mb * MB), "processes": 2}


def row(tool, corpus, preset, ratio, compress, extract, variant="", threads="default", **extra):
    """compress and extract are (wall seconds, CPU seconds, peak commit in MB). One-thread rows run once."""
    size = CORPORA[corpus][2]
    reps = 1 if threads == "t1" else 3
    r = {"tool": tool, "preset": preset, "variant": variant, "threads": threads, "corpus": corpus,
         "argv": ["{tools}/%s" % tool if tool != "compurr" else "{bin}/purr.exe", "..."],
         "status": "ok", "note": "", "roundtrip": "ok", "original_bytes": size,
         "compressed_bytes": int(size * ratio), "ratio": ratio,
         "compress": side(*compress, reps=reps), "decompress": side(*extract, reps=reps),
         "compress_busy_during": [0.02, 0.03, 0.01][:reps], "decompress_busy_during": [0.03, 0.02, 0.01][:reps]}
    if tool == "compurr":
        route = CORPORA[corpus][3] if variant != "notyped" and preset == "balanced" else ""
        r["routes"] = [{"route": route or "generic", "files": CORPORA[corpus][1], "bytes_in": size,
                        "bytes_out": int(size * ratio)}]
        r["fallbacks"] = 0
        r["typed_unit_max_ms"] = 1800 if route else 0
        r["purr_peak_commit_bytes"] = {"compress": int(compress[2] * MB) - 2 * MB,
                                       "decompress": int(extract[2] * MB) - 2 * MB}
        r["decode_need_bytes"] = 180 * MIB
    r.update(extra)
    return r


def typed_rows(corpus, ours, without, rival, pack_s, unpack_s):
    """Compurr with and without typed routes, Light, and 7-Zip Ultra on one typed corpus."""
    return [row("compurr", corpus, "balanced", ours, (pack_s, pack_s * 5, 240), (unpack_s, unpack_s * 4, 200), "verify"),
            row("compurr", corpus, "balanced", without, (pack_s / 2, pack_s * 3, 230), (unpack_s / 2, unpack_s * 2, 190),
                "notyped"),
            row("compurr", corpus, "light", min(0.99, without + 0.05), (pack_s / 10, pack_s / 5, 30),
                (unpack_s / 10, unpack_s / 5, 20), "verify"),
            row("7zip", corpus, "mx9", rival, (pack_s, pack_s * 4, 900), (unpack_s / 4, unpack_s / 4, 70))]


def doc():
    sil = "silesia"
    results = [
        row("compurr", sil, "balanced", 0.2118, (20.0, 37.6, 173), (4.6, 5.3, 180), "verify"),
        row("compurr", sil, "light", 0.3137, (0.5, 1.0, 24), (0.2, 0.4, 20), "verify"),
        row("compurr", sil, "balanced", 0.2118, (15.3, 32.0, 173), (4.6, 5.3, 180), "noverify"),
        row("compurr", sil, "balanced", 0.2118, (20.0, 37.6, 173), (4.6, 5.3, 180), "notyped"),
        row("compurr", sil, "balanced", 0.2090, (24.0, 44.0, 700), (5.2, 5.8, 400), "budget1g",
            decode_need_bytes=400 * MIB),
        row("compurr", sil, "balanced", 0.2118, (60.0, 37.0, 150), (9.0, 5.2, 120), "verify", "t1"),
        row("7zip", sil, "mx5", 0.2340, (14.0, 60.0, 1220), (0.75, 0.9, 70)),
        row("7zip", sil, "mx9", 0.2297, (49.0, 120.0, 2290), (1.3, 1.4, 70)),
        row("7zip", sil, "mx9-ppmd", 0.2267, (38.0, 38.0, 270), (38.0, 38.0, 270)),
        row("7zip", sil, "mx9-md4m", 0.2355, (20.0, 70.0, 360), (0.75, 0.9, 10)),
        row("zstd", sil, "l3", 0.3124, (1.4, 1.6, 73), (1.9, 0.6, 12)),
        row("zstd", sil, "l19", 0.2494, (51.0, 160.0, 440), (0.56, 0.5, 12)),
        row("zstd", sil, "l22-long27", 0.2467, (147.0, 150.0, 4170), (0.6, 0.5, 140)),
        row("xz", sil, "l6", 0.2336, (32.0, 110.0, 1210), (1.4, 1.5, 12)),
        row("xz", sil, "l9e", 0.2285, (113.0, 150.0, 2220), (2.2, 2.3, 70)),
        row("winrar", sil, "m5-solid", 0.2506, (7.4, 40.0, 600), (0.5, 1.2, 60)),
        row("bandizip", sil, "7z-l9", 0.2299, (48.0, 118.0, 720), (1.8, 1.9, 80)),
        row("bandizip", sil, "zip-l9", 0.3192, (5.0, 30.0, 12), (0.2, 0.3, 8)),
        row("wintar", sil, "zip", 0.3218, (5.7, 5.6, 3), (0.44, 0.4, 3)),
        row("compress-archive", sil, "optimal", 0.3219, (9.1, 9.0, 560), (1.6, 1.5, 300),
            note="includes PowerShell start-up"),
    ]
    results += typed_rows(JPEG, 0.78, 0.995, 0.99, 30.0, 9.0)
    results += typed_rows("web-jpeg", 0.80, 0.99, 0.985, 1.0, 0.3)
    results += typed_rows("office", 0.585, 0.935, 0.843, 9.0, 1.8)
    results += typed_rows("screenshots", 0.60, 0.83, 0.824, 20.0, 4.0)
    results += typed_rows("web-png", 0.80, 0.99, 0.985, 18.0, 4.0)
    results += typed_rows("wav", 0.39, 0.74, 0.735, 3.5, 0.7)
    results += typed_rows("pdf", 0.70, 0.85, 0.84, 12.0, 3.0)
    results += typed_rows("bmp", 0.30, 0.43, 0.42, 1.5, 0.5)
    results += typed_rows("gzip", 0.26, 0.99, 0.985, 9.0, 2.0)
    results += [row("compurr", "versions", "balanced", 0.3295, (18.0, 60.0, 240), (3.0, 4.0, 200), "verify"),
                row("7zip", "versions", "mx9", 0.1968, (30.0, 90.0, 1500), (0.6, 0.7, 70))]

    def idle(state, private, cpu_ms, redraws=0, **extra):
        return dict({"app": "compurr", "version": "0.1.0", "state": state, "settle_s": 90, "sample_s": 60.0,
                     "processes": 1, "valid": True, "attempts": 1, "redraws_during_sample": redraws,
                     "timer_arms_during_sample": 0, "timer_armed": 0, "private_working_set_bytes": private - 300_000,
                     "private_bytes": private, "working_set_bytes": private * 4, "cpu_seconds": cpu_ms / 1000,
                     "cpu_ms_per_minute": cpu_ms, "cpu_cycles": int(cpu_ms * 4.2e6), "io_write_bytes": 0,
                     "gpu_util_percent_mean": 0.0, "gpu_util_percent_max": 0.0, "gpu_dedicated_bytes": 0,
                     "dwm_gpu_util_percent_delta": 0.0, "threads": 1, "handles": 190, "gpu_modules_loaded": [],
                     "network_imports": []}, **extra)

    return {
        "schema": 1, "run_id": "2026-12-05T14-03-11Z",
        "machine": {"cpu": "AMD Ryzen 7 7800X3D 8-Core Processor", "cores": 8, "threads": 8,
                    "ram_bytes": 34359738368, "os": "Windows 11 Home 10.0.26200", "disk": "NVMe SSD"},
        "harness": {"python": "3.12.10", "reps": 3, "quick": False, "release_set": True, "complete": True,
                    "quiet": {"threshold": 0.125, "hold_s": 1, "wait_s": 60}, "missed_windows": 0},
        "build": {"version": "0.1.0", "purr_exe_sha256": "", "purr_exe_bytes": 2_656_256,
                  "compurr_exe_sha256": "", "compurr_exe_bytes": 3_390_464},
        "tools": {t: {"version": v, "exe": "", "sha256": "", "url": ""} for t, v in (
            ("7zip", "26.06"), ("zstd", "1.6.0"), ("xz", "5.8.4"), ("winrar", "7.23"), ("bandizip", "7.47"))},
        "corpora": {cid: {"title": title, "files": files, "bytes": size, "sha256": "", "licence": "", "recipe": "",
                          "typed": typed} for cid, (title, files, size, typed) in CORPORA.items()},
        "results": results,
        "idle": [idle("asleep", 2_260_000, 0.1), idle("tray", 2_140_000, 0.1),
                 # busy is sampled only while the job runs: 34 s here, 150 redraws, 0.16% of one core
                 idle("busy", 2_610_000, 93.0, 150, settle_s=5, sample_s=34.0, busy_span_s=34.0, cpu_seconds=0.0527,
                      processes=2),  # the app and its worker
                 idle("after_use", 2_300_000, 0.2, timer_armed=1, job_finished=True, worker_gone_s=0.02,
                      worker_processes_after_job=0, private_bytes_5s_after_job=2_400_000)],
        "startup": [{"app": "compurr", "runs": 15, "ms_to_visible_median": 14.2, "noisy": False}],
        "not_measured": [{"tool": "sometool", "why": "no console program that runs without installing it",
                          "cited": ""}],
    }
