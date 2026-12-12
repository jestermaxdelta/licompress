#!/usr/bin/env python3
"""Hostile-input run for purr.exe (docs/plan/CONTRACTS.md 3.7, 7 and 8.1).

Mutates the golden archives and freshly written archives of every route (generic, JPEG,
Office/ZIP, PNG, WAV, BMP) --count times and runs `purr t` on each mutant inside a Job Object with
a 2 GiB memory ceiling and a 30 s timeout. A mutant must be refused with exit code 5 or 8, or be
accepted with exit code 0; an accepted one is then extracted and every file compared with the
bytes its extents' hashes stand for. Anything else is a failure: a crash, a hang, a limit kill,
another exit code, wrong data.

Then the salvage check: one chunk (or one typed extent) of an archive is damaged and
`purr x --salvage` must write every other file, equal by hash, and leave out only damaged ones.

    python tools/e2e/fuzz.py --bin-dir DIR [--count 20000] [--seed 1] [--jobs N] [--work-dir DIR]

Python standard library only. Every failing input is saved under the folder printed at the end;
the exit code is 0 only when nothing failed.
"""
import argparse
import glob
import hashlib
import multiprocessing
import os
import random
import re
import secrets
import shutil
import stat
import struct
import sys
import tempfile
import time
import traceback
import winreg
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "fuzz"))

import mutate  # noqa: E402
import purrfmt  # noqa: E402
import winjob  # noqa: E402
from b3 import blake3  # noqa: E402

REPO = os.path.dirname(os.path.dirname(HERE))
CEILING = 2 << 30
TIMEOUT = 30
FAILURES = ("crash", "hang", "limit", "exit", "data", "salvage", "harness")
SAFE_NAME = re.compile(rb"[A-Za-z0-9_()\-. ]*[A-Za-z0-9_()\-]")
DEVICES = {"CON", "PRN", "AUX", "NUL"} | {f"{p}{n}" for p in ("COM", "LPT") for n in range(1, 10)}


class Wrong(Exception):
    """An accepted archive whose contents are not what its index authenticates."""


class State:
    """What a worker process knows: set once by `init`."""


G = State()


def long(path):
    """The extended-length form, so names of 255 characters and deep folders are reachable."""
    return "\\\\?\\" + os.path.abspath(path)


def rmtree(path):
    path = long(path)
    for base, dirs, files in os.walk(path):
        for name in dirs + files:  # extracted entries may be read-only
            os.chmod(os.path.join(base, name), stat.S_IWRITE)
    shutil.rmtree(path, ignore_errors=True)


def sha(data):
    return hashlib.sha256(data).digest()


def tree(root):
    """({path parts: sha256} for files, {path parts} for folders) under root."""
    files, dirs = {}, set()
    root = long(root)
    for base, dnames, fnames in os.walk(root):
        rel = tuple(os.path.relpath(base, root).split(os.sep)) if base != root else ()
        dirs.update(rel + (d,) for d in dnames)
        for name in fnames:
            with open(os.path.join(base, name), "rb") as f:
                files[rel + (name,)] = sha(f.read())
    return files, dirs


def text(parts):
    return tuple(p.decode("utf-8", "surrogatepass") for p in parts)


def brief(text):
    """A message short enough for one report line: its start and its end."""
    text = text.strip()
    return text if len(text) <= 600 else text[:400] + " ... " + text[-200:]


def top_folder(index, stem):
    """Where extraction puts the entries (CONTRACTS 12): a single top-level entry lands in the
    destination itself, anything else in a folder named after the archive."""
    return () if sum(e["parent"] == 0 for e in index.entries) == 1 else (stem,)


class Seed:
    """An untouched archive and the bytes of the files in it."""

    def __init__(self, path, ref):
        self.name = os.path.basename(path)[:-len(".purr")]
        with open(path, "rb") as f:
            self.data = f.read()
        self.weight = 0.3 if len(self.data) > 300_000 or self.name.startswith("golden-big") else 1.0
        self.frames = purrfmt.frame_offsets(self.data)
        ix = self.index = purrfmt.Archive(self.data).index
        root = os.path.join(ref, *top_folder(ix, self.name))
        self.paths = [os.path.join(root, *text(ix.path(i))) for i in range(len(ix.entries))]
        self.names = {e["name"] for e in ix.entries}
        self.meta = {metadata(e) for e in ix.entries}
        self.chunk_frames = {}  # chunk id -> [(frame offset, payload length)] in seq order
        for off, plen in self.frames:
            kind, _, _, chunk_id, seq = struct.unpack_from("<BBHII", self.data, off)
            if kind == purrfmt.DATA:
                self.chunk_frames.setdefault(chunk_id, []).append((seq, off, plen))
        self.chunk_frames = {c: [f[1:] for f in sorted(fs)] for c, fs in self.chunk_frames.items()}
        self.pieces = {}  # (extent hash, raw_len) -> (file, offset): the bytes that hash stands for
        self.blobs = []  # where each typed blob starts: (frame offset, payload length, position)
        for ci, c in enumerate(ix.chunks):
            at = 0
            for x in c["extents"]:
                if x["entry"] is not None:
                    self.pieces[(x["hash"], x["raw_len"])] = (self.paths[x["entry"]], x["raw_off"])
                if x["transform"] >= 16:
                    self.blobs.append(self.locate(ci, at))
                at += x["enc_len"]

    def locate(self, chunk, at):
        """(frame offset, payload length, position in the payload) of byte `at` of a chunk's
        coded stream."""
        for off, plen in self.chunk_frames[chunk]:
            if at < plen:
                return off, plen, at
            at -= plen
        raise ValueError("position past the end of the chunk")

    def archive(self):
        return purrfmt.Archive(self.data)


def init(run, purr_exe, namespace, seed, names):
    winjob.quiet_errors()
    G.run, G.purr, G.seed = run, purr_exe, seed
    G.env = dict(os.environ, COMPURR_TEST=namespace)
    G.seeds = [Seed(os.path.join(run, "seeds", n + ".purr"), os.path.join(run, "refs", n))
               for n in names]


def purr(args, cwd):
    r = winjob.run([G.purr] + args, CEILING, TIMEOUT, cwd=cwd, env=G.env)
    G.longest = max(G.longest, r.seconds)
    return r


def abnormal(r, what):
    """(verdict, detail) when the run did not end with one of purr's own exit codes."""
    if r.hang:
        return "hang", f"{what} was still running after {TIMEOUT} s"
    if r.limit:
        return "limit", f"{what} ran into a memory limit (exit {r.exit:#x}): {brief(r.err)}"
    if r.exit > 11:
        return "crash", f"{what} exits {r.exit:#x}: {brief(r.err)}"
    return None


def expected(index, seed):
    """{entry number: bytes} of every file of an accepted index. An extent's hash names the
    original bytes it was taken over, so the hashes alone say what each file must hold."""
    mine = {}
    for c in index.chunks:
        for x in c["extents"]:
            if x["entry"] is not None:
                mine.setdefault(x["entry"], []).append(x)
    content = {}
    for i, e in enumerate(index.entries):
        if e["kind"] != 0 or e["flags"] & 4:
            continue
        buf = bytearray()
        for x in sorted(mine.get(i, []), key=lambda x: x["raw_off"]):
            piece = seed.pieces.get((x["hash"], x["raw_len"]))
            if piece is None:
                raise Wrong("an extent whose hash matches no original bytes was accepted")
            with open(long(piece[0]), "rb") as f:
                f.seek(piece[1])
                buf += f.read(x["raw_len"])
        if len(buf) != e["size"]:
            raise Wrong("a file's size is not the sum of its extents")
        content[i] = bytes(buf)
    for i, e in enumerate(index.entries):
        if e["kind"] == 0 and e["flags"] & 4:
            if e["dup_of"] not in content:
                raise Wrong("dup_of names no file")
            content[i] = content[e["dup_of"]]
    return content


def metadata(entry):
    return entry["flags"] & 3, entry["mtime"], entry["attrs"]


def names_safe(index, seed):
    """True when extraction keeps every name as stored: nothing Windows would refuse (those get
    `_` and warning NameSanitised; a name over 255 units is refused too) and no two siblings
    equal after case folding."""
    seen = set()
    for e in index.entries:
        name = e["name"]
        if name not in seed.names and (not SAFE_NAME.fullmatch(name) or len(name) > 255
                                       or name.split(b".")[0].upper().decode() in DEVICES):
            return False
        key = (e["parent"], name.lower())
        if key in seen:
            return False
        seen.add(key)
    return True


def check_accepted(seed, data, case, path):
    """`purr t` said yes. Extract the mutant and compare. None when all is right, otherwise
    (verdict, detail)."""
    if data == seed.data:
        return None
    try:
        index = purrfmt.read_index(data)
        content = expected(index, seed)
        paths = [index.path(i) for i in range(len(index.entries))]
        if None in paths:
            raise Wrong("an entry without a path to the root")
    except Wrong as w:
        return "data", str(w)
    except Exception as e:
        return "data", f"accepted, but the fuzzer's own reader cannot parse it: {e!r}"
    out = os.path.join(case, "out")
    r = purr(["x", "-o", out, path], case)
    bad = abnormal(r, "purr x")
    if bad:
        return bad
    safe = names_safe(index, seed)
    # Exit code 1 (done, with warnings) is right only where the mutation gave Windows something
    # it cannot take as stored: a name (NameSanitised) or a time or attributes
    # (MetadataNotApplied). The bytes are compared all the same.
    warns = not safe or any(metadata(e) not in seed.meta for e in index.entries)
    if r.exit != 0 and not (r.exit == 1 and warns):
        return "exit", f"purr t accepts it, purr x exits {r.exit}: {brief(r.err)}"
    files, dirs = tree(out)
    if sorted(os.listdir(case)) != ["m.purr", "out"]:
        return "data", f"purr x wrote outside its destination: {sorted(os.listdir(case))}"
    if not safe:  # names were changed on the way out: compare the contents alone
        if sorted(files.values()) != sorted(sha(c) for c in content.values()):
            return "data", "the extracted files do not hold the bytes their hashes stand for"
        return None
    top = top_folder(index, "m")
    want = {top + text(paths[i]): sha(c) for i, c in content.items()}
    want_dirs = {top + text(p) for p, e in zip(paths, index.entries) if e["kind"] == 1}
    want_dirs |= {top} if top else set()
    if files != want:
        odd = sorted(set(files.items()) ^ set(want.items()))[:3]
        return "data", f"extracted files differ from what the index authenticates, e.g. {[o[0] for o in odd]}"
    if dirs != want_dirs:
        return "data", f"extracted folders differ: {sorted(dirs ^ want_dirs)[:3]}"
    return None


def judge(seed, data, case, path):
    """(verdict, detail, exit code, peak job memory) of one mutant."""
    r = purr(["t", path], case)
    bad = abnormal(r, "purr t")
    if bad is None and r.exit == 0:
        bad = check_accepted(seed, data, case, path)
        if bad is None:
            return "accepted", "", 0, r.peak
    elif bad is None and r.exit == 5:
        return "rejected", "", 5, r.peak
    elif bad is None and r.exit == 8:
        return "unsupported", "", 8, r.peak
    elif bad is None:
        bad = "exit", f"purr t exits {r.exit}: {brief(r.err)}"
    return bad[0], bad[1], r.exit, r.peak


def save_failure(verdict, tag, case_file, lines):
    folder = os.path.join(G.run, "failures")
    os.makedirs(folder, exist_ok=True)
    saved = os.path.join(folder, f"{verdict}-{tag}.purr")
    shutil.copyfile(case_file, saved)
    with open(saved[:-5] + ".txt", "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    return saved


def run_case(job):
    """One mutant, start to finish. `final` is False on the first attempt: a timeout is then
    handed back to be tried again alone, since purr's workers run below normal priority and
    starve while every core is busy (CONTRACTS 7, "Threads")."""
    i, final = job
    cls = seed_name = note = ""
    case = os.path.join(G.run, "cases", f"{i:06d}")
    G.longest = 0.0  # the longest single purr run of this case
    try:
        rng = random.Random(f"{G.seed}/{i}")
        seed = rng.choices(G.seeds, weights=[s.weight for s in G.seeds])[0]
        seed_name = seed.name
        cls, data, note = mutate.mutate(rng, seed)
        os.makedirs(case)
        path = os.path.join(case, "m.purr")
        with open(path, "wb") as f:
            f.write(data)
        verdict, detail, code, peak = judge(seed, data, case, path)
        saved = None
        if verdict == "hang" and not final:
            verdict = "retry"
        elif verdict in FAILURES:
            saved = save_failure(verdict, f"{i:06d}-{cls}", path, [
                f"case {i} of --seed {G.seed}: class {cls} ({note}) on seed archive {seed_name}",
                f"{verdict}: {detail}",
                f"exit code of purr t: {code}", f"peak job memory: {peak} bytes",
                "reproduce: purr t <this .purr file>"])
    except Exception:
        verdict, detail, code, peak, saved = "harness", traceback.format_exc(), None, 0, None
    rmtree(case)
    return {"case": i, "class": cls, "seed": seed_name, "verdict": verdict, "note": note,
            "detail": detail.replace(case, "<case>"), "peak": peak,
            "seconds": G.longest, "saved": saved, "job": job}


def salvage_jobs(seeds, seed):
    """(seed number, chunk, style, extent, final): each chunk damaged with its tag left wrong and
    with the tag recomputed, and single typed extents damaged under a valid tag."""
    rng = random.Random(f"{seed}/salvage")
    jobs = []
    for si, s in enumerate(seeds):
        chunks = list(range(len(s.index.chunks)))
        for ci in rng.sample(chunks, min(len(chunks), 6)):
            jobs += [(si, ci, "tag", 0, False), (si, ci, "retag", 0, False)]
            typed = [k for k, x in enumerate(s.index.chunks[ci]["extents"]) if x["transform"] >= 16]
            jobs += [(si, ci, "extent", k, False) for k in rng.sample(typed, min(len(typed), 3))]
    return jobs


def salvage_case(job):
    si, ci, style, k, final = job
    seed = G.seeds[si]
    tag = f"{seed.name}-chunk{ci}-{style}{k}"
    case = os.path.join(G.run, "cases", "salvage-" + tag)
    G.longest = 0.0
    try:
        ix = seed.index
        c = ix.chunks[ci]
        rng = random.Random(f"{G.seed}/salvage/{tag}")
        d = bytearray(seed.data)
        if style == "extent":
            x = c["extents"][k]
            start = sum(y["enc_len"] for y in c["extents"][:k])
            off, plen, pos = seed.locate(ci, start + rng.randrange(x["enc_len"]))
            hit = {x["entry"]}
        else:
            off, plen = rng.choice(seed.chunk_frames[ci])
            pos = rng.randrange(plen)
            hit = {x["entry"] for x in c["extents"] if x["entry"] is not None}
        hit |= {i for i, e in enumerate(ix.entries) if e["flags"] & 4 and e["dup_of"] in hit}
        d[off + 24 + pos] ^= 1 << rng.randrange(8)
        if style != "tag":
            d[off + 16:off + 24] = blake3(d[off:off + 16] + d[off + 24:off + 24 + plen], 8)
        os.makedirs(case)
        path = os.path.join(case, "m.purr")
        with open(path, "wb") as f:
            f.write(d)
        out = os.path.join(case, "out")
        r = purr(["x", "--salvage", "-o", out, path], case)
        bad = abnormal(r, "purr x --salvage")
        if bad is None and r.exit not in (0, 5):
            bad = "exit", f"purr x --salvage exits {r.exit}: {brief(r.err)}"
        if bad is None:
            files, dirs = tree(os.path.join(out, "m salvaged"))
            problems, left_out = [], 0
            for i, e in enumerate(ix.entries):
                p = text(ix.path(i))
                if e["kind"] == 1:
                    if p not in dirs:
                        problems.append(f"folder {'/'.join(p)} is missing")
                    continue
                with open(long(seed.paths[i]), "rb") as f:
                    want = sha(f.read())
                got = files.pop(p, None)
                if got is None:
                    left_out += 1
                    if i not in hit:
                        problems.append(f"{'/'.join(p)} was left out though nothing of it is damaged")
                elif got != want:
                    problems.append(f"{'/'.join(p)} came out with wrong bytes")
            if files:
                problems.append(f"files no entry names: {sorted(files)[:3]}")
            if (r.exit == 5) != (left_out > 0):
                problems.append(f"exit code {r.exit} with {left_out} file(s) left out")
            if problems:
                bad = "salvage", "; ".join(problems[:5])
        verdict, detail = bad or ("ok", "")
        saved = None
        if verdict == "hang" and not final:
            verdict = "retry"
        elif verdict != "ok":
            saved = save_failure(verdict, "salvage-" + tag, path, [
                f"salvage check of --seed {G.seed}: seed archive {seed.name}, chunk {ci}, {style} "
                f"damage (frame at {off}, payload byte {pos}), entries expected damaged: {sorted(hit)}",
                f"{verdict}: {detail}", f"exit code: {r.exit}",
                "reproduce: purr x --salvage -o <empty folder> <this .purr file>"])
    except Exception:
        verdict, detail, saved = "harness", traceback.format_exc(), None
    rmtree(case)
    return {"case": tag, "class": "salvage", "seed": seed.name, "verdict": verdict, "note": style,
            "detail": detail.replace(case, "<case>"), "saved": saved, "job": job}


def write_inputs(root):
    """The files of the fresh archives: generated generic data and the repository's fixtures,
    one folder per route."""
    rng = random.Random(7)
    fixtures = os.path.join(REPO, "testdata", "fixtures")
    words = ["".join(rng.choice("abcdefghijklmnopqrstuvwxyz") for _ in range(rng.randint(2, 9)))
             for _ in range(400)]
    notes = " ".join(rng.choice(words) for _ in range(12_000)).encode()
    table = b"".join(struct.pack("<IHHd", i, i % 7, i * 31 & 0xFFFF, i / 3) for i in range(3_000))
    groups = {
        "generic": {"notes.txt": notes, "table.bin": table, "noise.bin": rng.randbytes(20_000),
                    "empty.txt": b"", "notes again.txt": notes,
                    "packed.z": zlib.compress(notes[:30_000])},
        "jpeg": "jpeg_*.jpg", "office": ("office.*", "zip_*.zip", "gz_*.gz", "pdf_*.pdf"),
        "png": "png_*.png", "wav": "wav_*.wav", "bmp": ("bmp_*.bmp", "p?m_*.p?m"),
        # More than one frame per chunk: payloads end at 1 MiB.
        "frames": {"noise.bin": rng.randbytes(1_300_000), "words.txt": notes * 5},
    }
    for group, source in groups.items():
        # "all" holds every route at once; the large files stay out of it to keep it quick.
        folders = [os.path.join(root, group)]
        if group != "frames":
            folders.append(os.path.join(root, "all", group))
        for folder in folders:
            os.makedirs(folder)
            if isinstance(source, dict):
                for name, data in source.items():
                    with open(os.path.join(folder, name), "wb") as f:
                        f.write(data)
            else:
                for pattern in ([source] if isinstance(source, str) else source):
                    for path in sorted(glob.glob(os.path.join(fixtures, pattern))):
                        shutil.copy(path, folder)
    os.makedirs(os.path.join(root, "all", "empty folder"))
    return list(groups)


def make_seeds(run, purr_exe, env):
    """Copies the golden archives, writes the fresh ones, extracts each untouched archive as the
    reference and checks it. Returns the seed names."""
    seeds = os.path.join(run, "seeds")
    os.makedirs(seeds)
    for path in sorted(glob.glob(os.path.join(REPO, "testdata", "golden", "v1", "*.purr"))):
        shutil.copyfile(path, os.path.join(seeds, "golden-" + os.path.basename(path)))
    inputs = os.path.join(run, "inputs")
    fresh = {f"fresh-{g}": (g, []) for g in write_inputs(inputs)}
    fresh.update({"fresh-all": ("all", []), "fresh-all-light": ("all", ["--light"]),
                  "fresh-all-notyped": ("all", ["--no-typed"])})

    def call(args):
        r = winjob.run([purr_exe] + args, CEILING, 600, cwd=run, env=env)
        if r.hang or r.exit != 0:
            sys.exit(f"setup failed: purr {' '.join(args)} -> exit {r.exit}\n{r.out}{r.err}")

    for name, (folder, options) in fresh.items():
        call(["c"] + options + ["-o", os.path.join(seeds, name + ".purr"), os.path.join(inputs, folder)])
    names = sorted(os.path.basename(p)[:-len(".purr")] for p in glob.glob(os.path.join(seeds, "*.purr")))
    for name in names:
        archive = os.path.join(seeds, name + ".purr")
        call(["t", archive])
        call(["x", "-o", os.path.join(run, "refs", name), archive])
        if name in fresh:  # the reference must be the input, byte for byte
            folder = fresh[name][0]
            if tree(os.path.join(run, "refs", name, folder)) != tree(os.path.join(inputs, folder)):
                sys.exit(f"setup failed: {name}.purr does not extract to its input")
    return names


def self_check():
    """The runner must see a hang and a limit kill, or a clean result would mean nothing."""
    slow = winjob.run([sys.executable, "-c", "import time; time.sleep(30)"], CEILING, 1)
    greedy = winjob.run([sys.executable, "-c", "bytearray(3 << 30)"], CEILING, 60)
    if not slow.hang or not greedy.limit:
        sys.exit("the Job Object runner does not detect a hang or a memory-limit kill; nothing run")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--bin-dir", required=True, help="folder that holds purr.exe")
    parser.add_argument("--count", type=int, default=20_000, help="number of mutants (default 20000)")
    parser.add_argument("--seed", type=int, default=1,
                        help="the same seed gives the same mutants of the golden archives only")
    parser.add_argument("--jobs", type=int, default=os.cpu_count(), help="worker processes")
    parser.add_argument("--work-dir", help="where the run folder goes (default: the temp folder)")
    args = parser.parse_args()
    sys.stdout.reconfigure(errors="replace")  # entry names may not fit the console's code page

    purr_exe = os.path.abspath(os.path.join(args.bin_dir, "purr.exe"))
    if not os.path.isfile(purr_exe):
        sys.exit(f"no purr.exe in {args.bin_dir}")
    if args.work_dir:
        os.makedirs(args.work_dir, exist_ok=True)
    run = tempfile.mkdtemp(prefix="compurr-fuzz-", dir=args.work_dir)
    namespace = "integration-fuzz-" + secrets.token_hex(4)
    winjob.quiet_errors()
    self_check()
    started = time.monotonic()
    try:
        names = make_seeds(run, purr_exe, dict(os.environ, COMPURR_TEST=namespace))
        setup = (run, purr_exe, namespace, args.seed, names)
        init(*setup)
        print(f"purr.exe {purr_exe}\n{args.count} mutants of {len(names)} archives, seed {args.seed}, "
              f"{args.jobs} workers, run folder {run}", flush=True)

        results, retried = [], []
        with multiprocessing.Pool(args.jobs, init, setup) as pool:
            jobs = ((i, False) for i in range(args.count))
            for n, res in enumerate(pool.imap_unordered(run_case, jobs, chunksize=4), 1):
                results.append(res)
                if n % 2000 == 0:
                    print(f"  {n} done, {time.monotonic() - started:.0f} s", flush=True)
            salvage = list(pool.imap_unordered(salvage_case, salvage_jobs(G.seeds, args.seed)))
        # Timeouts again, one at a time, now that nothing else of ours is running.
        for done, again in ((results, run_case), (salvage, salvage_case)):
            for res in [r for r in done if r["verdict"] == "retry"]:
                done.remove(res)
                done.append(again(res["job"][:-1] + (True,)))
                retried.append(done[-1])

        failed = report(results, salvage, retried, time.monotonic() - started)
    finally:
        cleanup(namespace)
    if failed:
        print(f"FAIL: {failed} failure(s); the failing inputs are in {os.path.join(run, 'failures')}")
        rmtree(os.path.join(run, "cases"))
        sys.exit(1)
    print("PASS: no crash, hang or limit kill; every mutant refused with exit code 5 or 8 or "
          "accepted with the right data; salvage wrote every undamaged file")
    rmtree(run)


def report(results, salvage, retried, seconds):
    """Prints the tables and the failures; returns how many failed."""
    columns = ("rejected", "unsupported", "accepted")
    print(f"\n{'class':<14}{'mutants':>8}{'exit 5':>8}{'exit 8':>8}{'accepted':>9}{'failed':>8}")
    total = [0] * 5
    for cls in [name for name, _, _ in mutate.CLASSES] + [""]:
        mine = [r["verdict"] for r in results if r["class"] == cls]
        if not mine:
            continue
        row = [len(mine)] + [mine.count(c) for c in columns] + [sum(v in FAILURES for v in mine)]
        total = [a + b for a, b in zip(total, row)]
        print(f"{cls or '(none)':<14}{row[0]:>8}{row[1]:>8}{row[2]:>8}{row[3]:>9}{row[4]:>8}")
    print(f"{'total':<14}{total[0]:>8}{total[1]:>8}{total[2]:>8}{total[3]:>9}{total[4]:>8}")
    slowest = max(results, key=lambda r: r["seconds"])
    print(f"\nlargest job memory {max(r['peak'] for r in results) / 2**20:.0f} MiB of a "
          f"{CEILING >> 20} MiB ceiling; longest purr run {slowest['seconds']:.1f} s of {TIMEOUT} s "
          f"({slowest['class']}, {slowest['note']}); {len(retried)} timeout(s) run again alone; "
          f"{seconds:.0f} s in all")
    for r in retried:
        print(f"  run again: case {r['case']}, class {r['class']} ({r['note']}): {r['verdict']}")
    failures = [r for r in results + salvage if r["verdict"] in FAILURES]
    print(f"salvage: {len(salvage)} damaged archives, "
          f"{sum(r['verdict'] == 'ok' for r in salvage)} as expected")

    # One line per kind of failure, with a few of its inputs.
    kinds = {}
    for r in failures:
        # Case numbers and the random part names differ from run to run of the same failure.
        detail = re.sub(r"\b(\d{6}|[0-9a-f]{8})\b", "#", brief(r["detail"]))
        kinds.setdefault((r["verdict"], detail), []).append(r)
    if kinds:
        print("\nfailures:")
    for (verdict, detail), group in sorted(kinds.items(), key=lambda k: -len(k[1])):
        group.sort(key=lambda r: str(r["case"]))
        classes = sorted({f"{r['class']} ({r['note']})" for r in group})
        print(f"  {len(group)} x {verdict}: {detail}\n      from: {', '.join(classes[:8])}")
        for r in group[:3]:
            print(f"      {r['saved'] or '(no input saved)'}")
    return len(failures)


def cleanup(namespace):
    """The run's own test namespace (CONTRACTS 11.4): data folder and registry key."""
    data = os.path.join(os.environ.get("LOCALAPPDATA", ""), "Compurr-Test", namespace)
    if os.path.isdir(data):
        rmtree(data)
    try:
        winreg.DeleteKey(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test\\" + namespace)
    except OSError:
        pass


if __name__ == "__main__":
    main()
