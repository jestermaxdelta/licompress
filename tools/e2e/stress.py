#!/usr/bin/env python3
"""Stress round trips for purr.exe (integration work-list item 7).

    python tools/e2e/stress.py --bin-dir <folder with purr.exe> [--work-root DIR] [--only a,b] [--keep]

Cases: empty, big (one 5 GiB file), tiny (100,000 files), long (paths over 260 characters),
names (unpaired surrogates, OEM code page and other odd names), own-output (the archive is written
into the folder being packed), links (a junction, a file symlink and a folder symlink are skipped
with a warning; where symlinks cannot be made, without Developer Mode or elevation, the symlink
check is reported as not run). big-lzma2 runs only when named with --only: one file of more than
4 GiB that compresses, through the LZMA2 lane (every chunk's codec is read from the index).
The two big cases need 17 GiB of free disk; big-lzma2 is not run without it.

Every case builds its input in a new folder under --work-root (default: the system temp folder),
packs it with `purr c`, tests it with `purr t`, extracts it with `purr x` and compares the two
trees: names, folders (empty ones included), sizes, SHA-256, modification times and the read-only,
hidden and system attributes. Every purr process must also stay within its memory budget x 1.10
(peak commit read from the operating system after the process has ended).

Each purr process runs in its own test namespace (COMPURR_TEST=int-stress-<hex>). The work folder
and the namespace's data folder are deleted at the end unless --keep is given.
Exit code: 0 when no check failed (a check that was not run is not a failure), 1 when one failed
or no case ran, 2 for a usage problem.
"""
import argparse
import ctypes
import ctypes.wintypes as w
import hashlib
import json
import mmap
import os
import random
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time
import uuid
import winreg
from concurrent.futures import ThreadPoolExecutor

MIB = 1 << 20
GIB = 1 << 30
DEFAULT_BUDGET_MIB = 256
REPARSE = stat.FILE_ATTRIBUTE_REPARSE_POINT
KEPT_ATTRS = stat.FILE_ATTRIBUTE_READONLY | stat.FILE_ATTRIBUTE_HIDDEN | stat.FILE_ATTRIBUTE_SYSTEM
WARN_REPARSE, WARN_OUTPUT = 3, 7  # WarningKind::code, CONTRACTS section 7

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
k32.OpenProcess.restype = w.HANDLE
k32.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
k32.CloseHandle.argtypes = [w.HANDLE]
k32.SetFileAttributesW.argtypes = [w.LPCWSTR, w.DWORD]


class ProcessMemoryCounters(ctypes.Structure):
    _fields_ = [("cb", w.DWORD), ("PageFaultCount", w.DWORD)] + [
        (n, ctypes.c_size_t) for n in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
            "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage")]


psapi.GetProcessMemoryInfo.argtypes = [w.HANDLE, ctypes.POINTER(ProcessMemoryCounters), w.DWORD]


def lp(path):
    """Extended-length form, so this script never depends on the long-path policy of the PC."""
    path = os.path.abspath(path)
    if path.startswith("\\\\?\\"):
        return path
    if path.startswith("\\\\"):
        return "\\\\?\\UNC\\" + path[2:]
    return "\\\\?\\" + path


def chunk_codecs(archive):
    """The codec id of every chunk of `archive` (CONTRACTS section 3.4: 0 STORE, 1 ZSTD, 2 LZMA2,
    3 PPMD7), read with the fuzzer's format reader. The file is mapped, so only its trailer and
    index frames are read."""
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "fuzz"))
    import purrfmt
    with open(lp(archive), "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as m:
        return [c["codec"] for c in purrfmt.read_index(m).chunks]


def show(text):
    """Text that is safe to print: names with unpaired surrogates would not encode."""
    return str(text).encode("utf-8", "backslashreplace").decode("utf-8")


def encode_path(path):
    """compurr_core::encode_path (CONTRACTS section 7)."""
    try:
        path.encode("utf-8")
        if not path.startswith("hex:"):
            return path
    except UnicodeEncodeError:
        pass
    return "hex:" + path.encode("utf-16-le", "surrogatepass").hex()


def decode_path(field):
    if field.startswith("hex:"):
        return bytes.fromhex(field[4:]).decode("utf-16-le", "surrogatepass")
    return field


def write(path, data=b""):
    os.makedirs(lp(os.path.dirname(path)), exist_ok=True)
    with open(lp(path), "wb") as f:
        f.write(data)


def text_bytes(rng, size):
    words = [b"purr", b"loaf", b"archive", b"folder", b"quiet", b"small", b"files", b"every", b"bit",
             b"back", b"window", b"drop", b"the", b"a", b"of", b"and", b"0123456789", b"\r\n"]
    out = b" ".join(rng.choices(words, k=size // 5 + 16))
    return out[:size]


def scan(path, rel, into, links):
    """Adds `path` and everything below it to `into` under the relative name `rel` (a tuple). A file
    is recorded with its path where `tree` then puts its hash. Symlinks, junctions and mount points
    are not followed; their relative names go to `links`."""
    st = os.lstat(lp(path))
    if st.st_file_attributes & REPARSE:
        links.append(rel)
    elif stat.S_ISDIR(st.st_mode):
        into[rel] = ("d", st.st_file_attributes & KEPT_ATTRS, st.st_mtime_ns // 100)
        for name in os.listdir(lp(path)):
            scan(os.path.join(path, name), rel + (name,), into, links)
    else:
        into[rel] = ("f", st.st_size, path, st.st_mtime_ns // 100, st.st_file_attributes & KEPT_ATTRS)


def sha256_of(path):
    h = hashlib.sha256()
    with open(lp(path), "rb") as f:
        while block := f.read(8 * MIB):
            h.update(block)
    return h.hexdigest()


def tree(roots):
    """What is on disk below each (path, relative name) of `roots`: ({relative name: record}, links).
    Files: ("f", size, sha256, mtime in 100 ns, attributes). Folders: ("d", attributes, mtime in 100 ns)."""
    into, links = {}, []
    for path, rel in roots:
        scan(path, rel, into, links)
    files = [rel for rel, v in into.items() if v[0] == "f"]
    with ThreadPoolExecutor(8) as pool:     # one by one, opening 100,000 small files takes minutes
        for rel, digest in zip(files, pool.map(sha256_of, [into[rel][2] for rel in files])):
            into[rel] = into[rel][:2] + (digest,) + into[rel][3:]
    return into, links


def differences(expected, actual, limit=8):
    out = []
    for rel in sorted(set(expected) | set(actual)):
        e, a = expected.get(rel), actual.get(rel)
        if e != a:
            name = show("/".join(rel))
            if e is None:
                out.append("unexpected in the extraction: " + name)
            elif a is None:
                out.append("missing from the extraction: " + name)
            else:
                fields = (("kind", "size", "sha256", "mtime", "attributes") if e[0] == "f"
                          else ("kind", "attributes", "mtime"))
                which = [fields[i] for i in range(min(len(e), len(a))) if e[i] != a[i]] or ["kind"]
                out.append("%s differs in %s" % (name, ", ".join(which)))
    if len(out) > limit:
        out = out[:limit] + ["... and %d more" % (len(out) - limit)]
    return out


def remove_tree(path):
    """Deletes a tree with read-only files, long paths and links in it. Links are removed, never followed."""
    path = lp(path)
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return
    if st.st_file_attributes & REPARSE:
        (os.rmdir if st.st_file_attributes & stat.FILE_ATTRIBUTE_DIRECTORY else os.unlink)(path)
    elif stat.S_ISDIR(st.st_mode):
        for name in os.listdir(path):
            remove_tree(os.path.join(path, name))
        os.rmdir(path)
    else:
        if st.st_file_attributes & stat.FILE_ATTRIBUTE_READONLY:
            os.chmod(path, stat.S_IWRITE)
        os.unlink(path)


class Done:
    """One finished purr process."""

    def __init__(self, code, out, err, peak, secs):
        self.code, self.out, self.err, self.peak, self.secs = code, out, err, peak, secs

    def json(self):
        for line in self.out.splitlines():
            if line.startswith("{"):
                return json.loads(line)
        return {}

    def events(self, kind):
        return [line.split("\t") for line in self.out.splitlines() if line.split("\t")[0] == kind]


class Stress:
    def __init__(self, purr, work, timeout):
        self.purr, self.work, self.timeout = purr, work, timeout
        self.namespace = "int-stress-" + uuid.uuid4().hex[:8]
        self.env = dict(os.environ, COMPURR_TEST=self.namespace)
        self.data_dir = os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", self.namespace)
        self.rows = []      # (case, check, passed, detail)
        self.case = ""

    # ---- recording

    def check(self, name, passed, detail=""):
        self.rows.append((self.case, name, bool(passed), detail))
        print("%s  %-10s %-34s %s" % ("PASS" if passed else "FAIL", self.case, name, show(detail)), flush=True)
        return bool(passed)

    def not_run(self, name, why):
        """A check this machine cannot make; neither passed nor failed."""
        self.rows.append((self.case, name, None, why))
        print("NOT RUN  %-10s %-34s %s" % (self.case, name, show(why)), flush=True)

    # ---- running purr

    def run(self, args, stdin_text=None, events=False):
        """Runs purr.exe to its end. With `events` the input stays open until the process has ended
        (its end would cancel the job)."""
        start = time.monotonic()
        proc = subprocess.Popen(
            [self.purr] + args, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            stdin=subprocess.PIPE if events or stdin_text is not None else subprocess.DEVNULL,
            creationflags=subprocess.CREATE_NO_WINDOW)
        handle = k32.OpenProcess(0x1000, False, proc.pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        got = {}

        def drain(name, pipe):
            got[name] = pipe.read().decode("utf-8", "replace")

        readers = [threading.Thread(target=drain, args=(n, p), daemon=True)
                   for n, p in (("out", proc.stdout), ("err", proc.stderr))]
        for t in readers:
            t.start()
        try:
            if stdin_text is not None:
                proc.stdin.write(stdin_text.encode("utf-8"))
                proc.stdin.flush()
                if not events:
                    proc.stdin.close()
            code = None
            try:
                while code is None:     # short steps: one long wait on Windows does not see Ctrl+C
                    try:
                        code = proc.wait(0.5)
                    except subprocess.TimeoutExpired:
                        if time.monotonic() - start >= self.timeout:
                            proc.kill()
                            proc.wait()
                            code = "timeout after %d s" % self.timeout
            except BaseException:       # Ctrl+C included: the child must not outlive the wait
                proc.kill()
                proc.wait()
                raise
            if proc.stdin and not proc.stdin.closed:
                try:
                    proc.stdin.close()
                except OSError:
                    pass
            for t in readers:
                t.join()
            counters = ProcessMemoryCounters()
            counters.cb = ctypes.sizeof(counters)
            peak = None
            if handle and psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
                peak = counters.PeakPagefileUsage
        finally:
            if handle:
                k32.CloseHandle(handle)
        return Done(code, got.get("out", ""), got.get("err", ""), peak, time.monotonic() - start)

    def job(self, name, args, ok_codes=(0,), **kw):
        """Runs one purr job and records its exit code, its memory and what it left behind."""
        done = self.run(args, **kw)
        j = done.json()
        tail = (done.err.strip() or j.get("message", ""))[-300:]
        self.check(name + ": exit code", done.code in ok_codes,
                   "%s in %.1f s%s" % (done.code, done.secs, "" if done.code in ok_codes else "; " + tail))
        need = max(DEFAULT_BUDGET_MIB * MIB, j.get("decode_need_bytes", 0))
        peaks = [p for p in (done.peak, j.get("peak_commit_bytes")) if p is not None]
        self.check(name + ": peak memory", peaks and max(peaks) <= need * 1.10,
                   "%.1f MiB of %.1f MiB allowed" % (max(peaks) / MIB, need * 1.10 / MIB) if peaks else "not readable")
        pending = os.path.join(self.data_dir, "pending")
        left = os.listdir(pending) if os.path.isdir(pending) else []
        if left:
            self.check(name + ": journal removed", False, "%d files left in %s" % (len(left), pending))
        return done

    def no_part_files(self, folder):
        left = [n for n in os.listdir(lp(folder)) if ".part-" in n]
        if left:
            self.check("no part file left", False, "%s in %s" % (show(left), show(folder)))

    def round_trip(self, label, inputs, archive, expected, compress_args=None, extract_into=None, untimed=(),
                   **compress_kw):
        """compress -> test -> extract -> compare. `expected` maps relative names below the archive
        root to the records of `tree`; `untimed` goes to `unpack`. Returns the Done of the compress step."""
        tag = label + " " if label else ""
        packed = self.job(tag + "compress", compress_args or ["c", "--json", "-o", archive] + inputs, **compress_kw)
        if not os.path.isfile(lp(archive)):
            self.check(tag + "archive exists", False, show(archive))
            return packed
        self.no_part_files(os.path.dirname(archive))
        self.unpack(tag, archive, expected, extract_into, untimed)
        return packed

    def unpack(self, tag, archive, expected, extract_into=None, untimed=()):
        """test -> extract -> compare. A folder named in `untimed` (relative names as in the records) is
        compared without its modification time: the time is dropped from its record in a copy of
        `expected` and in the extracted tree. The caller's `expected` is left as it was."""
        self.job(tag + "test", ["t", "--json", archive])
        out = extract_into or os.path.join(self.work, self.case, "out-" + uuid.uuid4().hex[:6])
        os.makedirs(lp(out), exist_ok=True)
        self.job(tag + "extract", ["x", "--json", "-o", out, archive])
        self.no_part_files(out)
        # One top-level entry comes out under its own name; several come out in one folder (section 12).
        root = out
        if len({rel[0] for rel in expected}) != 1:
            children = os.listdir(lp(out))
            if len(children) != 1:
                self.check(tag + "trees equal", False, "expected one folder in the destination, found %s" % show(children))
                return
            root = os.path.join(out, children[0])
        actual, links = tree([(os.path.join(root, name), (name,)) for name in os.listdir(lp(root))])
        expected = dict(expected)
        for rel in untimed:
            for records in (expected, actual):
                if rel in records and records[rel][0] == "d":
                    records[rel] = records[rel][:2]
        diff = differences(expected, actual) + ["a link was extracted: " + show("/".join(r)) for r in links]
        files = sum(1 for v in expected.values() if v[0] == "f")
        self.check(tag + "trees equal", not diff,
                   "; ".join(diff) if diff else "%d files, %d folders" % (files, len(expected) - files))

    def listing(self, archive):
        done = self.run(["l", archive])
        return [line.split("\t")[0] for line in done.out.splitlines()] if done.code == 0 else None

    def expected_of(self, inputs):
        return tree([(path, (os.path.basename(path),)) for path in inputs])

    # ---- cases

    def case_empty(self, d):
        one = os.path.join(d, "empty.bin")
        write(one)
        expected, _ = self.expected_of([one])
        # No -o: the archive must appear beside the input as empty.bin.purr (section 12).
        self.round_trip("empty file", [one], one + ".purr", expected, compress_args=["c", "--json", one])

        folder = os.path.join(d, "empty folder")
        os.makedirs(folder)
        expected, _ = self.expected_of([folder])
        self.round_trip("empty folder", [folder], os.path.join(d, "empty-folder.purr"), expected)

        mix = os.path.join(d, "mix")
        for name in ("a.txt", "b.bin", "sub/c.dat", "sub/deeper/d"):
            write(os.path.join(mix, name))
        write(os.path.join(mix, "sub", "one byte.bin"), b"\x00")
        os.makedirs(os.path.join(mix, "nothing here", "nor here"))
        # Attributes that must come back (section 12), on empty files and on a folder.
        for name, attrs in (("a.txt", stat.FILE_ATTRIBUTE_READONLY), ("b.bin", stat.FILE_ATTRIBUTE_HIDDEN),
                            ("sub/c.dat", stat.FILE_ATTRIBUTE_READONLY | stat.FILE_ATTRIBUTE_HIDDEN),
                            ("nothing here", stat.FILE_ATTRIBUTE_DIRECTORY | stat.FILE_ATTRIBUTE_HIDDEN)):
            if not k32.SetFileAttributesW(lp(os.path.join(mix, name)), attrs):
                raise OSError("could not set attributes: error %d" % ctypes.get_last_error())
        expected, _ = self.expected_of([mix])
        self.round_trip("empty files in a tree", [mix], os.path.join(d, "mix.purr"), expected)

    def case_big(self, d):
        size, block = 5 * GIB, 64 * MIB
        free = shutil.disk_usage(d).free
        if not self.check("free disk space", free > 17 * GIB, "%.1f GiB free, 17 GiB wanted" % (free / GIB)):
            return
        big = os.path.join(d, "five-gib.bin")
        archive = os.path.join(d, "five-gib.purr")
        rng = random.Random(5)
        # Mostly data that does not compress, so the archive passes 4 GiB as well as the input.
        with open(big, "wb") as f:
            for _ in range(size // block):
                f.write(rng.randbytes(block))
            # Stretches of zeros and text across the offsets where 32-bit counters wrap. The engine stores a
            # file like this whole, so they vary the content at those offsets and do not test a codec there.
            for offset, data in (
                    (GIB - 3, bytes(200 * MIB)),
                    (2 * GIB - MIB, text_bytes(rng, 2 * MIB)),
                    (4 * GIB - MIB - 7, text_bytes(rng, 2 * MIB + 7)),
                    (size - 9 * MIB, text_bytes(rng, 5 * MIB))):
                f.seek(offset)
                f.write(data)
        expected, _ = self.expected_of([big])
        self.check("input is 5 GiB", expected[("five-gib.bin",)][1] == size, "%d bytes" % expected[("five-gib.bin",)][1])
        self.round_trip("", [big], archive, expected)
        if os.path.isfile(archive):
            self.check("archive passes 4 GiB", os.path.getsize(archive) > 4 * GIB, "%d bytes" % os.path.getsize(archive))

    def case_big_lzma2(self, d):
        size = 4 * GIB + 300 * MIB + 12_345     # chunks at offsets past 2^32, and a short last one
        free = shutil.disk_usage(d).free
        room = "%.1f GiB free, 17 GiB wanted" % (free / GIB)
        if free < 17 * GIB:
            self.not_run("free disk space", room)
            return
        self.check("free disk space", True, room)
        big = os.path.join(d, "compressible.bin")
        archive = os.path.join(d, "compressible.purr")
        rng = random.Random(13)
        # Fresh random bytes, each run followed by a copy of what came up to 32 KiB before it: about
        # half compresses away. On text or on copies of a small pool PPMd wins the engine's trial; on
        # this LZMA2 wins it (measured on 80 MiB: every chunk LZMA2, 51% of the input).
        with open(big, "wb") as f:
            left = size
            while left:
                block = bytearray(rng.randbytes(4096))
                while len(block) < min(left, 64 * MIB):
                    block += rng.randbytes(rng.randrange(256, 2048))
                    length = rng.randrange(256, 2048)
                    start = len(block) - rng.randrange(length, min(len(block), 32768) + 1)
                    block += block[start:start + length]
                del block[min(left, 64 * MIB):]
                f.write(block)
                left -= len(block)
        expected, _ = self.expected_of([big])
        self.check("input passes 4 GiB", expected[("compressible.bin",)][1] == size,
                   "%d bytes" % expected[("compressible.bin",)][1])
        self.round_trip("", [big], archive, expected)
        if os.path.isfile(archive):
            codecs = chunk_codecs(archive)
            self.check("every chunk is LZMA2", codecs and set(codecs) == {2},
                       "%d chunks, codec ids %s; archive %d bytes, %.2f%% of the input"
                       % (len(codecs), sorted(set(codecs)), os.path.getsize(archive),
                          100 * os.path.getsize(archive) / size))

    def case_tiny(self, d):
        root = os.path.join(d, "many")
        for i in range(100_000):
            folder = os.path.join(root, "d%02d" % (i // 1000), "s%d" % (i // 100 % 10))
            if i % 100 == 0:
                os.makedirs(folder)
            with open(os.path.join(folder, "f%05d.txt" % i), "wb") as f:
                f.write(b"file %d\n" % i * (i % 7))     # every seventh file is empty
        expected, _ = self.expected_of([root])
        files = sum(1 for v in expected.values() if v[0] == "f")
        self.check("input has 100,000 files", files == 100_000, "%d files" % files)
        self.round_trip("", [root], os.path.join(d, "many.purr"), expected)

    def case_long(self, d):
        root = os.path.join(d, "long")
        deep = root
        step = "a folder with a fairly long name to pass the old limit"
        while len(deep) < len(root) + 300:
            deep = os.path.join(deep, step)
        mid_file = os.path.join(deep, "deep file.txt")
        write(mid_file, b"more than 260 characters from the drive root\n")
        os.makedirs(lp(os.path.join(deep, "empty and deep")))
        deeper = deep
        while len(deeper) < len(root) + 1200:
            deeper = os.path.join(deeper, step)
        write(os.path.join(deeper, "n" * 251 + ".txt"), b"a 255 character name at the bottom\n")
        write(os.path.join(root, "d" * 255, "f" * 255), b"255 characters twice\n")
        expected, _ = self.expected_of([root])
        longest = max(len(os.path.join(d, *rel)) for rel in expected)
        self.check("input paths pass 260", longest > 1200, "longest input path is %d characters" % longest)
        self.round_trip("folder", [root], os.path.join(d, "long.purr"), expected)

        # A long path as the input itself, the archive beside it, and a long destination.
        expected, _ = self.expected_of([mid_file])
        self.check("direct input passes 260", len(mid_file) > 260, "%d characters" % len(mid_file))
        self.round_trip("deep input", [mid_file], mid_file + ".purr", expected, compress_args=["c", "--json", mid_file],
                        extract_into=os.path.join(deep, "extracted here"))
        os.remove(lp(mid_file + ".purr"))
        shutil.rmtree(lp(os.path.join(deep, "extracted here")))

    def case_names(self, d):
        root = os.path.join(d, "names")
        hi, lo = "\ud83d", "\ude3a"     # the two halves of an emoji
        try:
            oem = bytes(range(0x80, 0x100)).decode("cp%d" % k32.GetOEMCP())
        except (LookupError, UnicodeDecodeError):
            oem = bytes(range(0x80, 0x100)).decode("cp437")
        odd = ["lone high " + hi + ".txt", "lone low " + lo + ".txt", hi + " leads", "ends " + lo,
               "swapped " + lo + hi + ".txt", "two highs " + hi + hi + " x.txt", "beyond the BMP \U0001f63a.txt",
               "noncharacters \uffff\ufffe.txt", "private use \ue000\uf8ff.txt",
               "na\u00efve caf\u00e9.txt", "\u65e5\u672c\u8a9e\u306e\u30d5\u30a1\u30a4\u30eb.txt",
               "\u0395\u03bb\u03bb\u03b7\u03bd\u03b9\u03ba\u03ac.txt", "\u041a\u0438\u0440\u0438\u043b\u043b\u0438\u0446\u0430.txt",
               "\u05e2\u05d1\u05e8\u05d9\u05ea.txt", "combining e\u0301 and \u00e9.txt",
               "a [b] {c} (d) #1 %20 & ' ` ~ ! @ $ ^ + = , ;.txt",
               "hex looks like the protocol form", ".starts with a dot", "trailing.dots..txt"]
        odd += ["oem %d %s.txt" % (i, oem[i:i + 32]) for i in range(0, len(oem), 32)]
        odd += ["oem box %s.txt" % bytes(range(0xB0, 0xCF)).decode("cp437")]
        for n in odd:
            write(os.path.join(root, n), n.encode("utf-16-le", "surrogatepass"))
        write(os.path.join(root, "folder " + hi, "inside " + lo + ".txt"), b"in a folder with half a pair in its name\n")
        os.makedirs(os.path.join(root, "empty " + lo))
        expected, _ = self.expected_of([root])
        on_disk = set(os.listdir(lp(root)))
        self.check("input names exist as written", set(odd) <= on_disk, "%d names" % len(on_disk))
        self.round_trip("folder", [root], os.path.join(d, "names.purr"), expected)

        # The same kind of name as the input itself: on the command line (the archive name then
        # carries it too) and through --stdin-paths in the protocol's hex form.
        single = os.path.join(root, odd[0])
        expected, _ = self.expected_of([single])
        self.round_trip("argv", [single], single + ".purr", expected, compress_args=["c", "--json", single])
        os.remove(lp(single + ".purr"))
        self.check("hex form used", encode_path(single).startswith("hex:"), encode_path(single)[:40])
        archive = os.path.join(d, "stdin-paths.purr")
        self.round_trip("stdin-paths", [single], archive, expected,
                        compress_args=["c", "--json", "--stdin-paths", "-o", archive],
                        stdin_text=encode_path(single) + "\n\n")

    def case_own_output(self, d):
        root = os.path.join(d, "box")
        rng = random.Random(7)
        write(os.path.join(root, "notes.txt"), text_bytes(rng, 300_000))
        write(os.path.join(root, "sub", "data.bin"), rng.randbytes(200_000))
        write(os.path.join(root, "sub", "empty.bin"))
        expected, _ = self.expected_of([root])

        # 1. -o names a file inside the folder being packed.
        inside = os.path.join(root, "box.purr")
        # The archive is published inside box while the job runs, so box's own time cannot be compared.
        packed = self.round_trip("file inside", [root], inside, expected, untimed=[("box",)],
                                 compress_args=["c", "--events", "-o", inside, root], events=True, ok_codes=(1,))
        self.only_warnings(packed, WARN_OUTPUT, "file inside")
        self.archive_lacks("file inside", inside, [".purr", ".part-"])

        # 2. The destination folder is the input itself. box.purr from step 1 is now an ordinary file
        #    of the folder and must be packed; the new archive (box (2).purr) must not.
        expected, _ = self.expected_of([root])
        packed = self.job("folder inside compress", ["auto", "--events", "-o", root, root], ok_codes=(1,), events=True)
        self.no_part_files(root)
        self.only_warnings(packed, WARN_OUTPUT, "folder inside")
        made = [decode_path(e[11]) for e in packed.events("D") if len(e) > 11]
        if not self.check("folder inside: archive is in the folder",
                          len(made) == 1 and os.path.dirname(made[0]) == root and os.path.isfile(lp(made[0])), show(made)):
            return
        second = os.path.join(d, "second.purr")
        os.replace(made[0], second)
        self.unpack("folder inside ", second, expected, untimed=[("box",)])
        names = self.listing(second) or []
        self.check("folder inside: earlier archive is packed, the new one is not",
                   "box/box.purr" in names and not any(".part-" in n or n.endswith(os.path.basename(made[0])) for n in names),
                   "%d entries" % len(names))

    def only_warnings(self, done, kind, label):
        kinds = sorted({int(e[1]) for e in done.events("W")})
        self.check(label + ": an 'output skipped' warning and no other", kinds == [kind], "warning kinds %s" % kinds)

    def archive_lacks(self, label, archive, fragments):
        names = self.listing(archive)
        bad = None if names is None else [n for n in names if any(f in n for f in fragments)]
        self.check(label + ": archive does not hold itself", bad == [], "purr l failed" if names is None else show(bad))

    def case_links(self, d):
        rng = random.Random(11)
        outside = os.path.join(d, "outside")
        secret = os.path.join(outside, "must-not-be-packed.txt")
        write(secret, b"reached through a link only\n")
        root = os.path.join(d, "tree")
        write(os.path.join(root, "real.txt"), text_bytes(rng, 100_000))
        write(os.path.join(root, "sub", "real.bin"), rng.randbytes(50_000))
        loose = os.path.join(d, "loose.txt")
        write(loose, b"an ordinary file given next to the links\n")

        links = {}  # path -> what it is
        for path in (os.path.join(root, "junction"), os.path.join(root, "sub", "junction below"),
                     os.path.join(d, "junction as input")):
            r = subprocess.run(["cmd", "/c", "mklink", "/J", path, outside], capture_output=True,
                               stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
            if r.returncode == 0:
                links[path] = "junction"
        unprivileged = False
        for path, target, is_dir in ((os.path.join(root, "file symlink.txt"), secret, False),
                                     (os.path.join(root, "folder symlink"), outside, True)):
            try:
                os.symlink(target, path, target_is_directory=is_dir)
                links[path] = "folder symlink" if is_dir else "file symlink"
            except OSError as e:
                unprivileged |= getattr(e, "winerror", None) == 1314  # ERROR_PRIVILEGE_NOT_HELD
                print("      could not make %s: %s" % (os.path.basename(path), e.strerror))
        kinds = set(links.values())
        self.check("junction made", "junction" in kinds, "%d junctions" % sum(v == "junction" for v in links.values()))
        if "file symlink" not in kinds and unprivileged:
            self.not_run("file symlink made", "symlinks need Developer Mode or elevation on this PC: "
                                              "the symlink checks are not run, the junctions are")
        else:
            self.check("file symlink made", "file symlink" in kinds)

        inputs = [root, loose] + ([os.path.join(d, "junction as input")] if os.path.join(d, "junction as input") in links else [])
        expected, skipped = self.expected_of(inputs)
        self.check("the links are left out of the comparison", len(skipped) == len(links), "%d links" % len(skipped))
        before = self.expected_of([outside])[0]
        archive = os.path.join(d, "links.purr")
        packed = self.round_trip("", inputs, archive, expected,
                                 compress_args=["c", "--events", "-o", archive] + inputs, events=True, ok_codes=(1,))
        warned = sorted(decode_path(e[3]).lower() for e in packed.events("W")
                        if len(e) > 3 and int(e[1]) == WARN_REPARSE)
        other = sorted({int(e[1]) for e in packed.events("W")} - {WARN_REPARSE})
        self.check("one 'link skipped' warning per link", warned == sorted(p.lower() for p in links) and not other,
                   "%d warnings for %d links; other kinds %s" % (len(warned), len(links), other))
        names = self.listing(archive)
        bad = None if names is None else [n for n in names if "junction" in n or "symlink" in n or "must-not" in n]
        self.check("archive holds no link and nothing behind one", bad == [], "purr l failed" if names is None else show(bad))
        self.check("the links' target is untouched", self.expected_of([outside])[0] == before, "")

    # ---- driver

    CASES = [("empty", case_empty), ("big", case_big), ("tiny", case_tiny), ("long", case_long),
             ("names", case_names), ("own-output", case_own_output), ("links", case_links),
             ("big-lzma2", case_big_lzma2)]
    NAMED_ONLY = {"big-lzma2"}  # long: runs only when --only names it

    def run_cases(self, only, keep):
        for name, fn in self.CASES:
            if (only and name not in only) or (not only and name in self.NAMED_ONLY):
                continue
            self.case = name
            folder = os.path.join(self.work, name)
            os.makedirs(folder)
            start = time.monotonic()
            try:
                fn(self, folder)
            except Exception as e:  # a broken case must not hide the others
                self.check("case ran to its end", False, "%s: %s" % (type(e).__name__, e))
            print("      %s took %.0f s" % (name, time.monotonic() - start), flush=True)
            if not keep:
                remove_tree(folder)     # frees the disk before the next case

    def clean(self):
        remove_tree(self.work)
        remove_tree(self.data_dir)
        try:
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test\\" + self.namespace)
        except OSError:
            pass


def main():
    ap = argparse.ArgumentParser(description="Stress round trips for purr.exe")
    ap.add_argument("--bin-dir", required=True, help="folder that holds purr.exe")
    ap.add_argument("--work-root", default=tempfile.gettempdir(), help="where the new work folder is made")
    ap.add_argument("--only", default="", help="comma-separated case names: " + ", ".join(n for n, _ in Stress.CASES))
    ap.add_argument("--timeout", type=int, default=7200, help="seconds allowed for one purr process")
    ap.add_argument("--keep", action="store_true", help="leave the work folder in place")
    args = ap.parse_args()
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")

    purr = os.path.join(os.path.abspath(args.bin_dir), "purr.exe")
    only = {n for n in args.only.split(",") if n}
    unknown = only - {n for n, _ in Stress.CASES}
    if sys.platform != "win32" or not os.path.isfile(purr) or unknown or not os.path.isdir(args.work_root):
        print("usage problem: %s" % ("unknown case %s" % sorted(unknown) if unknown else
                                     "purr.exe not found in --bin-dir, --work-root missing, or not Windows"))
        return 2
    work = os.path.join(os.path.abspath(args.work_root), "compurr-stress-" + uuid.uuid4().hex[:8])
    os.makedirs(work)
    s = Stress(purr, work, args.timeout)
    print("purr: %s\nwork folder: %s\nnamespace: %s" % (purr, work, s.namespace), flush=True)
    try:
        s.run_cases(only, args.keep)
    finally:
        if args.keep:
            print("kept: %s" % work)
        else:
            s.clean()

    failed = [r for r in s.rows if r[2] is False]
    idle = [r for r in s.rows if r[2] is None]
    print("\n%-12s %s" % ("case", "result"))
    for name, _ in Stress.CASES:
        rows = [r for r in s.rows if r[0] == name]
        if rows:
            bad = sum(1 for r in rows if r[2] is False)
            ran = sum(1 for r in rows if r[2] is not None)
            tail = ", %d not run" % (len(rows) - ran) if ran < len(rows) else ""
            print("%-12s %s" % (name, "ok (%d checks%s)" % (ran, tail) if not bad else "FAILED (%d of %d checks)" % (bad, ran)))
    for case, name, _, detail in failed:
        print("FAIL  %s  %s  %s" % (case, name, show(detail)))
    for case, name, _, detail in idle:
        print("NOT RUN  %s  %s  %s" % (case, name, show(detail)))
    print("%d checks, %d failed, %d not run" % (len(s.rows) - len(idle), len(failed), len(idle)))
    return 1 if failed or not s.rows else 0


if __name__ == "__main__":
    sys.exit(main())
