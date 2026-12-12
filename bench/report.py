"""README data from a results file: bench/results/stats.json (CONTRACTS.md 13.2).

Every stat, chart and table comes from measured rows. A stat whose claim gate (PLAN.md section 9)
failed, or whose inputs are missing or noisy, is left out and listed in `omitted` with the reason.
`gates` has one entry for every budget of PLAN.md section 8, in the order of that table, each
`pass`, `fail` or `not measured`; `route_gates` has the route gates of section 9.

A speed is a wall-clock figure, so it judges a gate only when it is a clean median of 3 repetitions
that were all quiet (PLAN.md 12, CONTRACTS.md 13.1). Otherwise the gate is `not measured` and its
note gives the CPU seconds, which are recorded for every row whatever the machine was doing. A timing
planned as one run (one thread, or a long step) appears only in the tables. Sizes and memory need no
quiet window.
"""

import copy
import hashlib
import json
import math
import os

import privacy

MB = 1e6
MIB = 1 << 20
BUDGET = 256 * MIB

TITLES = {"compurr": "Compurr", "7zip": "7-Zip", "zstd": "zstd", "xz": "xz", "winrar": "WinRAR",
          "wintar": "Windows tar", "compress-archive": "Compress-Archive", "bandizip": "Bandizip"}
SETTINGS = {
    ("compurr", "balanced"): "Balanced", ("compurr", "light"): "Light",
    ("7zip", "mx5"): "-mx5", ("7zip", "mx9"): "-mx9", ("7zip", "mx9-ppmd"): "-mx9 -m0=PPMd",
    ("7zip", "mx9-md4m"): "-mx9 -md4m",
    ("zstd", "l3"): "-3", ("zstd", "l19"): "-19", ("zstd", "l22-long27"): "--ultra -22 --long=27",
    ("xz", "l6"): "-6", ("xz", "l9e"): "-9e",
    ("winrar", "m5-solid"): "-m5 -s", ("wintar", "zip"): "-a, zip", ("compress-archive", "optimal"): "Optimal",
    ("bandizip", "7z-l9"): "-fmt:7z -l:9", ("bandizip", "zip-l9"): "-fmt:zip -l:9",
}
VARIANTS = {"verify": "", "noverify": ", no verify", "notyped": ", no typed routes",
            "budget1g": ", written at 1 GiB"}
# The JPEG corpus is the CC0 photo set when it was measured. Otherwise it is the pinned web JPEG set,
# which is called "web JPEGs" in every label, description and title and never by the other word.
JPEG_SETS = {"photos": {"chart": "Photo set", "of": " of JPEG", "the": "the photo set"},
             "web-jpeg": {"chart": "Web JPEGs", "of": "", "the": "web JPEGs"}}
STAT_IDS = ["exe_size", "idle_memory", "idle_cpu", "job_memory", "silesia_ratio", "silesia_vs_7z_ultra",
            "ram_vs_7z_ultra", "jpeg_saved", "office_vs_7z_ultra", "screenshots_vs_7z_ultra", "wav_vs_7z_ultra",
            "extract_speed", "typed_cancel_worst"]
CHART_IDS = ["size_silesia", "size_photos", "size_office", "size_screenshots", "peak_ram", "idle_memory"]
TABLE_COLUMNS = {
    "full_results": ["Corpus", "Tool", "Setting", "Size", "% of original", "Compress", "Extract", "Peak memory"],
    "routes": ["Corpus", "Route", "Files", "Original", "Packed", "% of original"],
    "losses": ["Corpus", "Measure", "Compurr", "Best", "Best tool and setting"],
    "not_measured": ["Tool", "Why", "Published figure"],
    "cpu_seconds": ["Corpus", "Tool", "Setting", "Compress CPU", "Extract CPU", "Quiet window"],
}
# One id per row of the budget table in PLAN.md section 8, in its order.
BUDGET_IDS = ["idle_memory", "idle_memory_after_use", "idle_cpu", "idle_wakes", "gpu", "network_imports",
              "idle_disk_writes", "job_memory_compress", "job_memory_extract", "ui_during_job", "after_job",
              "compurr_exe_size", "purr_exe_size", "startup", "cancel_part_file", "typed_cancel_worst",
              "mascot_frame", "silesia_ratio", "silesia_speed_balanced", "silesia_speed_light",
              "silesia_extract_balanced", "silesia_extract_light", "busy_redraws", "typed_compress_speed",
              "typed_extract_speed"]
# PLAN.md 8, typed corpora with verify: (corpus, target, gate) in MB/s; "jpeg" stands for the run's JPEG set
TYPED_COMPRESS = [("office", 6, 2), ("pdf", 6, 2), ("gzip", 6, 2), ("jpeg", 6, 2), ("wav", 20, 8), ("bmp", 20, 8),
                  ("screenshots", 1.5, 0.5), ("web-png", 1.5, 0.5)]
TYPED_EXTRACT = [("jpeg", 20, 8), ("office", 30, 10)]
RESULTS = {"pass": "pass", "fail": "fail", "not_measured": "not measured"}
VS_7Z = {"office_vs_7z_ultra": ("office", 20, "Office set"), "screenshots_vs_7z_ultra": ("screenshots", 25, "screenshot set"),
         "wav_vs_7z_ultra": ("wav", 20, "WAV set")}
MEASURES = [("size", "Compressed size"), ("compress", "Compress time"), ("decompress", "Extract time"),
            ("memory", "Peak memory")]
SIDES = ("compress", "decompress")
SIDE_NAMES = {"compress": "compress", "decompress": "extract"}


# ---------------------------------------------------------------- formatting


def floor_to(x, digits):
    f = 10 ** digits
    return math.floor(x * f + 1e-9) / f


def fmt_size(b):
    if b >= 100 * MB:
        return "{:,.0f} MB".format(b / MB)
    if b >= MB:
        return "%.1f MB" % (b / MB)
    if b >= 1000:
        return "%.0f KB" % (b / 1000)
    return "%d B" % b


def fmt_mem(b):
    return "{:,.0f} MB".format(b / MB)


def fmt_time(s):
    """Two significant figures."""
    if s <= 0:
        return "0 s"
    if s >= 10:
        mag = 10 ** (int(math.floor(math.log10(s))) - 1)
        return "{:,.0f} s".format(round(s / mag) * mag)
    decimals = 1 - int(math.floor(math.log10(s)))
    return "%.*f s" % (decimals, s)


def fmt_pct(ratio):
    return "%.1f%%" % (ratio * 100)


# ---------------------------------------------------------------- rows


def ok(row):
    return bool(row) and row.get("status") == "ok" and row.get("roundtrip") == "ok"


def planned(t):
    """The repetitions planned for a timing (CONTRACTS.md 13.1 `reps`); an older file says it by its walls."""
    return t.get("reps", len(t.get("wall_s", [])))


def clean(row, side):
    """A timing that is not noisy and was quiet: the full results and losses tables show its wall time."""
    return ok(row) and side in row and not row[side].get("noisy", True) and row[side].get("quiet") is True


def timed(row, side):
    """A clean timing planned with 3 repetitions: only such a wall time judges a gate or feeds a stat."""
    return clean(row, side) and planned(row[side]) >= 3


def shipped(row):
    return row["tool"] == "compurr" and row.get("variant") == "verify" and row.get("threads") == "default" \
        and row.get("preset") in ("balanced", "light")


def find(doc, tool, corpus, preset, variant="", threads="default"):
    for r in doc.get("results", []):
        if (r["tool"], r["corpus"], r["preset"], r.get("variant", ""), r.get("threads", "default")) == \
                (tool, corpus, preset, variant, threads):
            return r
    return None


def tool_label(doc, tool):
    if tool == "compurr":
        v = (doc.get("build") or {}).get("version", "")
        return ("Compurr " + v).strip()
    title = TITLES.get(tool, tool)
    t = (doc.get("tools") or {}).get(tool) or {}
    if tool in ("wintar", "compress-archive"):
        return title
    return (title + " " + t.get("version", "")).strip()


def setting_label(row):
    s = SETTINGS.get((row["tool"], row["preset"]), row["preset"])
    if row["tool"] == "compurr":
        s += VARIANTS.get(row.get("variant", ""), "")
    if row.get("threads") == "t1":
        s += ", 1 thread"
    return s


def full_label(doc, row):
    return "%s %s" % (tool_label(doc, row["tool"]), setting_label(row))


def corpus_title(doc, cid):
    return ((doc.get("corpora") or {}).get(cid) or {}).get("title", cid)


def src(row, field):
    keys = ["tool=" + row["tool"], "preset=" + row["preset"]]
    if row.get("variant"):
        keys.append("variant=" + row["variant"])
    if row.get("threads", "default") != "default":
        keys.append("threads=" + row["threads"])
    keys.append("corpus=" + row["corpus"])
    return "results[%s].%s" % (",".join(keys), field)


def speed(row, side):
    return row["original_bytes"] / MB / row[side]["wall_s_median"]


def jpeg_set(doc):
    return "photos" if any(r["corpus"] == "photos" for r in doc.get("results", [])) else "web-jpeg"


def cpu_seconds(row, side):
    t = row[side]
    return t["cpu_s_median"] if "cpu_s_median" in t else t["cpu_user_s"] + t["cpu_kernel_s"]


def timing_problem(row, side):
    """Why a timing cannot judge a speed ("" when it can): PLAN.md 8 and 12."""
    if not row:
        return "no row"
    if not ok(row) or side not in row:
        return "the row failed"
    t = row[side]
    why = []
    if t.get("quiet") is False:
        seen = ["%.0f%% busy before the timing" % (t["busy_before"] * 100)] if t.get("busy_before") is not None else []
        seen += ["%.0f%% during it" % (t["busy_during"] * 100)] if t.get("busy_during") is not None else []
        why.append("not quiet" + (" (machine %s)" % ", ".join(seen) if seen else ""))
    elif t.get("quiet") is not True:  # an older run file: nothing says the timing had a quiet window
        why.append("no record of a quiet window")
    if planned(t) == 1 and len(t.get("wall_s", [])) == 1:
        why.append("planned as one run, which judges no gate")
    elif len(t.get("wall_s", [])) < 3:
        why.append("%d of 3 repetitions" % len(t.get("wall_s", [])))
    if t.get("spread", 0) > 0.10:
        why.append("spread %.0f%% over 10%%" % (t["spread"] * 100))
    if t.get("noisy", True) and not why:
        why.append("flagged noisy (development run)")
    return ", ".join(why)


def cancel_rows(doc):
    """The rows typed_cancel_worst reads: shipped Compurr rows (PLAN.md 12: every stat and gate reads only
    those) that passed and report typed_unit_max_ms."""
    return [r for r in doc.get("results", []) if shipped(r) and ok(r) and "typed_unit_max_ms" in r]


def read_timings(doc):
    """(row, side) of every timing a stat or gate reads (CONTRACTS.md 13.2), for the provisional rule: the
    Silesia speeds, the typed corpora speeds, extract_speed and typed_cancel_worst. Charts read no timings."""
    jpeg = jpeg_set(doc)
    pairs = [(find(doc, "compurr", "silesia", p, "verify"), side) for p in ("balanced", "light") for side in SIDES]
    for table, side in ((TYPED_COMPRESS, "compress"), (TYPED_EXTRACT, "decompress")):
        pairs += [(find(doc, "compurr", jpeg if cid == "jpeg" else cid, "balanced", "verify"), side)
                  for cid, _, _ in table]
    pairs += [(r, "compress") for r in cancel_rows(doc)]
    out, seen = [], set()
    for r, side in pairs:  # a failed or missing row is a failed or unmeasured gate, not a noisy timing
        if ok(r) and side in r and (id(r), side) not in seen:
            seen.add((id(r), side))
            out.append((r, side))
    return out


def cpu_note(row, side):
    cpu = cpu_seconds(row, side)
    per = " (%.1f MB per CPU second)" % (row["original_bytes"] / MB / cpu) if cpu > 0 else ""
    return "CPU %s%s" % (fmt_time(cpu), per)


# ---------------------------------------------------------------- stats


class Out:
    def __init__(self):
        self.stats, self.charts, self.omitted = {}, {}, []

    def stat(self, sid, value, unit, text, label, source):
        self.stats[sid] = {"value": value, "unit": unit, "text": text, "label": label, "source": source}

    def omit(self, sid, why):
        self.omitted.append({"id": sid, "why": why})


def idle_record(doc, state):
    return next((r for r in doc.get("idle", []) if r.get("app") == "compurr" and r.get("state") == state), None)


def build_stats(doc, out):
    b = doc.get("build") or {}
    exe = b.get("compurr_exe_bytes", 0)
    if not exe:
        out.omit("exe_size", "missing: no compurr.exe in the build block")
    elif exe / MB > 3.5:
        out.omit("exe_size", "gate failed: %.2f MB > 3.5 MB" % (exe / MB))
    else:
        v = round(exe / MB, 1)
        out.stat("exe_size", v, "MB", "%.1f MB" % v, "one exe, no installer", "build.compurr_exe_bytes")

    rec = idle_record(doc, "asleep")
    if not rec:
        out.omit("idle_memory", "missing: no idle record for state asleep")
        out.omit("idle_cpu", "missing: no idle record for state asleep")
    elif not rec.get("valid"):
        why = "invalid: the app's redraw or timer counters moved during %d attempts" % rec.get("attempts", 0)
        if "redraws_during_sample" not in rec:
            why = "failed: no sample in %d attempts (%s)" % (rec.get("attempts", 0), rec.get("note", ""))
        out.omit("idle_memory", why)
        out.omit("idle_cpu", why)
    else:
        mem = rec["private_bytes"] / MB
        if mem > 4.0:
            out.omit("idle_memory", "gate failed: %.2f MB > 4.0 MB" % mem)
        else:
            out.stat("idle_memory", round(mem, 1), "MB", "%.1f MB" % mem, "private memory while Loaf sleeps",
                     "idle[app=compurr,state=asleep].private_bytes")
        cpu = rec["cpu_ms_per_minute"]
        if cpu > 10:
            out.omit("idle_cpu", "gate failed: %.1f ms > 10 ms per minute" % cpu)
        else:
            out.stat("idle_cpu", round(cpu, 1), "ms", "%.1f ms" % cpu, "CPU time per idle minute",
                     "idle[app=compurr,state=asleep].cpu_ms_per_minute")

    bal = find(doc, "compurr", "silesia", "balanced", "verify")
    z9 = find(doc, "7zip", "silesia", "mx9")
    if not ok(bal):
        why = "missing: no Compurr Balanced row with a passing round trip on Silesia"
        for sid in ("job_memory", "silesia_ratio", "silesia_vs_7z_ultra", "ram_vs_7z_ultra", "extract_speed"):
            out.omit(sid, why)
    else:
        peak = bal["compress"]["peak_commit_bytes"]
        out.stat("job_memory", round(peak / MB), "MB", fmt_mem(peak), "peak memory packing Silesia, Balanced",
                 src(bal, "compress.peak_commit_bytes"))
        out.stat("silesia_ratio", round(bal["ratio"] * 100, 1), "%", fmt_pct(bal["ratio"]),
                 "Silesia, Balanced, % of original", src(bal, "ratio"))
        if not ok(z9):
            out.omit("silesia_vs_7z_ultra", "missing: no 7-Zip -mx9 row on Silesia")
            out.omit("ram_vs_7z_ultra", "missing: no 7-Zip -mx9 row on Silesia")
        else:
            gain = (1 - bal["compressed_bytes"] / z9["compressed_bytes"]) * 100
            if gain < 5:
                out.omit("silesia_vs_7z_ultra", "gate failed: %.1f%% < 5%%" % gain)
            else:
                v = floor_to(gain, 1)
                out.stat("silesia_vs_7z_ultra", v, "%", "%.1f%%" % v, "smaller than %s on Silesia" % full_label(doc, z9),
                         src(z9, "compressed_bytes"))
            times = z9["compress"]["peak_commit_bytes"] / peak
            if times < 4:
                out.omit("ram_vs_7z_ultra", "gate failed: %.1fx < 4x" % times)
            else:
                out.stat("ram_vs_7z_ultra", round(times, 1), "x", "%dx" % floor_to(times, 0),
                         "less peak memory than %s on Silesia" % full_label(doc, z9), src(z9, "compress.peak_commit_bytes"))
        if not timed(bal, "decompress"):
            out.omit("extract_speed", "noisy: Silesia Balanced extract, %s" % timing_problem(bal, "decompress"))
        else:
            v = speed(bal, "decompress")
            out.stat("extract_speed", round(v, 1), "MB/s", "%s MB/s" % ("%.0f" % v if v >= 10 else "%.1f" % v),
                     "Silesia extract, Balanced, MB/s of original data", src(bal, "decompress.wall_s_median"))

    jpeg = jpeg_set(doc)
    ph = find(doc, "compurr", jpeg, "balanced", "verify")
    if not ok(ph):
        out.omit("jpeg_saved", "missing: no Compurr Balanced row with a passing round trip on %s"
                 % JPEG_SETS[jpeg]["the"])
    else:
        saved = (1 - ph["ratio"]) * 100
        if saved < 15:
            out.omit("jpeg_saved", "gate failed: %.1f%% < 15%%" % saved)
        else:
            out.stat("jpeg_saved", int(floor_to(saved, 0)), "%", "%d%%" % floor_to(saved, 0),
                     "saved on %s, bit-exact" % JPEG_SETS[jpeg]["the"], src(ph, "ratio"))

    for sid, (cid, gate, name) in VS_7Z.items():
        c = find(doc, "compurr", cid, "balanced", "verify")
        z = find(doc, "7zip", cid, "mx9")
        if not ok(c) or not ok(z):
            out.omit(sid, "missing: needs Compurr Balanced and 7-Zip -mx9 rows with passing round trips on %s" % cid)
            continue
        gain = (1 - c["compressed_bytes"] / z["compressed_bytes"]) * 100
        if gain < gate:
            out.omit(sid, "gate failed: %.1f%% < %d%%" % (gain, gate))
        else:
            out.stat(sid, int(floor_to(gain, 0)), "%", "%d%%" % floor_to(gain, 0),
                     "smaller than %s on the %s" % (full_label(doc, z), name), src(z, "compressed_bytes"))

    units = [r for r in cancel_rows(doc) if timed(r, "compress")]
    if not units:
        out.omit("typed_cancel_worst", "missing: purr --json reports no typed_unit_max_ms on a non-noisy row")
    else:
        top = max(units, key=lambda r: r["typed_unit_max_ms"])
        v = round(top["typed_unit_max_ms"] / 1000, 1)
        out.stat("typed_cancel_worst", v, "s", "%.1f s" % v,
                 "longest typed unit measured (cancel waits this long at most)", src(top, "typed_unit_max_ms"))


# ---------------------------------------------------------------- charts


def build_charts(doc, out):
    jpeg = jpeg_set(doc)
    corpora = {"size_silesia": ("silesia", "Silesia corpus", ""),
               "size_photos": (jpeg, JPEG_SETS[jpeg]["chart"], JPEG_SETS[jpeg]["of"]),
               "size_office": ("office", "Office set", " of DOCX and XLSX"),
               "size_screenshots": ("screenshots", "Screenshot set", " of PNG")}
    for chart_id, (cid, name, of) in corpora.items():
        rows = [r for r in doc.get("results", []) if r["corpus"] == cid and ok(r) and r.get("threads") == "default"
                and (r["tool"] != "compurr" or shipped(r))]
        ours = [r for r in rows if r["tool"] == "compurr"]
        if not ours or len(ours) == len(rows):
            out.omit(chart_id, "missing: needs a Compurr row and a competitor row with passing round trips on %s"
                     % (JPEG_SETS[cid]["the"] if cid in JPEG_SETS else cid))
            continue
        info = (doc.get("corpora") or {}).get(cid, {})
        out.charts[chart_id] = {
            "title": "%s, %.1f MB%s" % (name, info.get("bytes", rows[0]["original_bytes"]) / MB, of),
            "unit": "% of original", "lower_is_better": True,
            "note": "%d files; each bar names the exact setting that was run" % info.get("files", 0),
            "rows": [{"label": full_label(doc, r), "value": round(r["ratio"] * 100, 2), "text": fmt_pct(r["ratio"]),
                      "ours": r["tool"] == "compurr"}
                     for r in sorted(rows, key=lambda r: (r["ratio"], full_label(doc, r)))]}

    rows = [r for r in doc.get("results", []) if r["corpus"] == "silesia" and ok(r) and r.get("threads") == "default"
            and (r["tool"] != "compurr" or shipped(r))]
    if not any(r["tool"] == "compurr" for r in rows):
        out.omit("peak_ram", "missing: no Compurr row with a passing round trip on Silesia")
    else:
        rows.sort(key=lambda r: (r["compress"]["peak_commit_bytes"], full_label(doc, r)))
        out.charts["peak_ram"] = {
            "title": "Peak memory while compressing Silesia", "unit": "MB", "lower_is_better": True,
            "note": "peak commit of the whole process tree, from the Job Object; default thread count of each tool",
            "rows": [{"label": full_label(doc, r), "value": round(r["compress"]["peak_commit_bytes"] / MB),
                      "text": fmt_mem(r["compress"]["peak_commit_bytes"]), "ours": r["tool"] == "compurr"}
                     for r in rows]}

    states = [idle_record(doc, s) for s in ("asleep", "tray", "busy")]
    # a busy record without its span was sampled past the end of the job: not a value "while busy"
    states = [r for r in states if r and r.get("valid") and (r["state"] != "busy" or r.get("busy_span_s"))]
    if not states:
        if not any(o["id"] == "idle_memory" for o in out.omitted):
            out.omit("idle_memory", "missing: no valid idle record")
    else:
        out.charts["idle_memory"] = {
            "title": "Compurr at rest", "unit": "MB of private memory", "lower_is_better": True,
            "note": "private bytes of compurr.exe in its three states (busy: the median while the job ran); "
                    "the worker process exists only while busy",
            "rows": [{"label": r["state"], "value": round(r["private_bytes"] / MB, 1),
                      "text": "%.1f MB" % (r["private_bytes"] / MB), "ours": True} for r in states]}


# ---------------------------------------------------------------- tables


def corpus_order(doc):
    seen = []
    for r in doc.get("results", []):
        if r["corpus"] not in seen:
            seen.append(r["corpus"])
    return seen


def time_cell(row, side):
    """A wall time, or "noisy"; a timing planned as one run says so (CONTRACTS.md 13.1)."""
    if side not in row:
        return ""
    text = fmt_time(row[side]["wall_s_median"]) if clean(row, side) else "noisy"
    return text + " (1 run)" if planned(row[side]) == 1 else text


def full_results(doc):
    rows = []
    for r in doc.get("results", []):
        if ok(r):
            rows.append([corpus_title(doc, r["corpus"]), tool_label(doc, r["tool"]), setting_label(r),
                         fmt_size(r["compressed_bytes"]), fmt_pct(r["ratio"]), time_cell(r, "compress"),
                         time_cell(r, "decompress"), fmt_mem(r["compress"]["peak_commit_bytes"])])
        else:
            why = "round trip failed" if r.get("roundtrip") == "failed" else "failed"
            rows.append([corpus_title(doc, r["corpus"]), tool_label(doc, r["tool"]), setting_label(r),
                         why, "", "", "", ""])
    return {"columns": TABLE_COLUMNS["full_results"], "rows": rows}


def cpu_table(doc):
    """CPU seconds of every row, published whatever the machine was doing (PLAN.md 12)."""
    rows = []
    for r in doc.get("results", []):
        if ok(r):
            quiet = [r[side].get("quiet") for side in ("compress", "decompress")]
            rows.append([corpus_title(doc, r["corpus"]), tool_label(doc, r["tool"]), setting_label(r),
                         fmt_time(cpu_seconds(r, "compress")), fmt_time(cpu_seconds(r, "decompress")),
                         "yes" if all(quiet) else "no" if None not in quiet else "not recorded"])
    return {"columns": TABLE_COLUMNS["cpu_seconds"], "rows": rows}


def routes_table(doc):
    rows = []
    for r in doc.get("results", []):
        if not (shipped(r) and r["preset"] == "balanced" and ok(r)):
            continue
        for rt in r.get("routes", []):
            pct = fmt_pct(rt["bytes_out"] / rt["bytes_in"]) if rt.get("bytes_in") else ""
            rows.append([corpus_title(doc, r["corpus"]), rt["route"], str(rt.get("files", 0)),
                         fmt_size(rt.get("bytes_in", 0)), fmt_size(rt.get("bytes_out", 0)), pct])
    return {"columns": TABLE_COLUMNS["routes"], "rows": rows}


def measure(row, m):
    """(value, text) of one loss measure, or None when the row cannot take part."""
    if not ok(row):
        return None
    if m == "size":
        return row["compressed_bytes"], fmt_size(row["compressed_bytes"])
    if m == "memory":
        return row["compress"]["peak_commit_bytes"], fmt_mem(row["compress"]["peak_commit_bytes"])
    if not clean(row, m):  # a noisy timing takes no part in the losses (CONTRACTS.md 13.2)
        return None
    return row[m]["wall_s_median"], time_cell(row, m)


def losses_table(doc):
    """CONTRACTS.md 13.2: every corpus and measure where a competitor beats a shipped Compurr setting."""
    rows = []
    results = doc.get("results", [])
    for cid in corpus_order(doc):
        here = [r for r in results if r["corpus"] == cid]
        rivals = [r for r in here if r["tool"] != "compurr"]
        for preset in ("balanced", "light"):
            ours = next((r for r in here if shipped(r) and r["preset"] == preset), None)
            if ours is None:
                continue
            name = SETTINGS[("compurr", preset)]
            for m, label in MEASURES:
                cands = [(measure(r, m), r) for r in rivals]
                cands = [(v, r) for v, r in cands if v is not None]
                if not cands:
                    continue
                (best, best_text), best_row = min(cands, key=lambda c: (c[0][0], full_label(doc, c[1])))
                mine = measure(ours, m)
                if not ok(ours):
                    rows.append([corpus_title(doc, cid), label, "%s: failed" % name, best_text, full_label(doc, best_row)])
                elif mine is not None and best < mine[0]:
                    rows.append([corpus_title(doc, cid), label, "%s: %s" % (name, mine[1]), best_text,
                                 full_label(doc, best_row)])
    return {"columns": TABLE_COLUMNS["losses"], "rows": rows}


def not_measured_table(doc):
    return {"columns": TABLE_COLUMNS["not_measured"],
            "rows": [[TITLES.get(n["tool"], n["tool"]), n["why"], n.get("cited", "")]
                     for n in doc.get("not_measured", [])]}


# ---------------------------------------------------------------- gates (PLAN.md sections 8 and 9)


def judge(gid, what, value, target, limit, fmt="%s", higher=False, text=None, note="", needs_quiet=False):
    """One measurement against its target and its gate.

    `value` None means not measured, and `note` says why. `limit` None is a figure that is reported
    and not gated. `target` and `limit` are numbers shown through `fmt`, or ready text for a budget
    with no single number. A missed target with a passed gate is `pass` with `target_met` false.
    """
    def better(a, b):
        return a >= b if higher else a <= b

    def show(x):
        return x if isinstance(x, str) else fmt % x

    if value is None:
        status, met = "not_measured", None
    else:
        status = "pass" if limit is None or isinstance(limit, str) or better(value, limit) else "fail"
        met = None if isinstance(target, str) else bool(better(value, target))
    return {"id": gid, "what": what, "value": "" if value is None else text or fmt % value,
            "target": show(target), "gate": "none: reported, not gated" if limit is None else show(limit),
            "higher_is_better": higher, "needs_quiet": needs_quiet,
            "status": status, "result": RESULTS[status], "target_met": met, "note": note}


def group(gid, what, parts, note=""):
    """A budget with several measurements: it fails when one part fails and passes only when all do."""
    states = [p["status"] for p in parts]
    status = "fail" if "fail" in states else "not_measured" if "not_measured" in states else "pass"
    met = [p["target_met"] for p in parts]
    return {"id": gid, "what": what,
            "value": "%d of %d parts pass, %d fail, %d not measured" % (
                states.count("pass"), len(parts), states.count("fail"), states.count("not_measured")),
            "target": "see parts", "gate": "see parts", "higher_is_better": parts[0]["higher_is_better"],
            "needs_quiet": any(p["needs_quiet"] for p in parts),
            "status": status, "result": RESULTS[status], "target_met": None if None in met else all(met),
            "note": note, "parts": parts}


def speed_entry(gid, what, row, side, target, limit):
    """A speed in MB of original data per second of wall time. Judged only on a clean timing."""
    why = timing_problem(row, side)
    cpu = cpu_note(row, side) if ok(row) and side in row else ""
    if why:
        return judge(gid, what, None, target, limit, "%.1f MB/s", higher=True, needs_quiet=True,
                     note="; ".join(x for x in (why, cpu) if x))
    return judge(gid, what, speed(row, side), target, limit, "%.1f MB/s", higher=True, needs_quiet=True, note=cpu)


def extract_memory(gid, what, rows, doc):
    """Peak commit of extraction against max(budget, the archive's stated need), gate x 1.10."""
    worst = unknown = None
    for r in rows:
        peak, need = r["decompress"]["peak_commit_bytes"], r.get("decode_need_bytes")
        if need is None and peak > BUDGET:
            unknown = unknown or r
            continue
        lim = max(BUDGET, need or 0)
        if worst is None or peak / lim > worst[0]:
            worst = (peak / lim, peak, lim, r)
    if unknown:
        return judge(gid, what, None, 256.0, 281.6, "%.1f MiB", note=(
            "%.0f MiB on %s, and purr x --json reports no decode_need_bytes, so the limit is unknown"
            % (unknown["decompress"]["peak_commit_bytes"] / MIB, corpus_title(doc, unknown["corpus"]))))
    if not worst:
        return judge(gid, what, None, 256.0, 281.6, "%.1f MiB", note="no Compurr row")
    _, peak, lim, r = worst
    need = r.get("decode_need_bytes")
    return judge(gid, what, peak / MIB, lim / MIB, lim * 1.10 / MIB, "%.1f MiB", note="closest to its limit: %s, %s; %s" % (
        corpus_title(doc, r["corpus"]), setting_label(r),
        "stated need %.0f MiB" % (need / MIB) if need is not None else "no decode_need_bytes reported"))


def build_gates(doc):
    """One entry per budget of PLAN.md section 8, in the order of BUDGET_IDS."""
    results = doc.get("results", [])
    idle = {r.get("state"): r for r in doc.get("idle", []) if r.get("app") == "compurr"}
    b = doc.get("build") or {}

    def valid(state):
        r = idle.get(state)
        if state == "busy" and r and not r.get("busy_span_s"):
            return None
        return r if r and r.get("valid") else None

    def no_sample(state):
        r = idle.get(state)
        if not r:
            return "no idle record for state %s" % state
        if state == "busy" and "sample_s" not in r:
            return "no busy sample in %d attempts: the probe failed (see the idle record's note)" % r.get("attempts", 0)
        if state == "busy" and "busy_span_s" not in r:
            return ("the busy record does not say how long the job ran (busy_span_s): its sample ran on after "
                    "the job, so it is not a value over a job")
        if state == "busy":
            return "no valid busy sample in %d attempts: the job ran for %.1f s of the last one, too short to judge" % (
                r.get("attempts", 0), r["busy_span_s"])
        return "no valid %s sample in %d attempts" % (state, r.get("attempts", 0))

    g = []
    asleep, used, busy = valid("asleep"), valid("after_use"), valid("busy")
    g.append(judge("idle_memory", "private bytes, Loaf asleep", asleep and asleep["private_bytes"] / MB, 2.5, 4.0,
                   "%.2f MB", note="" if asleep else no_sample("asleep")))
    g.append(group("idle_memory_after_use", "private bytes 60 s after use", [
        judge("idle_memory_after_job", "after a finished job", used and used["private_bytes"] / MB, 2.5, 4.0,
              "%.2f MB", note="" if used else no_sample("after_use")),
        judge("idle_memory_after_dialogs", "after a file picker, the About dialog, a result dialog and a pill click",
              None, 2.5, 4.0, "%.2f MB", note="not measured by this harness: the integration run drives these "
                                               "through the app and reads the private bytes itself")]))
    g.append(judge("idle_cpu", "CPU milliseconds per 60 s, Loaf asleep", asleep and asleep["cpu_ms_per_minute"],
                   2, 10, "%.2f ms", note="" if asleep else no_sample("asleep")))
    rec = idle.get("asleep")
    what = "redraws, timer arms and armed timers, Loaf asleep"
    if rec and "redraws_during_sample" in rec:
        n = rec["redraws_during_sample"] + rec["timer_arms_during_sample"] + rec["timer_armed"]
        g.append(judge("idle_wakes", what, n, 0, 0, "%d", text="%d redraws, %d timer arms, %d armed" % (
            rec["redraws_during_sample"], rec["timer_arms_during_sample"], rec["timer_armed"])))
    else:
        g.append(judge("idle_wakes", what, None, 0, 0, "%d", note=no_sample("asleep")))
    probed = [r for r in idle.values() if "gpu_modules_loaded" in r]
    what = "GPU modules loaded and dedicated GPU memory, every probed state"
    if probed:
        mods = sorted({m for r in probed for m in r["gpu_modules_loaded"]})
        mem = max(r.get("gpu_dedicated_bytes", 0) for r in probed)
        g.append(judge("gpu", what, len(mods) + bool(mem), 0, 0, "%d",
                       text="modules: %s; dedicated GPU memory %d bytes" % (", ".join(mods) or "none", mem)))
        net = sorted({n for r in probed for n in r.get("network_imports", [])})
        g.append(judge("network_imports", "socket API imports of compurr.exe", len(net),
                       "none beyond what the Rust standard library forces", None, text=", ".join(net) or "none"))
    else:
        g.append(judge("gpu", what, None, 0, 0, "%d", note="no idle record"))
        g.append(judge("network_imports", "socket API imports of compurr.exe", None,
                       "none beyond what the Rust standard library forces", None, note="no idle record"))
    still = [r for s, r in idle.items() if s in ("asleep", "tray") and "io_write_bytes" in r]
    g.append(judge("idle_disk_writes", "bytes written while idle (asleep, tray)",
                   max(r["io_write_bytes"] for r in still) if still else None, 0, 0, "%d bytes",
                   note="" if still else "no idle record for state asleep or tray"))

    ours = [r for r in results if r["tool"] == "compurr" and ok(r) and r.get("variant") != "budget1g"]
    big = [r for r in results if r["tool"] == "compurr" and ok(r) and r.get("variant") == "budget1g"]
    top = max(ours, key=lambda r: r["compress"]["peak_commit_bytes"]) if ours else None
    g.append(judge("job_memory_compress", "worker peak commit while compressing at the 256 MiB budget",
                   top and top["compress"]["peak_commit_bytes"] / MIB, 256.0, 281.6, "%.1f MiB",
                   note="largest: %s, %s" % (corpus_title(doc, top["corpus"]), setting_label(top)) if top
                   else "no Compurr row with a passing round trip"))
    g.append(group("job_memory_extract", "worker peak commit while extracting", [
        extract_memory("job_memory_extract_same_budget", "archives written at 256 MiB", ours, doc),
        extract_memory("job_memory_extract_1g", "an archive written at 1 GiB, extracted at 256 MiB", big, doc)]))
    # bench.py samples the busy state only while the job runs, so every busy value is over busy_span_s
    span = "over %.1f s of a running job" % busy["busy_span_s"] if busy else no_sample("busy")
    pct = busy and busy["cpu_ms_per_minute"] / 600.0
    g.append(group("ui_during_job", "UI process while a job runs", [
        judge("ui_cpu_busy", "CPU, % of one core, while the job ran", pct, 1, 3, "%.2f%%", note=span),
        judge("ui_memory_busy", "private bytes, median while the job ran (idle gate plus 1 MB)",
              busy and busy["private_bytes"] / MB, 5.0, 5.0, "%.2f MB", note=span)]))
    after = used if used and "worker_gone_s" in used else None
    g.append(group("after_job", "after a job", [
        judge("worker_gone", "seconds until the worker process was gone", after and after["worker_gone_s"], 1, 1,
              "%.2f s", note="" if after else no_sample("after_use")),
        judge("ui_memory_after_job", "UI process private bytes 5 s after the job",
              after and after["private_bytes_5s_after_job"] / MB, 4.0, 4.0, "%.2f MB",
              note="" if after else no_sample("after_use"))]))
    for exe, target, limit in (("compurr", 3.0, 3.5), ("purr", 2.6, 3.0)):
        n = b.get(exe + "_exe_bytes", 0)
        g.append(judge(exe + "_exe_size", "%s.exe file size" % exe, n / MB if n else None, target, limit, "%.2f MB",
                       text="%.2f MB (%s bytes)" % (n / MB, format(n, ",")),
                       note="" if n else "no %s.exe in the run's binary folder" % exe))
    st = next((x for x in doc.get("startup", []) if x.get("app") == "compurr"), None)
    usable = st and st.get("runs") and not st.get("noisy")
    g.append(judge("startup", "milliseconds from process creation to visible Loaf, median of 15 launches",
                   st["ms_to_visible_median"] if usable else None, 30, 100, "%.1f ms", needs_quiet=True,
                   note="" if usable else "no startup record" if not st else
                   "noisy: not every launch got a quiet window and a time (%d launches timed)" % st.get("runs", 0)))
    g.append(judge("cancel_part_file", "seconds from cancel to the part file gone", None, "1 s", "2 s",
                   note="not measured by this harness: the engine's own test covers it; bench.py has no cancel probe"))
    units = cancel_rows(doc)
    usable = [r for r in units if timed(r, "compress")]
    what = "longest typed unit, seconds (cancel to worker stopped waits this long at most)"
    if usable:
        top = max(usable, key=lambda r: r["typed_unit_max_ms"])
        g.append(judge("typed_cancel_worst", what, top["typed_unit_max_ms"] / 1000, "reported, not gated", None, "%.1f s",
                       needs_quiet=True, note="on %s, %s" % (corpus_title(doc, top["corpus"]), setting_label(top))))
    else:
        g.append(judge("typed_cancel_worst", what, None, "reported, not gated", None, needs_quiet=True, note=(
            "purr c --json reports typed_unit_max_ms, but no row that has it was timed in a quiet window" if units
            else "purr c --json reports no typed_unit_max_ms")))
    g.append(judge("mascot_frame", "milliseconds to draw one mascot frame, 128 DIP body", None,
                   "1 ms at 171 px, 3 ms at 341 px", "3 ms at 171 px, 8 ms at 341 px",
                   note="not measured by this harness: the mascot crate's release timing test, which only "
                        "integration and release run, measures it"))

    bal = find(doc, "compurr", "silesia", "balanced", "verify")
    light = find(doc, "compurr", "silesia", "light", "verify")
    g.append(judge("silesia_ratio", "Silesia, Balanced, % of original", bal["ratio"] * 100 if ok(bal) else None,
                   21.5, 22.0, "%.2f%%", note="" if ok(bal) else "no Compurr Balanced row with a passing round trip"))
    g.append(speed_entry("silesia_speed_balanced", "Silesia, Balanced, end to end with verify", bal, "compress", 8, 4))
    g.append(speed_entry("silesia_speed_light", "Silesia, Light, end to end with verify", light, "compress", 100, 50))
    g.append(speed_entry("silesia_extract_balanced", "Silesia extract, Balanced", bal, "decompress", 30, 10))
    g.append(speed_entry("silesia_extract_light", "Silesia extract, Light", light, "decompress", 200, 100))
    rate = busy["redraws_during_sample"] / busy["busy_span_s"] if busy else None
    g.append(judge("busy_redraws", "Loaf redraws a second, averaged over the time the job ran", rate,
                   "4 pose changes a second, ring redraws on 1/64 turn", 6, "%.2f a second", note=span))

    def typed(prefix, table, side):
        parts = []
        for cid, target, limit in table:
            cid = jpeg_set(doc) if cid == "jpeg" else cid
            name = JPEG_SETS[cid]["chart"] if cid in JPEG_SETS else corpus_title(doc, cid)
            parts.append(speed_entry("%s_%s" % (prefix, cid), name,
                                     find(doc, "compurr", cid, "balanced", "verify"), side, target, limit))
        return parts

    g.append(group("typed_compress_speed", "typed corpora, Balanced, end to end with verify",
                   typed("typed_speed", TYPED_COMPRESS, "compress")))
    g.append(group("typed_extract_speed", "typed corpora, extract, Balanced",
                   typed("typed_extract", TYPED_EXTRACT, "decompress")))
    return g


def build_route_gates(doc):
    """PLAN.md section 9: a typed route stays on only if its corpus comes out at least 3% smaller than
    with --no-typed, every round trip passes and the peak stays inside the budget."""
    g = []
    for cid, info in (doc.get("corpora") or {}).items():
        route = info.get("typed")
        if not route:
            continue
        on = find(doc, "compurr", cid, "balanced", "verify")
        off = find(doc, "compurr", cid, "balanced", "notyped")
        gid = "route_%s_%s" % (route, cid)
        what = "route %s on %s: %% smaller than --no-typed" % (route, corpus_title(doc, cid))
        if on and on.get("roundtrip") == "failed":
            e = judge(gid, what, None, 3, 3, "%.1f%%", higher=True, note="the round trip failed with typed routes on")
            e.update(status="fail", result=RESULTS["fail"], value="round trip failed")
        elif not (ok(on) and ok(off)):
            e = judge(gid, what, None, 3, 3, "%.1f%%", higher=True,
                      note="needs Balanced and notyped rows with passing round trips")
        else:
            gain = (1 - on["compressed_bytes"] / off["compressed_bytes"]) * 100
            e = judge(gid, what, gain, 3, 3, "%.1f%%", higher=True)
            peak = on["compress"]["peak_commit_bytes"]
            if peak > BUDGET * 1.10:
                e.update(status="fail", result=RESULTS["fail"],
                         note="peak commit %.0f MiB is over the budget" % (peak / MIB))
        g.append(e)
    return g


# ---------------------------------------------------------------- document


def machine_line(m):
    os_name = m.get("os", "")
    parts = os_name.split()
    short = " ".join(parts[:2] + [parts[-1].split(".")[-1]]) if len(parts) >= 3 else os_name
    logical = ", %d logical processors" % m["threads"] if m.get("threads") else ""
    return "%s%s, %d GB RAM, %s" % (m.get("cpu", ""), logical, round(m.get("ram_bytes", 0) / 2 ** 30), short)


def short_runs_noisy(doc):
    """PLAN.md 12: timings are medians of 3. A run with fewer repetitions (run --quick) yields only
    noisy timings, whatever its rows say."""
    h = doc.get("harness") or {}
    if h.get("reps", 0) >= 3 and not h.get("quick"):
        return doc
    doc = copy.deepcopy(doc)
    for r in doc.get("results", []):
        for side in ("compress", "decompress"):
            if side in r:
                r[side]["noisy"] = True
    return doc


def provisional_why(doc):
    """Why the numbers of a run are development data and not README data ("" for a release run).

    CONTRACTS.md 13.2: the file is provisional when the run was not a full release set, or when a timing
    that a stat, chart or gate reads is noisy or not quiet. A noisy timing that only the tables show does
    not make it provisional. `doc` has been through short_runs_noisy."""
    h = doc.get("harness") or {}
    why = []
    if h.get("quick"):
        why.append("a --quick development run")
    if h.get("reps", 0) < 3:
        why.append("%d of 3 repetitions" % h.get("reps", 0))
    if h.get("complete") is False:
        why.append("the run was interrupted and is not finished")
    if not h.get("release_set"):
        why.append("not the release set of corpora and thread classes")
    read = read_timings(doc)
    bad = [(r, side) for r, side in read if not timed(r, side)]
    if bad:
        r, side = bad[0]
        why.append("%d of %d timings that a stat or gate reads are noisy or not quiet (first: %s, %s, %s: %s)" % (
            len(bad), len(read), corpus_title(doc, r["corpus"]), setting_label(r), SIDE_NAMES[side],
            timing_problem(r, side)))
    st = next((x for x in doc.get("startup", []) if x.get("app") == "compurr"), None)
    if st and st.get("noisy"):
        why.append("the startup timing is noisy")
    return "; ".join(why)


def noisy_timings(doc):
    """How many timings of passing rows are noisy or not quiet (CONTRACTS.md 13.2 `noisy_timings`)."""
    return sum(1 for r in doc.get("results", []) if ok(r) for side in SIDES if side in r and not clean(r, side))


def quiet_block(doc):
    """CONTRACTS.md 13.2 `quiet`: the run's allowance and the mean busy_during over its timed steps (every
    repetition of every row; a file without the per-repetition lists gives each timing's value). None when
    the run file does not say all three, as in a run from before busy_during was recorded."""
    threshold = ((doc.get("harness") or {}).get("quiet") or {}).get("threshold")
    n = (doc.get("machine") or {}).get("threads")
    during = []
    for r in doc.get("results", []):
        for side in SIDES:
            if isinstance(r.get(side), dict):
                xs = r.get(side + "_busy_during")
                during += [x for x in (xs if xs is not None else [r[side].get("busy_during")]) if x is not None]
    if threshold is None or not n or not during:
        return None
    return {"threshold": round(threshold, 4), "logical_processors": n,
            "busy_mean": round(math.fsum(during) / len(during), 4)}


def build(doc):
    doc = short_runs_noisy(doc)
    why = provisional_why(doc)
    out = Out()
    build_stats(doc, out)
    build_charts(doc, out)
    b = doc.get("build") or {}
    return {
        "schema": 1,
        "sample": False,
        "provisional": bool(why),
        "provisional_why": why,
        "noisy_timings": noisy_timings(doc),
        "quiet": quiet_block(doc),
        "run_id": doc["run_id"],
        "date": doc["run_id"][:10],
        "version": b.get("version", ""),
        "machine": machine_line(doc.get("machine") or {}),
        "build": {"purr_exe_sha256": b.get("purr_exe_sha256", ""), "compurr_exe_sha256": b.get("compurr_exe_sha256", ""),
                  "purr_exe_bytes": b.get("purr_exe_bytes", 0), "compurr_exe_bytes": b.get("compurr_exe_bytes", 0)},
        "stats": out.stats,
        "charts": out.charts,
        "tables": {"full_results": full_results(doc), "routes": routes_table(doc), "losses": losses_table(doc),
                   "not_measured": not_measured_table(doc), "cpu_seconds": cpu_table(doc)},
        "omitted": out.omitted,
        "gates": build_gates(doc),
        "route_gates": build_route_gates(doc),
    }


def stale_binaries(doc, bin_dir):
    out = []
    b = doc.get("build") or {}
    for exe in ("purr", "compurr"):
        p = os.path.join(bin_dir, exe + ".exe")
        if os.path.exists(p):
            with open(p, "rb") as f:
                sha = hashlib.file_digest(f, "sha256").hexdigest()
            if sha != b.get(exe + "_exe_sha256", ""):
                out.append("%s.exe in the binary folder differs from the run's build" % exe)
    return out


GATE_KEYS = {"id", "what", "value", "target", "gate", "higher_is_better", "needs_quiet", "status", "result",
             "target_met", "note"}


def validate(stats, scrubber=None):
    """Problems of a stats document as this harness writes it (CONTRACTS.md 13.2); [] when it is sound.

    A real stats.json and stats.sample.json go through this same check.
    """
    bad = []

    def want(cond, msg):
        if not cond:
            bad.append(msg)

    keys = {"schema", "sample", "provisional", "provisional_why", "noisy_timings", "quiet", "run_id", "date",
            "version", "machine", "build", "stats", "charts", "tables", "omitted", "gates", "route_gates"}
    want(set(stats) == keys, "top-level keys differ: %s" % sorted(set(stats) ^ keys))
    if set(stats) != keys:
        return bad
    want(stats["schema"] == 1 and isinstance(stats["sample"], bool), "schema is not 1 or sample is not a boolean")
    want(stats["provisional"] is bool(stats["provisional_why"]), "provisional and provisional_why disagree")
    want(isinstance(stats["noisy_timings"], int) and stats["noisy_timings"] >= 0, "noisy_timings is not a count")
    q = stats["quiet"]
    want(q is None or (isinstance(q, dict) and set(q) == {"threshold", "logical_processors", "busy_mean"}
                       and all(isinstance(v, (int, float)) for v in q.values())),
         "the quiet block is neither null nor three numbers: threshold, logical_processors, busy_mean")
    want("logical processors" in stats["machine"], "the machine line does not state the logical processor count")
    want(set(stats["build"]) == {"purr_exe_sha256", "compurr_exe_sha256", "purr_exe_bytes", "compurr_exe_bytes"},
         "build block keys differ")
    omitted = {o.get("id") for o in stats["omitted"]}
    want(all(set(o) == {"id", "why"} and o["why"] for o in stats["omitted"]), "an omitted entry lacks id or why")
    for sid, st in stats["stats"].items():
        want(sid in STAT_IDS, "unknown stat id %s" % sid)
        want(set(st) == {"value", "unit", "text", "label", "source"}, "stat %s keys differ" % sid)
    for cid, ch in stats["charts"].items():
        want(cid in CHART_IDS, "unknown chart id %s" % cid)
        want(set(ch) == {"title", "unit", "lower_is_better", "note", "rows"}, "chart %s keys differ" % cid)
        want(bool(ch.get("rows")) and all(set(r) == {"label", "value", "text", "ours"} for r in ch.get("rows", [])),
             "chart %s has no rows or a row with other keys" % cid)
    for sid in STAT_IDS:
        want(sid in stats["stats"] or sid in omitted, "stat %s is neither present nor omitted" % sid)
    for cid in CHART_IDS:
        want(cid in stats["charts"] or cid in omitted, "chart %s is neither present nor omitted" % cid)
    if stats["sample"]:
        want(not omitted, "the sample must hold every stat and chart, but omits %s" % sorted(omitted))
    want(set(stats["tables"]) == set(TABLE_COLUMNS),
         "table ids differ: %s" % sorted(set(stats["tables"]) ^ set(TABLE_COLUMNS)))
    for tid, t in stats["tables"].items():
        cols = TABLE_COLUMNS.get(tid)
        want(t.get("columns") == cols, "table %s columns differ" % tid)
        want(all(len(r) == len(cols or []) and all(isinstance(c, str) for c in r) for r in t.get("rows", [])),
             "table %s has a row of another width or a cell that is not text" % tid)

    def entry(e, where, part=False):
        allowed = GATE_KEYS if part or "parts" not in e else GATE_KEYS | {"parts"}
        want(set(e) == allowed, "%s keys differ: %s" % (where, sorted(set(e) ^ allowed)))
        if set(e) != allowed:
            return
        want(e["status"] in RESULTS and e["result"] == RESULTS[e["status"]], "%s has status %r with result %r"
             % (where, e["status"], e["result"]))
        want((e["status"] == "not_measured") == (e["value"] == "") or "parts" in e,
             "%s: a value without a measurement, or a measurement without a value" % where)
        want(e["status"] != "not_measured" or e["note"] or "parts" in e, "%s is not measured and does not say why" % where)
        want(e["target_met"] in (True, False, None), "%s target_met is not true, false or null" % where)
        if "parts" in e:
            states = [p.get("status") for p in e["parts"]]
            rolled = "fail" if "fail" in states else "not_measured" if "not_measured" in states else "pass"
            want(bool(states) and e["status"] == rolled, "%s does not follow from its parts" % where)
            for p in e["parts"]:
                entry(p, "%s part %s" % (where, p.get("id")), part=True)

    want([g.get("id") for g in stats["gates"]] == BUDGET_IDS, "gates is not one entry per PLAN.md 8 budget, in order")
    for g in stats["gates"]:
        entry(g, "gate %s" % g.get("id"))
    for g in stats["route_gates"]:
        entry(g, "route gate %s" % g.get("id"), part=True)

    # the web JPEG set is never called by the other word
    jpeg = stats["stats"].get("jpeg_saved")
    chart = stats["charts"].get("size_photos")
    web = bool(jpeg and "corpus=web-jpeg" in jpeg["source"]) or bool(chart and chart["title"].startswith("Web JPEGs")) \
        or any(p["id"].endswith("web-jpeg") for g in stats["gates"] for p in g.get("parts", []))
    if web:
        texts = [jpeg["label"]] if jpeg else []
        texts += [chart["title"], chart["note"]] if chart else []
        texts += [p["what"] for g in stats["gates"] for p in g.get("parts", []) if p["id"].endswith("web-jpeg")]
        texts += [g["what"] for g in stats["route_gates"] if g["id"].endswith("web-jpeg")]
        texts += [o["why"] for o in stats["omitted"] if o["id"] in ("jpeg_saved", "size_photos")]
        want(not any("photo" in t.lower() for t in texts), "the web JPEG set is called photos somewhere")
        want(not jpeg or "web JPEGs" in jpeg["label"], "jpeg_saved does not name web JPEGs in its label")
        want(not chart or chart["title"].startswith("Web JPEGs"), "the size_photos chart does not name web JPEGs")
    elif chart:
        want(chart["title"].startswith("Photo set"), "the size_photos chart names neither JPEG set")
    scrubber = scrubber or privacy.Scrubber()
    want(scrubber(stats) == stats, "the document holds the user profile path, the user name or the computer name")
    return bad


def main(results_path, out_path, check, bin_dir, scrubber=None, sample=False):
    """Writes (or with check, compares) stats.json from a results file, or stats.sample.json from sample.py."""
    scrubber = scrubber or privacy.Scrubber()
    if sample:
        import sample as sample_data
        doc = sample_data.doc()
    else:
        with open(results_path, encoding="utf-8") as f:
            doc = json.load(f)
    stats = scrubber(dict(build(doc), sample=bool(sample)))
    text = json.dumps(stats, indent=1, ensure_ascii=False) + "\n"
    problems = ["invalid: " + p for p in validate(stats, scrubber)]
    if check:
        if not sample:
            problems += stale_binaries(doc, bin_dir)
        try:
            with open(out_path, encoding="utf-8") as f:
                if f.read() != text:
                    problems.append("%s would change" % os.path.basename(out_path))
        except FileNotFoundError:
            problems.append("%s does not exist" % os.path.basename(out_path))
    for p in problems:
        print("check: " + p)
    if check or problems:
        print("check: %s" % ("ok" if not problems else "FAILED"))
        return 1 if problems else 0
    folder = os.path.dirname(os.path.abspath(out_path))
    privacy.write_json(out_path, stats, scrubber)
    if not sample:
        privacy.write_json(os.path.join(folder, doc["run_id"] + ".json"), doc, scrubber)
        privacy.write_json(os.path.join(folder, "latest.json"), doc, scrubber)
    for g in stats["gates"] + stats["route_gates"]:
        print("gate %-26s %-13s %s" % (g["id"], g["result"], g["value"] or g["note"]))
        for p in g.get("parts", []):
            print("  part %-33s %-13s %s" % (p["id"], p["result"], p["value"] or p["note"]))
    for o in stats["omitted"]:
        print("omitted %-26s %s" % (o["id"], o["why"]))
    q = stats["quiet"]
    print("quiet allowance %s, mean busy during the timed steps %s; %d noisy timings" % (
        "%.3f of %d logical processors" % (q["threshold"], q["logical_processors"]) if q else "not recorded",
        "%.3f" % q["busy_mean"] if q else "not recorded", stats["noisy_timings"]))
    if stats["provisional"]:
        print("PROVISIONAL, not README data: %s" % stats["provisional_why"])
    print("wrote %s" % out_path)
    return 0
