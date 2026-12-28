"""Turns local benchmark runs into bench/results/v<version>.json, the figures the README shows.

    python -I bench/summary.py --zip Compurr-<version>-windows-x64.zip --sizes RUN.json... [--speed RUN.json]

Every input is a file `bench.py` wrote into <cache>/runs, so paths, user and computer names are already
scrubbed. Sizes, routes, round trips and memory may come from any run. Seconds come only from --speed,
a run of its own with three repetitions on a machine doing nothing else. The idle and start-up records
are read from the --speed run too. Runs of different Compurr binaries are refused.

--sample FOLDER packs one more folder with the purr.exe from the download and with Windows ZIP, unpacks
it again, compares every file and records the sizes and the method each file got.
"""
import argparse
import datetime
import hashlib
import json
import os
import subprocess
import tempfile
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
# Column of the published file -> (tool, preset)
TOOLS = {"balanced": ("compurr", "balanced"), "fast": ("compurr", "fast"), "zip": ("wintar", "zip"),
         "7z": ("7zip", "mx5"), "7z-ultra": ("7zip", "mx9")}
TRAY = ("sample_s", "private_bytes", "working_set_bytes", "cpu_seconds", "redraws_during_sample",
        "timer_arms_during_sample", "io_write_bytes", "network_imports", "threads", "attempts")


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def side(row, name):
    s = row[name]
    return {"wall_s": s["wall_s_median"], "cpu_s": s["cpu_s_median"], "reps": len(s["wall_s"]),
            "quiet": s["quiet"], "spread": s["spread"], "peak_commit_bytes": s["peak_commit_bytes"]}


def hashes(folder):
    out = {}
    for base, _, names in os.walk(folder):
        for name in names:
            path = os.path.join(base, name)
            with open(path, "rb") as f:
                out[os.path.relpath(path, folder).replace(os.sep, "/")] = hashlib.sha256(f.read()).hexdigest()
    return out


def sample(folder, purr):
    """Sizes and methods of one folder, after a round trip in both modes."""
    folder = os.path.abspath(folder)
    name, before = os.path.basename(folder), hashes(folder)
    size = {n: os.path.getsize(os.path.join(folder, n)) for n in before}
    out = {"files": len(before), "bytes": sum(size.values()), "packed": {}}
    with tempfile.TemporaryDirectory() as tmp:
        for column, options in (("balanced", ["--balanced"]), ("fast", [])):
            archive = os.path.join(tmp, column + ".purr")
            subprocess.run([purr, "c", *options, "-o", archive, folder], check=True, capture_output=True)
            back = os.path.join(tmp, column)
            os.mkdir(back)
            subprocess.run([purr, "x", "-o", back, archive], check=True, capture_output=True)
            if hashes(os.path.join(back, name)) != before:
                raise SystemExit("%s did not come back the same from %s" % (name, column))
            out["packed"][column] = os.path.getsize(archive)
        listing = subprocess.run([purr, "l", os.path.join(tmp, "balanced.purr")], check=True,
                                 capture_output=True, encoding="utf-8").stdout
        rows = [line.split("\t") for line in listing.splitlines()]
        out["contents"] = [{"name": n.split("/", 1)[1], "bytes": int(b), "route": r} for n, b, r in rows if r != "dir"]
        archive = os.path.join(tmp, "windows.zip")
        tar = os.path.join(os.environ["SystemRoot"], "System32", "tar.exe")
        subprocess.run([tar, "-a", "-c", "-f", archive, "-C", os.path.dirname(folder), name], check=True)
        out["packed"]["zip"] = os.path.getsize(archive)
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--zip", required=True, help="the release download the measured programs came from")
    ap.add_argument("--sizes", nargs="+", required=True)
    ap.add_argument("--speed")
    ap.add_argument("--sample", help="a folder to measure as one everyday example")
    ap.add_argument("--out")
    args = ap.parse_args()
    runs = [load(p) for p in args.sizes]
    speed = load(args.speed) if args.speed else None
    builds = {d["build"]["purr_exe_sha256"] for d in runs + [speed] * bool(speed)}
    if len(builds) != 1:
        raise SystemExit("these runs measured different binaries: %s" % sorted(builds))
    build = dict(runs[0]["build"])
    with zipfile.ZipFile(args.zip) as z:
        program = z.read("purr.exe")
    if hashlib.sha256(program).hexdigest() != build["purr_exe_sha256"]:
        raise SystemExit("the runs did not measure the purr.exe in %s" % os.path.basename(args.zip))
    with open(args.zip, "rb") as f:
        data = f.read()
    build.update(zip_bytes=len(data), zip_sha256=hashlib.sha256(data).hexdigest())
    out = {"measured": datetime.date.today().isoformat(), "build": build, "machine": runs[0]["machine"],
           "tools": {}, "corpora": {}, "sample": {}, "speed": {}, "tray": {}, "startup": {}}
    for doc in runs + [speed] * bool(speed):
        out["tools"].update({t: v["version"] for t, v in doc["tools"].items() if t in ("7zip", "wintar")})
    for doc in runs:
        for row in doc["results"]:
            column = next((c for c, key in TOOLS.items() if key == (row["tool"], row["preset"])), None)
            if not column:
                continue
            if row["status"] != "ok" or row["roundtrip"] != "ok":
                raise SystemExit("%s on %s did not round-trip: %s" % (column, row["corpus"], row["note"]))
            info = doc["corpora"][row["corpus"]]
            c = out["corpora"].setdefault(row["corpus"], {
                "title": info["title"], "recipe": info["recipe"], "files": info["files"],
                "bytes": info["bytes"], "packed": {}, "peak_commit_bytes": {}})
            if c["packed"].setdefault(column, row["compressed_bytes"]) != row["compressed_bytes"] \
                    and column != "balanced":
                raise SystemExit("two sizes for %s on %s" % (column, row["corpus"]))
            c["peak_commit_bytes"][column] = row["compress"]["peak_commit_bytes"]
            if column == "balanced":
                c["routes"] = row["routes"]
    if speed:
        for row in speed["results"]:
            column = next((c for c, key in TOOLS.items() if key == (row["tool"], row["preset"])), None)
            if column and row["status"] == "ok":
                out["speed"].setdefault(row["corpus"], {})[column] = {
                    "bytes": row["compressed_bytes"], "compress": side(row, "compress"),
                    "extract": side(row, "decompress")}
        tray = next((r for r in speed.get("idle", []) if r["state"] == "tray" and r["valid"]), None)
        if tray:
            out["tray"] = {k: tray[k] for k in TRAY if k in tray}
        if speed.get("startup"):
            out["startup"] = speed["startup"][0]
    if args.sample:
        with tempfile.TemporaryDirectory() as tmp:
            purr = os.path.join(tmp, "purr.exe")
            with open(purr, "wb") as f:
                f.write(program)
            out["sample"] = sample(args.sample, purr)
    path = args.out or os.path.join(HERE, "results", "v%s.json" % build["version"])
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        json.dump(out, f, indent=1, ensure_ascii=False)
        f.write("\n")
    print("wrote %s: %d corpora" % (os.path.basename(path), len(out["corpora"])))


if __name__ == "__main__":
    main()
