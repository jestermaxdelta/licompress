"""Reproduce the 0.1.0 examples on Windows. Runs purr.exe from the pinned kit."""
import argparse
import json
import os
from pathlib import Path
import platform
import random
import sys
import tempfile
import zipfile
import zlib

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "tools")]
import bench
import verify_portable

KIT_SHA256 = "cecdbfcc322730fd7657cfab16f359ff97c1fb43e5787dd54425c7334be1846e"
PUBLIC = ("office", "web-jpeg")
CASES = ("source", "programs", *PUBLIC, "download", "noise", "copies")


def downloads():
    manifest = bench.manifest("corpora.toml")
    paths = {}
    for case in PUBLIC:
        for name in manifest["corpus"][case]["from"]:
            path, why = bench.fetch_one("download", name, manifest["download"][name])
            if not path:
                raise RuntimeError(why)
            paths[name] = path
    return paths


def prepare(kit, paths):
    root = Path(bench.cache("corpora"))
    for name, path in paths.items():
        bench.unpack(path, bench.cache("unpacked", name), "zip", {})
    for case in PUBLIC:
        bench.build_from(case, bench.manifest("corpora.toml")["corpus"][case])
    with zipfile.ZipFile(kit) as archive:
        for name in archive.namelist():
            if name.startswith("source/"):
                archive.extract(name, root)
            elif name in ("compurr.exe", "purr.exe"):
                archive.extract(name, root / "programs")
    (root / "download").mkdir()
    (root / "download" / "Compurr-0.1.0-windows-x64.zip").write_bytes(kit.read_bytes())
    data = random.Random(42).randbytes(1 << 20)
    for case, count in (("noise", 1), ("copies", 4)):
        (root / case).mkdir()
        for i in range(count):
            (root / case / f"sample-{i}.bin").write_bytes(data)
    # Compurr stores modification times, including those of directories.
    for path in sorted(root.rglob("*"), reverse=True):
        os.utime(path, (1704067200, 1704067200))
    return root


def zip_size(folder, hashes):
    archive = folder.parent.parent / (folder.name + ".zip")
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
        for name in sorted(hashes):
            z.write(folder / name, (Path(folder.name) / name).as_posix())
    with zipfile.ZipFile(archive) as z:
        restored = {Path(info.filename).relative_to(folder.name).as_posix():
                    verify_portable.digest(z.read(info)) for info in z.infolist()}
    if restored != {Path(name).as_posix(): sha for name, sha in hashes.items()}:
        raise ValueError(f"ZIP contents differ for {folder.name}")
    return archive.stat().st_size


def measure(exe, case, mode, tree):
    spec = bench.Spec("compurr", bench.manifest("tools.toml")["tool"]["compurr"], mode, "verify", "default")
    rows = []
    for _ in range(3):
        rep = bench.one_rep(spec, str(exe), case, gate=0, timeout_s=600, hashes=tree)
        if rep["status"] != "ok" or rep["roundtrip"] != "ok":
            raise ValueError(rep["note"] or rep["roundtrip_note"])
        c, x = rep["summary"], rep["x_summary"]
        if c["warnings"] or x["warnings"] or not c["options"]["verify"]:
            raise ValueError(f"Unexpected warning or missing verification for {case}")
        cpu = [round(rep[step]["cpu_user_s"] + rep[step]["cpu_kernel_s"], 6)
               for step in ("compress", "decompress")]
        rows.append((rep["compressed_bytes"], c["peak_commit_bytes"], x["peak_commit_bytes"], *cpu))
    fields = ("archive_bytes", "pack_peak_bytes", "extract_peak_bytes", "pack_cpu_s", "extract_cpu_s")
    return dict(zip(fields, zip(*rows)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    if verify_portable.digest(args.kit.read_bytes()) != KIT_SHA256:
        parser.error("Expected the Compurr 0.1.0 Windows x64 release ZIP")
    paths = downloads()
    report = dict(kit_sha256=KIT_SHA256, machine=bench.machine_info(),
                  python=platform.python_version(), zlib=zlib.ZLIB_RUNTIME_VERSION, cases={})
    # Isolate the generated files and the harness's work directory from other runs.
    with tempfile.TemporaryDirectory(dir=bench.cache_root()) as temp:
        os.environ["COMPURR_BENCH_CACHE"] = temp
        report["cli_sha256"] = verify_portable.extract_binaries(args.kit, Path(temp))
        root = prepare(args.kit, paths)
        for case in CASES:
            folder = root / case
            tree = bench.tree_hashes(str(folder))
            info = bench.corpus_info(case, {}, *tree)
            row = {key: info[key] for key in ("files", "bytes", "sha256")}
            row["zip_bytes"] = zip_size(folder, tree[0])
            for mode in ("balanced", "light"):
                print(case, mode, flush=True)
                row[mode] = measure(Path(temp) / "purr.exe", case, mode, tree)
            report["cases"][case] = row
    args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
