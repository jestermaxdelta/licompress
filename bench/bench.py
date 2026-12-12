"""Compurr benchmark harness (Python standard library only). See bench/README.md.

  fetch     download competitors and corpora into the cache, check SHA-256, unpack
  gen       build the generated corpora
  run       compress, extract and compare; write <cache>/runs/<run_id>.json and latest.json
  idle      idle probe of compurr.exe (asleep, tray, busy, after_use) into the latest run file
  startup   15 launches of compurr.exe, median of the app's own start-up counter
  report    write bench/results/stats.json (README data); --check fails on drift
  selftest  check the measurement core against children with known cost
"""

import argparse
import contextlib
import ctypes
import ctypes.wintypes as w
import fnmatch
import hashlib
import json
import os
import shutil
import stat
import statistics
import subprocess
import sys
import time
import tomllib
import urllib.error
import urllib.request
import uuid
import winreg
import zipfile

BENCH = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # .pyc files would carry the absolute path of bench/
if BENCH not in sys.path:
    sys.path.insert(0, BENCH)

import privacy  # noqa: E402
import report  # noqa: E402
import winproc  # noqa: E402

REPO = os.path.dirname(BENCH)
UA = "benchmark-fetch/1.0"  # generic on purpose: no user, path or project detail leaves the machine
TOOL_ORDER = ["compurr", "7zip", "zstd", "xz", "winrar", "bandizip", "wintar", "compress-archive"]
VARIANTS = ["verify", "noverify", "notyped", "budget1g"]
WINTAR = "C:/Windows/System32/tar.exe"


def logical_processors():
    """Logical processors of every processor group, as Windows schedules them (8 on the project machine:
    8 cores, no SMT), not what the CPU model's name suggests."""
    return ctypes.windll.kernel32.GetActiveProcessorCount(0xFFFF) or os.cpu_count() or 1


# PLAN.md 12 and CONTRACTS.md 13.1, the quiet rule: before every timing the harness waits up to `wait_s`
# seconds for a hold of `hold_s` seconds in which the whole machine used at most `threshold` of its CPU
# (by default one logical processor's worth). The timing is quiet only when it had that hold and what
# everything else used while it ran (busy_during) also stayed at or under `threshold`.
QUIET = {"threshold": 1 / logical_processors(), "hold_s": 1, "wait_s": 60}
LONG_STEP_S = 30  # a default-thread step this long in its first repetition is not repeated (outside Compurr verify)
MISSED_IN_A_ROW = 10  # this many missed quiet windows in a row stop the run
STOPPED_BUSY = 3  # exit code of a run stopped by MISSED_IN_A_ROW


def quiet_verdict(hold, busy_during, threshold):
    """CONTRACTS.md 13.1: quiet only with a hold before the step and busy_during at or under the threshold."""
    return bool(hold) and busy_during is not None and busy_during <= threshold


def log(*a):
    print(*a, flush=True)


# ---------------------------------------------------------------- places


def cache_root():
    return os.path.abspath(os.environ.get("COMPURR_BENCH_CACHE")
                           or os.path.join(os.environ["LOCALAPPDATA"], "compurr-bench-cache"))


def cache(*parts):
    return os.path.join(cache_root(), *parts)


def bin_dir(arg=None):
    return os.path.abspath(arg or os.environ.get("COMPURR_BIN_DIR") or os.path.join(REPO, "target", "release"))


def long(path):
    path = os.path.abspath(path)
    return path if path.startswith("\\\\?\\") else "\\\\?\\" + path


def manifest(name):
    with open(os.path.join(BENCH, name), "rb") as f:
        return tomllib.load(f)


def scrubber(bin_path=None):
    return privacy.Scrubber({"bin": bin_dir(bin_path), "corpus": cache("corpora"), "out": cache("work"),
                             "tools": cache("tools")})


def rmtree(path):
    """Deletes a tree even when it holds read-only files, long paths or links (links are not followed)."""
    if not os.path.lexists(path):
        return

    def onexc(func, p, exc):
        os.chmod(p, 0o666)
        func(p)

    if os.path.isdir(path) and not os.path.islink(path) and not os.path.isjunction(path):
        shutil.rmtree(long(path), onexc=onexc)
    else:
        try:
            os.chmod(path, 0o666)
        except OSError:
            pass
        os.remove(path) if not os.path.isdir(path) else os.rmdir(path)


def sha256_file(path):
    with open(long(path), "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def link_or_copy(src, dst):
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    try:
        os.link(long(src), long(dst))
    except OSError:
        shutil.copy2(long(src), long(dst))


# ---------------------------------------------------------------- fetch


def http_get(url, dest, tries=4):
    """Streams url into dest; returns (bytes, sha256). Backs off on 403/429/5xx."""
    delay = 5.0
    for i in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            h = hashlib.sha256()
            n = 0
            with urllib.request.urlopen(req, timeout=300) as r, open(dest, "wb") as f:
                while True:
                    chunk = r.read(1 << 20)
                    if not chunk:
                        break
                    f.write(chunk)
                    h.update(chunk)
                    n += len(chunk)
            return n, h.hexdigest()
        except (urllib.error.URLError, OSError) as e:
            code = getattr(e, "code", 0)
            if i + 1 == tries or (code and code not in (403, 429) and code < 500):
                raise
            wait = float(getattr(e, "headers", {}).get("Retry-After") or delay) if code == 429 else delay
            log("  retry in %.0f s (%s)" % (wait, e))
            time.sleep(wait)
            delay *= 2
    raise RuntimeError("unreachable")


def fetch_one(kind, did, entry):
    """Downloads one manifest entry into its own folder and checks it. Returns (path or None, why)."""
    folder = cache("downloads", did)
    name = entry.get("file") or entry["url"].rsplit("/", 1)[-1].split("?")[0]
    path = os.path.join(folder, name)
    want = entry.get("sha256", "")
    candidates = [(entry["url"], entry.get("bytes"), want)]
    if entry.get("mirror"):
        candidates.append((entry["mirror"], entry.get("mirror_bytes"), entry.get("mirror_sha256", "")))
    if os.path.exists(path):  # a copy checked earlier against the primary or the mirror hash is kept
        have = sha256_file(path)
        if any(sha and have == sha for _, _, sha in candidates):
            return path, ""
    why = ""
    for url, size, sha in candidates:
        if os.path.exists(path) and not want:
            got_size, got_sha = os.path.getsize(path), sha256_file(path)
        else:
            rmtree(folder)
            os.makedirs(folder)
            log("  %s %s: downloading %s" % (kind, did, url))
            try:
                got_size, got_sha = http_get(url, path)
            except Exception as e:  # noqa: BLE001 - any network failure becomes a reason
                why = "download failed: %s" % e
                continue
        if not sha:
            log("  PIN %s %s: bytes = %d, sha256 = \"%s\" (add it to the manifest; not unpacked until then)"
                % (kind, did, got_size, got_sha))
            return None, "no pinned sha256 in the manifest yet (downloaded %d bytes, sha256 %s)" % (got_size, got_sha)
        if got_sha == sha and (not size or got_size == size):
            if url != entry["url"]:
                log("  %s %s: primary failed, mirror %s used" % (kind, did, url))
            return path, ""
        why = "sha256 mismatch for %s: got %s, %d bytes" % (url, got_sha, got_size)
        log("  " + why)
    return None, why


def unpack(src, dst, how, tools_ready, archive_type=""):
    """Unpacks a checked download into a new folder dst. Installers are opened as archives, never run."""
    rmtree(dst)
    os.makedirs(dst)
    if how == "zip":
        with zipfile.ZipFile(src) as z:
            z.extractall(dst)
    elif how == "none":
        link_or_copy(src, os.path.join(dst, os.path.basename(src)))
    elif how in ("7zr", "7z"):
        exe = tools_ready.get("7zr" if how == "7zr" else "7zip-full")
        if not exe:
            raise RuntimeError("%s is not available to unpack with" % how)
        typ = ["-t" + archive_type] if archive_type else []
        r = subprocess.run([exe, "x", "-y", "-bso0", "-bsp0"] + typ + ["-o" + dst, src], stdin=subprocess.DEVNULL,
                           capture_output=True, timeout=600, creationflags=winproc.CREATE_NO_WINDOW)
        if r.returncode != 0:
            raise RuntimeError("%s exited %d: %s" % (how, r.returncode, r.stderr.decode(errors="replace")[:300]))
    else:
        raise ValueError("unknown unpack method " + how)
    with open(os.path.join(dst, ".unpacked"), "w") as f:
        f.write(sha256_file(src))


def unpacked_current(src, dst):
    try:
        with open(os.path.join(dst, ".unpacked")) as f:
            return f.read() == sha256_file(src)
    except OSError:
        return False


def tool_banner(exe, args):
    try:
        r = subprocess.run([exe] + args, stdin=subprocess.DEVNULL, capture_output=True, timeout=60,
                           creationflags=winproc.CREATE_NO_WINDOW)
        text = (r.stdout or r.stderr).decode("utf-8", "replace").strip()
        return next((ln.strip() for ln in text.splitlines() if ln.strip()), "")
    except (OSError, subprocess.TimeoutExpired):
        return ""


def cmd_fetch(args):
    tools = manifest("tools.toml")
    corp = manifest("corpora.toml")
    state = {"tools": {}, "downloads": {}, "photos": {}}
    only = set(args.only or [])
    if only and os.path.exists(cache("state.json")):  # a partial fetch keeps what an earlier one found
        with open(cache("state.json"), encoding="utf-8") as f:
            state.update(json.load(f))
    ready = {}
    for tid, t in tools["tool"].items():
        if "url" not in t or (only and tid not in only and t.get("role") != "helper"):
            continue
        path, why = fetch_one("tool", tid, t)
        exe = ""
        if path:
            dst = cache("tools", tid)
            try:
                if not unpacked_current(path, dst):
                    unpack(path, dst, t["unpack"], ready, t.get("unpack_type", ""))
                exe = os.path.join(dst, t["exe"])
                if not os.path.exists(exe):
                    why, exe = "%s not found after unpacking" % t["exe"], ""
            except Exception as e:  # noqa: BLE001
                why = "unpack failed: %s" % e
        if exe:
            ready[tid] = exe
            banner = tool_banner(exe, t.get("version_args", []))
            log("tool %-16s ready: %s" % (tid, banner[:90]))
            state["tools"][tid] = {"ready": True, "exe": exe, "sha256": t["sha256"], "banner": banner}
        else:
            log("tool %-16s NOT READY: %s" % (tid, why))
            state["tools"][tid] = {"ready": False, "why": why}
    for did, d in corp["download"].items():
        if only and did not in only:
            continue
        path, why = fetch_one("download", did, d)
        if path:
            dst = cache("unpacked", did)
            try:
                if not unpacked_current(path, dst):
                    unpack(path, dst, d["unpack"], ready, d.get("unpack_type", ""))
            except Exception as e:  # noqa: BLE001
                path, why = None, "unpack failed: %s" % e
        state["downloads"][did] = {"ready": bool(path), "why": why}
        log("download %-16s %s" % (did, "ready" if path else "NOT READY: " + why))
    if only:
        if "photos" in only and fetch_photos(state):
            for cid, c in corp["corpus"].items():
                if "photos" in c:
                    build_photos(cid)
        privacy.write_json(cache("state.json"), state, privacy.Scrubber())
        log("partial fetch: other corpora were not rebuilt")
        return 0
    photos_ok = fetch_photos(state)
    for cid, c in corp["corpus"].items():
        if "from" in c:
            missing = [d for d in c["from"] if not state["downloads"].get(d, {}).get("ready")]
            if missing:
                log("corpus %-14s NOT BUILT: missing %s" % (cid, ", ".join(missing)))
                continue
            build_from(cid, c)
        elif "photos" in c:
            if photos_ok:
                build_photos(cid)
            else:
                log("corpus %-14s NOT BUILT: %s" % (cid, state["photos"].get("why", "photos not ready")))
    privacy.write_json(cache("state.json"), state, privacy.Scrubber())
    return 0


def photo_ok(path, item):
    """True when the file on disk is the listed one: bytes, the Commons sha1 and, once pinned, sha256."""
    if not os.path.exists(path) or os.path.getsize(path) != item["bytes"]:
        return False
    with open(path, "rb") as f:
        data = f.read()
    pinned = item.get("sha256")
    return hashlib.sha1(data).hexdigest() == item["sha1"] and (not pinned or hashlib.sha256(data).hexdigest() == pinned)


def fetch_photos(state, pause_s=10, max_wait_s=900):
    """The CC0 photo originals, politely: files already here and checked are never asked for again,
    one request at a time with a pause between them, and a refused request (HTTP 429 or 503) waits
    for the server's whole Retry-After and is then tried once more. A request refused twice ends the
    attempt. The corpus is built only from the complete, checked set."""
    listing = os.path.join(BENCH, "photos-cc0.json")
    if not os.path.exists(listing):
        log("photos: bench/photos-cc0.json is missing")
        return False
    with open(listing, encoding="utf-8") as f:
        doc = json.load(f)
    folder = cache("downloads", "photos")
    os.makedirs(folder, exist_ok=True)
    todo = [it for it in doc["files"] if not photo_ok(os.path.join(folder, it["file"]), it)]
    log("photos: %d of %d files already here and checked" % (len(doc["files"]) - len(todo), len(doc["files"])))
    bad, why = 0, ""
    for n, item in enumerate(todo):
        if n:
            time.sleep(pause_s)
        data, retried = None, False
        while data is None:
            try:
                req = urllib.request.Request(item["url"], headers={"User-Agent": UA})
                with urllib.request.urlopen(req, timeout=300) as r:
                    data = r.read()
            except urllib.error.HTTPError as e:
                after = e.headers.get("Retry-After")
                why = "%s answered HTTP %d (Retry-After %s) after %d of %d missing files" % (
                    item["url"].split("/")[2], e.code, after, n, len(todo))
                if e.code not in (429, 503) or retried or not (after or "").isdigit() or int(after) > max_wait_s:
                    break
                retried = True
                log("photos: %s; waiting %s s, then one retry" % (why, after))
                time.sleep(int(after) + 5)
            except (urllib.error.URLError, OSError) as e:
                why = "download failed after %d of %d missing files: %s" % (n, len(todo), e)
                break
        if data is None:
            break
        pinned = item.get("sha256")
        wrong = len(data) != item["bytes"] or hashlib.sha1(data).hexdigest() != item["sha1"]
        if wrong or (pinned and hashlib.sha256(data).hexdigest() != pinned):
            log("  photo %s: size or hash mismatch" % item["file"])
            bad += 1
            continue
        with open(os.path.join(folder, item["file"]), "wb") as f:
            f.write(data)
        why = ""
        log("  photo %s: fetched (%d of %d)" % (item["file"], n + 1, len(todo)))
    have = [it for it in doc["files"] if photo_ok(os.path.join(folder, it["file"]), it)]
    unpinned = [it for it in have if not it.get("sha256")]
    ok = len(have) == len(doc["files"]) and not unpinned
    if len(have) == len(doc["files"]) and unpinned:
        for it in unpinned:
            log("  PIN photo %s: sha256 = \"%s\"" % (it["file"], sha256_file(os.path.join(folder, it["file"]))))
        why = "%d files have no pinned sha256 in photos-cc0.json yet" % len(unpinned)
    state["photos"] = {"files": len(doc["files"]), "have": len(have), "ready": ok, "bad": bad}
    if not ok:
        state["photos"]["why"] = why or "%d files failed their size or hash check" % bad
    log("photos: %d of %d files here and checked%s" % (len(have), len(doc["files"]), "" if ok else "; NOT READY: "
                                                        + state["photos"]["why"]))
    return ok


def walk_files(root):
    """Relative paths of regular files under root; reparse points (links, junctions) are not followed."""
    out, links = [], []
    stack = [""]
    base = long(root)
    while stack:
        rel = stack.pop()
        with os.scandir(os.path.join(base, rel) if rel else base) as it:
            for e in it:
                r = os.path.join(rel, e.name) if rel else e.name
                st = e.stat(follow_symlinks=False)
                if st.st_file_attributes & 0x400:  # FILE_ATTRIBUTE_REPARSE_POINT
                    links.append(r)
                elif e.is_dir(follow_symlinks=False):
                    stack.append(r)
                else:
                    out.append(r)
    return sorted(out), sorted(links)


def build_from(cid, c):
    dst = cache("corpora", cid)
    rmtree(dst)
    os.makedirs(dst)
    inc, exc = c.get("include", ["*"]), c.get("exclude", [])
    n = 0
    for did in c["from"]:
        src = cache("unpacked", did)
        files, _ = walk_files(src)
        for rel in files:
            name = os.path.basename(rel)
            if name == ".unpacked" or not any(fnmatch.fnmatch(name, p) for p in inc) \
                    or any(fnmatch.fnmatch(name, p) for p in exc):
                continue
            target = os.path.join(dst, name if c.get("flatten") else rel)
            if os.path.exists(target):
                raise RuntimeError("two sources give %s in corpus %s" % (rel, cid))
            link_or_copy(os.path.join(src, rel), target)
            n += 1
    log("corpus %-14s built: %d files" % (cid, n))


def build_photos(cid):
    with open(os.path.join(BENCH, "photos-cc0.json"), encoding="utf-8") as f:
        doc = json.load(f)
    dst = cache("corpora", cid)
    rmtree(dst)
    os.makedirs(dst)
    for item in doc["files"]:
        link_or_copy(cache("downloads", "photos", item["file"]), os.path.join(dst, item["file"]))
    log("corpus %-14s built: %d files" % (cid, len(doc["files"])))


# ---------------------------------------------------------------- run


def empty_dirs(root):
    """Relative paths of folders under root that hold nothing; reparse points are not followed."""
    out, stack, base = [], [""], long(root)
    while stack:
        rel = stack.pop()
        n = 0
        with os.scandir(os.path.join(base, rel) if rel else base) as it:
            for e in it:
                n += 1
                if e.is_dir(follow_symlinks=False) and not e.stat(follow_symlinks=False).st_file_attributes & 0x400:
                    stack.append(os.path.join(rel, e.name) if rel else e.name)
        if not n and rel:
            out.append(rel)
    return sorted(out)


def tree_hashes(root):
    """({relative path: sha256}, links, empty folders) of a corpus."""
    files, links = walk_files(root)
    return {rel: sha256_file(os.path.join(root, rel)) for rel in files}, links, empty_dirs(root)


def compare_trees(src_hashes, links, empty, dst_root):
    """Bit-exact comparison by relative path and SHA-256, plus every empty source folder; anything at
    or under a source link is ignored."""
    if not os.path.isdir(dst_root):
        return False, "nothing was extracted"
    got, _ = walk_files(dst_root)
    skip = tuple(lk + os.sep for lk in links)
    got = [g for g in got if g not in links and not g.startswith(skip)]
    missing = sorted(set(src_hashes) - set(got))
    extra = sorted(set(got) - set(src_hashes))
    if missing or extra:
        return False, "missing %d, extra %d (first: %s)" % (len(missing), len(extra), (missing + extra)[0])
    lost = [d for d in empty if not os.path.isdir(long(os.path.join(dst_root, d)))]
    if lost:
        return False, "%d empty folder(s) not restored (first: %s)" % (len(lost), lost[0])
    for rel in sorted(src_hashes):
        if sha256_file(os.path.join(dst_root, rel)) != src_hashes[rel]:
            return False, "content differs: " + rel
    return True, ""


def corpus_info(cid, c, hashes, links, empty=()):
    total = sum(os.path.getsize(long(os.path.join(cache("corpora", cid), r))) for r in hashes)
    tree = hashlib.sha256("".join("%s\t%s\n" % (r.replace("\\", "/"), hashes[r]) for r in sorted(hashes)).encode())
    recipe = c.get("recipe", "")
    meta = cache("corpora", cid + ".meta.json")
    if os.path.exists(meta):
        with open(meta, encoding="utf-8") as f:
            note = json.load(f).get("note", "")
        recipe = (recipe + "; " + note) if note else recipe
    lic = c.get("licence", "")
    if not lic:
        dls = manifest("corpora.toml")["download"]
        lic = "; ".join(sorted({dls[d]["licence"] for d in c.get("from", []) if d in dls})) or \
            ("CC0 1.0 (photos-cc0.json)" if "photos" in c else "own work or generated locally")
    return {"title": c.get("title", cid), "files": len(hashes), "bytes": total, "sha256": tree.hexdigest(),
            "licence": lic, "recipe": recipe, "typed": c.get("typed", ""), "links_not_compared": len(links),
            "empty_folders": len(empty)}


def expand(template, values, lists):
    out = []
    for item in template:
        if item in lists:
            out += lists[item]
            continue
        for k, v in values.items():
            item = item.replace("{%s}" % k, v)
        out.append(item)
    return out


def ps_quote(path):
    return path.replace("'", "''")


class Spec:
    def __init__(self, tid, t, preset, variant, threads):
        self.tid, self.t, self.preset, self.variant, self.threads = tid, t, preset, variant, threads

    def key(self):
        return (self.tid, self.preset, self.variant, self.threads)

    def slug(self):
        return "-".join(x for x in (self.tid, self.preset, self.variant, self.threads) if x)


def build_specs(tools, ready, args):
    specs = []
    for tid in TOOL_ORDER:
        if args.tool and tid not in args.tool:
            continue
        t = tools["tool"][tid]
        if tid not in ready:
            continue
        for preset in t["presets"]:
            if args.preset and preset not in args.preset:
                continue
            for variant in (t.get("variants") or {"": []}):
                if args.variant and variant and variant not in args.variant:
                    continue
                if tid == "compurr" and preset == "light" and variant in ("notyped", "budget1g"):
                    continue  # Light has no typed routes; the 1 GiB extract case needs only one profile
                for threads in args.threads:
                    if threads == "t1" and "t1" not in t:
                        continue
                    if threads == "t1" and tid == "compurr" and variant != "verify":
                        continue  # CONTRACTS.md 13.1: Compurr's ablations run at default threads only
                    specs.append(Spec(tid, t, preset, variant, threads))
    return specs


def repeats_always(spec):
    """Compurr verify rows at default threads always get every repetition (the 30 s rule skips them)."""
    return spec.tid == "compurr" and spec.variant == "verify"


def planned_reps(spec, row_key, base, once):
    """CONTRACTS.md 13.1: one-thread rows run once; a default-thread row whose first repetition had a step
    of LONG_STEP_S or more (its rep_key is in `once`) runs once unless it is a Compurr verify row."""
    if spec.threads == "t1":
        return 1
    if not repeats_always(spec) and row_key in once:
        return 1
    return base


def long_first_rep(spec, rec):
    """True when this first repetition makes its row a one-run row under the 30 s rule."""
    if spec.threads == "t1" or repeats_always(spec) or rec.get("status") != "ok":
        return False
    return any(rec.get(side, {}).get("wall_s", 0) >= LONG_STEP_S for side in ("compress", "decompress"))


def ready_tools(args):
    """{tool id: exe path} for every tool that can run now, and not_measured lines for the rest."""
    tools = manifest("tools.toml")
    state = {}
    if os.path.exists(cache("state.json")):
        with open(cache("state.json"), encoding="utf-8") as f:
            state = json.load(f).get("tools", {})
    ready, not_measured = {}, []
    for tid, t in tools["tool"].items():
        if t.get("role") == "helper":
            continue
        if "system" in t:
            if os.path.exists(t["system"]):
                ready[tid] = t["system"]
        elif "bin" in t:
            ready[tid] = os.path.join(bin_dir(args.bin_dir), t["bin"])
        else:
            st = state.get(tid, {})
            exe = cache("tools", tid, t["exe"])
            if st.get("ready") and os.path.exists(exe):
                ready[tid] = exe
            else:
                not_measured.append({"tool": tid, "why": st.get("why") or "not fetched (run bench.py fetch)",
                                     "cited": ""})
    for tid, t in tools.get("not_measured", {}).items():
        not_measured.append({"tool": tid, "why": t["why"], "cited": t.get("cited", "")})
    return tools, ready, not_measured


def tool_versions(tools, ready, args):
    out = {}
    for tid, exe in ready.items():
        t = tools["tool"][tid]
        if "system" in t or "bin" in t:
            banner = tool_banner(exe, t.get("version_args", [])) if os.path.exists(exe) else ""
            version = banner
            if tid == "wintar" and banner:
                version = " ".join(banner.split()[:2])
            out[tid] = {"version": version, "exe": exe, "sha256": sha256_file(exe) if os.path.exists(exe) else "",
                        "url": ""}
        else:
            out[tid] = {"version": t["version"], "exe": exe, "sha256": t["sha256"], "url": t["url"]}
    return out


def test_name():
    return "bench-" + uuid.uuid4().hex[:12]


# A killed worker can keep a file of its test namespace open for a while after the app was closed (up to 14.6 s
# was measured on a busy machine), so the folder is deleted again for this long before the error stands.
CLEAN_RETRY_S = 30


def clean_test_namespace(name):
    """Deletes HKCU\\Software\\Compurr-Test\\<name> and %LOCALAPPDATA%\\Compurr-Test\\<name>."""
    def delete_key(root, path):
        try:
            with winreg.OpenKey(root, path, 0, winreg.KEY_ALL_ACCESS) as k:
                while True:
                    try:
                        sub = winreg.EnumKey(k, 0)
                    except OSError:
                        break
                    delete_key(root, path + "\\" + sub)
            winreg.DeleteKey(root, path)
        except FileNotFoundError:
            pass
    delete_key(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test\\" + name)
    end = time.monotonic() + CLEAN_RETRY_S
    while True:
        try:
            rmtree(os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", name))
            break
        except OSError:
            if time.monotonic() >= end:
                raise
            time.sleep(0.25)
    try:  # leave no empty parent behind that we created
        winreg.DeleteKey(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test")
    except OSError:
        pass
    try:
        os.rmdir(os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test"))
    except OSError:
        pass


def measured(m):
    return {k: m[k] for k in ("wall_s", "cpu_user_s", "cpu_kernel_s", "cpu_cycles", "peak_working_set_bytes",
                              "peak_commit_bytes", "processes")}


def combine(a, b):
    """Two timed steps (tar, then the stream tool) as one measurement."""
    if a is None:
        return b
    return {"wall_s": a["wall_s"] + b["wall_s"], "cpu_user_s": a["cpu_user_s"] + b["cpu_user_s"],
            "cpu_kernel_s": a["cpu_kernel_s"] + b["cpu_kernel_s"], "cpu_cycles": a["cpu_cycles"] + b["cpu_cycles"],
            "peak_working_set_bytes": max(a["peak_working_set_bytes"], b["peak_working_set_bytes"]),
            "peak_commit_bytes": max(a["peak_commit_bytes"], b["peak_commit_bytes"]),
            "processes": a["processes"] + b["processes"]}


def ok_exit(tid, code):
    return code == 0 or (code == 1 and tid in ("compurr", "7zip", "winrar"))


def last_json(path, op):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            lines = [ln for ln in f.read().splitlines() if ln.startswith("{")]
    except OSError:
        return None
    for ln in reversed(lines):
        try:
            obj = json.loads(ln)
        except ValueError:
            continue
        if obj.get("op") == op:
            return obj
    return None


def tail(path, n=300):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return f.read()[-n:].strip().replace("\r", " ").replace("\n", " | ")
    except OSError:
        return ""


def quiet_window(wait_s, threshold=None):
    """Waits for the quiet hold of PLAN.md 12; "quiet" in the answer means the hold came. `wait_s` 0 skips
    the wait (the timing is then not quiet). `threshold` None is QUIET's."""
    if not wait_s:
        return {"quiet": False, "waited_s": 0.0, "last_busy": None}
    return winproc.quiet_gate(QUIET["threshold"] if threshold is None else threshold, QUIET["hold_s"], wait_s)


def gate_fields(rec, side, g, busy_during, gate, threshold):
    """What a repetition keeps of the quiet rule for one side: the hold, whether the window was missed
    (a wait that ended without a hold), the CPU busy before and during, and the verdict."""
    rec[side + "_hold"] = bool(g["quiet"])
    rec[side + "_missed"] = bool(gate) and not g["quiet"]
    rec[side + "_busy"] = g["last_busy"]
    rec[side + "_busy_during"] = busy_during
    rec[side + "_quiet"] = quiet_verdict(g["quiet"], busy_during, threshold)


def one_rep(spec, exe, cid, gate, timeout_s, hashes, name=None, threshold=None):
    """Compress, extract and compare once; leaves nothing behind. Returns a dict for this repetition.

    `name` is the COMPURR_TEST name of Compurr launches. A run passes one name for all of its rows, so
    what a killed run left behind (a part file, the test key and data folder) is removed by the next
    repetition of the resumed run instead of staying for good."""
    t = spec.t
    threshold = QUIET["threshold"] if threshold is None else threshold
    work = cache("work")
    os.makedirs(work, exist_ok=True)
    slug = "%s-%s" % (cid, spec.slug())
    ext = t["ext"] if isinstance(t["ext"], str) else t["ext"][spec.preset]
    archive = os.path.join(work, "%s.%s" % (slug, ext))
    dest = os.path.join(work, "x-" + slug)
    tar = os.path.join(work, "%s.tar" % slug)
    stale = [os.path.join(work, n) for n in os.listdir(work) if n.startswith(os.path.basename(archive) + ".part-")]
    for p in [archive, dest, tar] + stale:
        rmtree(p)
    os.makedirs(dest)
    corpus_root = cache("corpora")
    lists = {"{preset}": t["presets"][spec.preset],
             "{variant}": (t.get("variants") or {}).get(spec.variant, []),
             "{threads}": t["t1"] if spec.threads == "t1" else []}
    quote = ps_quote if t.get("quote") == "powershell" else (lambda s: s)
    values = {"archive": quote(archive), "input": quote(cid), "dest": quote(dest), "tar": quote(tar)}
    env = None
    if spec.tid == "compurr":
        name = name or test_name()
        clean_test_namespace(name)
        env = winproc.env_with(COMPURR_TEST=name)
    else:
        name = ""
    out_log = os.path.join(work, slug + ".out.txt")
    err_log = os.path.join(work, slug + ".err.txt")
    rec = {"argv": [exe] + expand(t["compress"], values, lists), "status": "ok", "note": ""}

    def step(argv, cwd, stdout=None):
        return winproc.run(argv, cwd=cwd, env=env, stdout_path=stdout or out_log, stderr_path=err_log,
                           timeout_s=timeout_s)

    try:
        g1 = quiet_window(gate, threshold)
        pre = None
        if t["kind"] == "stream":
            pre = step([WINTAR, "-cf", tar, cid], corpus_root)
            if pre["exit_code"] != 0:
                return dict(rec, status="failed", note="tar step exited %d: %s" % (pre["exit_code"], tail(err_log)))
        stdout = None
        if t.get("compress_stdout"):
            stdout = expand([t["compress_stdout"]], values, {})[0]
        m = step(rec["argv"], corpus_root, stdout)
        if m["timed_out"] or not ok_exit(spec.tid, m["exit_code"]):
            why = "timed out" if m["timed_out"] else "exit %d" % m["exit_code"]
            return dict(rec, status="failed", note="compress %s: %s" % (why, tail(err_log) or tail(out_log)))
        rec["compress"] = combine(measured(pre) if pre else None, measured(m))
        gate_fields(rec, "compress", g1, max(x["busy_during"] for x in (pre, m) if x), gate, threshold)
        rec["compressed_bytes"] = os.path.getsize(archive)
        if spec.tid == "compurr":
            rec["summary"] = last_json(out_log, "c")
        if pre:
            os.remove(tar)

        g2 = quiet_window(gate, threshold)
        stdout = expand([t["extract_stdout"]], values, {})[0] if t.get("extract_stdout") else None
        d = step([exe] + expand(t["extract"], values, lists), work, stdout)
        if d["timed_out"] or not ok_exit(spec.tid, d["exit_code"]):
            why = "timed out" if d["timed_out"] else "exit %d" % d["exit_code"]
            return dict(rec, status="failed", note="extract %s: %s" % (why, tail(err_log) or tail(out_log)))
        post = None
        if t["kind"] == "stream":
            post = step([WINTAR, "-xf", tar, "-C", dest], work)
            if post["exit_code"] != 0:
                return dict(rec, status="failed", note="tar -x exited %d: %s" % (post["exit_code"], tail(err_log)))
        rec["decompress"] = combine(measured(d), measured(post)) if post else measured(d)
        gate_fields(rec, "decompress", g2, max(x["busy_during"] for x in (d, post) if x), gate, threshold)
        if spec.tid == "compurr":
            rec["x_summary"] = last_json(out_log, "x")
        ok, note = compare_trees(*hashes, os.path.join(dest, cid))
        rec["roundtrip"], rec["roundtrip_note"] = ("ok" if ok else "failed"), note
        return rec
    except OSError as e:  # a tool that cannot be started is a failed row, not a failed run
        return dict(rec, status="failed", note="could not start: %s" % e)
    finally:
        if name:
            clean_test_namespace(name)
        for p in (archive, tar, dest, out_log, err_log):
            rmtree(p)


def summarise(spec, cid, info, reps, planned=3, quick=False):
    """The results row of CONTRACTS.md 13.1 from the repetitions of one spec on one corpus. `planned` is
    the number of repetitions the run plans for the row (3 or 1); a --quick run's timings are all noisy."""
    first = reps[0]
    row = {"tool": spec.tid, "preset": spec.preset, "variant": spec.variant, "threads": spec.threads,
           "corpus": cid, "argv": first["argv"], "status": "ok", "note": "", "roundtrip": "skipped",
           "original_bytes": info["bytes"], "compressed_bytes": 0, "ratio": 0.0}
    bad = next((r for r in reps if r["status"] != "ok"), None)
    if bad:
        row.update(status="failed", note=bad["note"])
        if "compressed_bytes" in bad:
            row["compressed_bytes"] = bad["compressed_bytes"]
    good = [r for r in reps if r["status"] == "ok"]
    if good:
        row["roundtrip"] = "ok" if all(r["roundtrip"] == "ok" for r in good) else "failed"
        if row["roundtrip"] == "failed":
            row["status"] = "failed"
            row["note"] = next(r["roundtrip_note"] for r in good if r["roundtrip"] != "ok")
        row["compressed_bytes"] = good[0]["compressed_bytes"]
        if info["bytes"]:
            row["ratio"] = round(row["compressed_bytes"] / info["bytes"], 6)
        for side in ("compress", "decompress"):
            walls = [r[side]["wall_s"] for r in good]
            med = statistics.median(walls)
            pick = min(good, key=lambda r: abs(r[side]["wall_s"] - med))
            spread = (max(walls) - min(walls)) / med if med else 0.0
            # CONTRACTS.md 13.1: planned 3, noisy when the spread is over 10%, a repetition was not quiet or
            # fewer than 3 ran; planned 1, noisy only when not quiet; --quick, always noisy
            was_quiet = all(r.get(side + "_quiet") is True for r in good)
            if quick:
                noisy = True
            elif planned == 1:
                noisy = not was_quiet
            else:
                noisy = len(walls) < max(3, planned) or spread > 0.10 or not was_quiet
            # CPU seconds (user plus kernel, the only split-free figure on this machine) are kept for
            # every repetition: they stay meaningful when the machine was too busy for a wall time.
            cpus = [r[side]["cpu_user_s"] + r[side]["cpu_kernel_s"] for r in good]
            busy = [r[side + "_busy"] for r in good if r.get(side + "_busy") is not None]
            # what everything else used of the machine while the command ran (largest over the repetitions)
            during = [r[side + "_busy_during"] for r in good if r.get(side + "_busy_during") is not None]
            row[side] = dict({"wall_s": [round(x, 4) for x in walls], "wall_s_median": round(med, 4),
                              "spread": round(spread, 4), "noisy": noisy, "quiet": was_quiet, "reps": planned,
                              "busy_before": round(max(busy), 4) if busy else None,
                              "busy_during": round(max(during), 4) if during else None,
                              "cpu_s": [round(x, 4) for x in cpus],
                              "cpu_s_median": round(statistics.median(cpus), 4)},
                             **{k: (round(v, 4) if isinstance(v, float) else v)
                                for k, v in pick[side].items() if k != "wall_s"})
            # CONTRACTS.md 13.1: the row keeps busy_during of every repetition (the mean in stats.json)
            row[side + "_busy_during"] = [round(r[side + "_busy_during"], 4) if r.get(side + "_busy_during")
                                          is not None else None for r in good]
    if spec.tid == "compurr":
        s = next((r.get("summary") for r in good if r.get("summary")), None) or {}
        row["routes"] = s.get("routes", [])
        row["fallbacks"] = s.get("fallbacks", 0)
        if "typed_unit_max_ms" in s:
            row["typed_unit_max_ms"] = s["typed_unit_max_ms"]
        if good:  # purr's own PeakPagefileUsage (CONTRACTS 8.3), the largest over the repetitions
            xs = [r.get("x_summary") or {} for r in good]
            row["purr_peak_commit_bytes"] = {
                "compress": max((r.get("summary") or {}).get("peak_commit_bytes", 0) for r in good),
                "decompress": max(x.get("peak_commit_bytes", 0) for x in xs)}
            need = max((x.get("decode_need_bytes", 0) for x in xs), default=0)
            if need:
                row["decode_need_bytes"] = need
    if spec.tid == "compress-archive":
        row["note"] = (row["note"] + "; " if row["note"] else "") + "includes PowerShell start-up"
    if spec.t["kind"] == "stream":
        row["note"] = (row["note"] + "; " if row["note"] else "") + \
            "timed as Windows tar (uncompressed) plus %s" % spec.t["title"]
    return row


def rep_key(cid, spec):
    return "|".join((cid,) + spec.key())


def run_plan(args, specs, corpora_info, head, gate):
    """What a run measures. An interrupted run is resumed only by a run with exactly this plan."""
    return {"corpora": {cid: info["sha256"] for cid, info in corpora_info.items()},
            "rows": [rep_key(cid, s) for cid in corpora_info for s in specs],
            "reps": args.reps, "quick": bool(args.quick), "release_set": bool(args.release_set),
            "quiet_wait_s": gate, "quiet_hold_s": QUIET["hold_s"], "timeout_s": args.timeout,
            "build": [head["build"]["purr_exe_sha256"], head["build"]["compurr_exe_sha256"]],
            "tools": {tid: t["sha256"] for tid, t in head["tools"].items()}}


def state_files():
    try:
        names = sorted((n for n in os.listdir(cache("runs")) if n.endswith(".state.json")), reverse=True)
    except OSError:
        return []
    return [cache("runs", n) for n in names]


def unfinished_run(plan):
    """The newest interrupted run with this plan: its state, or None."""
    for path in state_files():
        try:
            with open(path, encoding="utf-8") as f:
                state = json.load(f)
        except (OSError, ValueError):
            continue
        if state.get("plan") == plan:
            return state
    return None


SIDES = ("compress", "decompress")


def run_doc(state, specs, corpora_info, complete):
    """The results file of CONTRACTS.md 13.1 from the repetitions measured so far."""
    head, reps, base = state["head"], state["reps"], state["plan"]["reps"]
    once, quick = state.get("once", []), bool(head["harness"].get("quick"))
    results, finished, missed = [], 0, 0
    for cid in corpora_info:
        for spec in specs:
            key = rep_key(cid, spec)
            got = reps.get(key)
            if not got:
                continue
            planned = planned_reps(spec, key, base, once)
            row = summarise(spec, cid, corpora_info[cid], got, planned, quick)
            noop = head["harness"].get("powershell_noop")
            if spec.tid == "compress-archive" and noop:
                row["note"] += " (a no-op powershell -Command exit: %.2f s, %.0f MB peak commit)" % (
                    noop["wall_s_median"], noop["peak_commit_bytes"] / 1e6)
            results.append(row)
            finished += len(got) >= planned or row["status"] != "ok"
            missed += sum(bool(r.get(side + "_missed")) for r in got for side in SIDES)
    # missed_windows: repetitions whose wait ended without a quiet hold, after the end-of-run re-measure
    harness = dict(head["harness"], complete=complete, rows_finished=finished,
                   rows_planned=len(state["plan"]["rows"]), missed_windows=missed)
    return {"schema": 1, "run_id": state["run_id"], "machine": head["machine"], "harness": harness,
            "build": head["build"], "tools": head["tools"], "corpora": corpora_info,
            "results": results, "idle": [], "startup": [], "not_measured": head["not_measured"]}


def whole_release_set(args):
    """--release-set with no filter and at least 3 repetitions: only that run is the release set."""
    return bool(args.release_set and (args.reps or 3) >= 3
                and not (args.corpus or args.tool or args.preset or args.variant or args.threads))


def cmd_run(args):
    corp = manifest("corpora.toml")["corpus"]
    if args.release_set:
        whole = whole_release_set(args)
        args.corpus = args.corpus or [c for c, v in corp.items() if v.get("release")]
        args.threads = args.threads or ["default", "t1"]
        args.reps = args.reps or 3
        gate = QUIET["wait_s"]
        if not whole:  # the release defaults still apply, but the run is not labelled as the release set
            log("a filter or --reps under 3 narrows this run: it is not recorded as the release set")
            args.release_set = False
    elif args.quick:
        # development only: one repetition is noisy whatever the machine does, so the wait is short
        args.threads = args.threads or ["default"]
        args.reps = args.reps or 1
        gate = 5
    else:
        args.threads = args.threads or ["default"]
        args.reps = args.reps or 3
        gate = QUIET["wait_s"]
    if args.gate is not None:
        gate = args.gate
    threshold = QUIET["threshold"] if args.quiet_threshold is None else args.quiet_threshold
    if not args.corpus:
        log("name corpora with --corpus, or use --release-set")
        return 2
    tools, ready, not_measured = ready_tools(args)
    specs = build_specs(tools, ready, args)
    if args.dry_run:
        return print_plan(args, specs, not_measured)
    corpora_info, hashes = {}, {}
    for cid in args.corpus:
        root = cache("corpora", cid)
        if cid not in corp or not os.path.isdir(root):
            log("corpus %s is not built (bench.py fetch / gen)" % cid)
            return 2
        log("hashing corpus %s" % cid)
        hashes[cid] = tree_hashes(root)
        corpora_info[cid] = corpus_info(cid, corp[cid], *hashes[cid])
    head = {"machine": machine_info(), "build": build_info(args.bin_dir), "tools": tool_versions(tools, ready, args),
            "harness": {"python": "%d.%d.%d" % sys.version_info[:3], "reps": args.reps, "quick": bool(args.quick),
                        "release_set": bool(args.release_set), "priority_class": "normal",
                        "quiet": dict(QUIET, wait_s=gate, threshold=threshold)},
            "not_measured": not_measured}
    plan = run_plan(args, specs, corpora_info, head, gate)
    if threshold != QUIET["threshold"]:  # only then, so runs interrupted before this option still resume
        plan["quiet_threshold"] = threshold
    s = scrubber(args.bin_dir)
    plan, head = s(plan), s(head)
    state = unfinished_run(plan)
    while args.fresh and state:  # the interrupted runs of this plan are given up
        os.remove(cache("runs", state["run_id"] + ".state.json"))
        state = unfinished_run(plan)
    if state:
        log("resuming run %s: %d repetitions of %d rows are already measured" % (
            state["run_id"], sum(len(v) for v in state["reps"].values()), sum(1 for v in state["reps"].values() if v)))
    else:
        if any(sp.tid == "compress-archive" for sp in specs):
            # benchmarks.md fairness rule 11: what PowerShell's own start-up costs, next to its rows
            noop = [winproc.run([ready["compress-archive"], "-NoProfile", "-NonInteractive", "-Command", "exit"])
                    for _ in range(3)]
            head["harness"]["powershell_noop"] = {
                "wall_s_median": round(statistics.median(r["wall_s"] for r in noop), 4),
                "peak_commit_bytes": max(r["peak_commit_bytes"] for r in noop)}
        state = {"run_id": time.strftime("%Y-%m-%dT%H-%M-%SZ", time.gmtime()), "plan": plan, "head": head, "reps": {}}
    state_path = cache("runs", state["run_id"] + ".state.json")
    reps = state["reps"]
    name = "bench-" + hashlib.sha256(state["run_id"].encode()).hexdigest()[:12]  # COMPURR_TEST of this run

    def save(complete):
        # the state first, so a stop between the two writes loses nothing; both are scrubbed
        privacy.write_json(state_path, state, s)
        doc = run_doc(state, specs, corpora_info, complete)
        try:  # idle and startup records probed into this run before it was resumed are kept
            old = load_latest(cache("runs", state["run_id"] + ".json"))
            doc["idle"], doc["startup"] = old.get("idle", []), old.get("startup", [])
        except (OSError, ValueError):
            pass
        return write_run(doc, args.bin_dir)

    once = state.setdefault("once", [])  # rows cut to one run by the 30 s rule, kept for a resume
    # CONTRACTS.md 13.1: missed windows are measured once more at the end, and too many in a row stop the
    # run. A --quick run (a short wait, noisy anyway) and --gate 0 (no wait at all) do neither.
    retry = not args.quick and bool(gate)
    streak = [0]

    def measure(label, cid, spec):
        exe = ready[spec.tid]
        if not os.path.exists(exe):
            r = {"argv": [exe], "status": "failed", "note": "%s not found" % os.path.basename(exe)}
            log("%-7s %-14s %-34s failed  %s" % (label, cid, spec.slug(), r["note"]))
            return r
        t0 = time.monotonic()
        r = one_rep(spec, exe, cid, gate, args.timeout, hashes[cid], name, threshold)
        missed = [side for side in SIDES if r.get(side + "_missed")]
        log("%-7s %-14s %-34s %s %s %.1f s" % (label, cid, spec.slug(), r["status"], r.get("roundtrip", ""),
                                               time.monotonic() - t0)
            + ("" if r["status"] == "ok" else "  " + r["note"][:160])
            + ("  missed window: %s" % ", ".join(missed) if missed else ""))
        for side in SIDES:  # the streak of missed windows runs across rows; a hold ends it
            if r.get(side + "_missed"):
                streak[0] += 1
            elif r.get(side + "_hold"):
                streak[0] = 0
        return r

    def busy_stop():
        if not (retry and streak[0] >= MISSED_IN_A_ROW):
            return None
        log("stopped: %d quiet windows in a row were missed: the machine never stayed at or under %.1f%% CPU "
            "for %g s within %g s. Close what keeps it busy; the same command resumes run %s"
            % (streak[0], threshold * 100, QUIET["hold_s"], gate, state["run_id"]))
        return STOPPED_BUSY

    def failed(got):
        return any(r["status"] != "ok" or r.get("roundtrip") == "failed" for r in got)

    try:
        for rep in range(args.reps):
            for cid in args.corpus:
                for spec in specs:
                    key = rep_key(cid, spec)
                    got = reps.setdefault(key, [])
                    if len(got) > rep or len(got) >= planned_reps(spec, key, args.reps, once) or failed(got):
                        continue
                    r = measure("rep %d" % (rep + 1), cid, spec)
                    got.append(r)
                    if rep == 0 and args.reps > 1 and long_first_rep(spec, r) and key not in once:
                        once.append(key)
                        log("        %s: a step took %d s or more, so this row runs once" % (spec.slug(), LONG_STEP_S))
                    save(False)
                    if busy_stop():
                        return STOPPED_BUSY
        for cid in args.corpus if retry else []:
            for spec in specs:
                got = reps.get(rep_key(cid, spec)) or []
                for old in list(got):
                    sides = [side for side in SIDES if old.get(side + "_missed") and not old.get(side + "_retried")]
                    if not sides or failed(got):
                        continue
                    r = measure("again", cid, spec)
                    take_retry(got, old, r, sides)
                    save(False)
                    if busy_stop():
                        return STOPPED_BUSY
    except KeyboardInterrupt:
        log("interrupted: the same command resumes run %s" % state["run_id"])
        return 130
    path = save(True)
    os.remove(state_path)
    log("wrote %s" % path)
    return 0


def take_retry(got, old, new, sides):
    """A missed window measured once more (CONTRACTS.md 13.1). Each side the new repetition got its quiet hold
    for replaces that side of the old one; a side that missed again keeps the old measurement and stays missed.
    A new repetition that failed is kept as a repetition of its own, so the row fails: a failure is never hidden."""
    for side in sides:
        old[side + "_retried"] = True
    if new["status"] != "ok" or new.get("roundtrip") != "ok":
        got.append(new)
        return
    for side in sides:
        if new.get(side + "_hold"):
            for k in (side, side + "_hold", side + "_missed", side + "_busy", side + "_busy_during", side + "_quiet"):
                old[k] = new[k]
            extra = "summary" if side == "compress" else "x_summary"
            if extra in new:
                old[extra] = new[extra]


def print_plan(args, specs, not_measured):
    """run --dry-run: every row the run would measure and the repetitions planned for it; nothing runs."""
    rows = steps_most = steps_least = 0
    log("%-16s %-36s %s" % ("corpus", "tool setting", "planned repetitions"))
    for cid in args.corpus:
        for spec in specs:
            n = planned_reps(spec, rep_key(cid, spec), args.reps, [])
            cut = n > 1 and spec.threads == "default" and not repeats_always(spec)
            log("%-16s %-36s %d%s" % (cid, spec.slug(), n, ", or 1 when a step of its first takes %d s or more"
                                      % LONG_STEP_S if cut else ""))
            rows += 1
            steps_most += 2 * n
            steps_least += 2 * (1 if cut else n)
    log("%d corpora x %d tool settings = %s rows, %s timings (compress and extract of each row); %s timed "
        "steps at most%s" % (len(args.corpus), len(specs), format(rows, ","), format(2 * rows, ","),
                             format(steps_most, ","),
                             ", %s at least" % format(steps_least, ",") if steps_least != steps_most else ""))
    log("recorded as the release set: %s" % ("yes" if args.release_set else "no"))
    for n in not_measured:
        log("not measured: %s (%s)" % (n["tool"], n["why"]))
    return 0


def write_run(doc, bin_arg):
    os.makedirs(cache("runs"), exist_ok=True)
    s = scrubber(bin_arg)
    path = cache("runs", doc["run_id"] + ".json")
    privacy.write_json(path, doc, s)
    privacy.write_json(cache("runs", "latest.json"), doc, s)
    return path


def load_latest(path=None):
    with open(path or cache("runs", "latest.json"), encoding="utf-8") as f:
        return json.load(f)


# ---------------------------------------------------------------- machine and build


def machine_info():
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as k:
        cpu = winreg.QueryValueEx(k, "ProcessorNameString")[0].strip()
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") as k:
        product = winreg.QueryValueEx(k, "ProductName")[0]
        build = int(winreg.QueryValueEx(k, "CurrentBuildNumber")[0])
    if build >= 22000:
        product = product.replace("Windows 10", "Windows 11")
    kb = ctypes.c_ulonglong()
    ctypes.windll.kernel32.GetPhysicallyInstalledSystemMemory(ctypes.byref(kb))
    return {"cpu": cpu, "cores": physical_cores(), "threads": logical_processors(), "ram_bytes": kb.value * 1024,
            "os": "%s 10.0.%d" % (product, build), "disk": disk_kind(cache_root()[0])}


def physical_cores():
    k32 = ctypes.windll.kernel32
    size = w.DWORD(0)
    k32.GetLogicalProcessorInformationEx(0, None, ctypes.byref(size))
    buf = ctypes.create_string_buffer(size.value)
    if not k32.GetLogicalProcessorInformationEx(0, buf, ctypes.byref(size)):
        return 0
    n, off = 0, 0
    while off < size.value:
        rel, length = int.from_bytes(buf.raw[off:off + 4], "little"), int.from_bytes(buf.raw[off + 4:off + 8], "little")
        n += rel == 0
        off += length or size.value
    return n


def disk_kind(letter):
    ps = ("$d = Get-Partition -DriveLetter %s | Get-Disk; $p = Get-PhysicalDisk | Where-Object DeviceId -eq $d.Number;"
          " \"$($d.BusType)|$($p.MediaType)\"" % letter)
    try:
        r = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", ps], capture_output=True,
                           timeout=60, stdin=subprocess.DEVNULL, creationflags=winproc.CREATE_NO_WINDOW)
        bus, media = (r.stdout.decode(errors="replace").strip().split("|") + [""])[:2]
    except (OSError, subprocess.TimeoutExpired):
        return ""
    if bus == "NVMe":
        return "NVMe SSD"
    return " ".join(x for x in (bus, media if media not in ("Unspecified", "") else "") if x)


def build_info(bin_arg):
    b = bin_dir(bin_arg)
    out = {"version": ""}
    for exe in ("purr", "compurr"):
        p = os.path.join(b, exe + ".exe")
        exists = os.path.exists(p)
        out[exe + "_exe_sha256"] = sha256_file(p) if exists else ""
        out[exe + "_exe_bytes"] = os.path.getsize(p) if exists else 0
    purr = os.path.join(b, "purr.exe")
    if os.path.exists(purr):
        out["version"] = tool_banner(purr, ["--version"])
    return out


# ---------------------------------------------------------------- idle and startup


def app_argv(app):
    if app.lower().endswith(".py"):
        return [sys.executable, "-I", "-B", os.path.abspath(app)]
    return [os.path.abspath(app)]


def default_app(args):
    return args.app or os.path.join(bin_dir(args.bin_dir), "compurr.exe")


def screen_turn(app):
    """The real app shows a window, so its probes wait for their turn on the screen (CONTRACTS.md 11.4).
    The stand-in fake_app.py draws nothing and needs none."""
    return winproc.gui_lock() if app.lower().endswith(".exe") else contextlib.nullcontext()


def prepare_settings(name, pinned, motion=0):
    """Test-namespace settings: Loaf in the work-area corner farthest from the pointer. `motion` is the
    Motion value of CONTRACTS.md 10: 0 follows Windows, 1 is always Full."""
    corner = winproc.far_corner(winproc.cursor_pos(), winproc.work_area())
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, "Software\\Compurr-Test\\" + name) as k:
        for value, data in (("Pinned", pinned), ("Topmost", 1), ("PosCorner", corner), ("PosDx", 24), ("PosDy", 24),
                            ("Motion", motion)):
            winreg.SetValueEx(k, value, 0, winreg.REG_DWORD, data)
    return corner


def wait_owner(name, sp, timeout_s=15):
    end = time.monotonic() + timeout_s
    while time.monotonic() < end and sp.alive():
        hwnd = winproc.find_owner(name)
        if hwnd and winproc.window_pid(hwnd) == sp.pid:
            return hwnd
        time.sleep(0.01)
    return None


def close_app(sp, hwnd):
    # The app's own job kills its worker as the app exits, and this job counts the worker out at once, so
    # sp.close() finds nothing to wait for while the worker still holds the namespace's files (it once took about
    # 60 s to go on a starved machine). Its handle is taken before the close and waited for after.
    hs = sp.job.process_handles()
    try:
        if hwnd:
            winproc.post_close(hwnd)
            sp.wait(5)
        sp.close()
        winproc.wait_gone(hs, 120)
    finally:
        winproc.close_handles(hs)


def counters(hwnd):
    return [winproc.query(hwnd, i) for i in (0, 1, 2)]


# The busy state measures the UI process "over a job" (PLAN.md 8), so its sample ends with the job.
# BUSY_COPIES copies of the input go in as one drop, which the app collects into one job; a sample
# whose job ran for less than BUSY_MIN_SPAN_S is too short to judge.
BUSY_COPIES = 3
BUSY_MIN_SPAN_S = 10


def copy_input(src, dst, extra):
    """Copy a file or folder. With `extra` above 0 every file of the copy grows by that many zero bytes:
    the engine stores identical files once (PLAN.md 6.2, dedup), so plain copies would not lengthen a job."""
    shutil.copytree(src, dst) if os.path.isdir(src) else shutil.copy2(src, dst)
    if extra:
        files = [os.path.join(d, n) for d, _, names in os.walk(dst) for n in names] if os.path.isdir(dst) else [dst]
        for f in files:
            os.chmod(f, stat.S_IWRITE)
            with open(f, "ab") as h:
                h.write(bytes(extra))


def probe(app, state, settle_s, sample_s, busy_input=None, job_timeout_s=900):
    """One attempt of the idle probe. Returns the idle record of CONTRACTS.md 13.1 (without attempts).

    State `busy` drops BUSY_COPIES copies of the input at once, each a few bytes longer than the one
    before, and samples only while the app's jobs counter is above 0: it stops at the first 0 or
    after sample_s, whichever comes first. Redraws, CPU, the memory median and the process count
    all cover that span alone, which the record gives as `busy_span_s` (equal to `sample_s`).

    State `after_use` drives one whole job through the app, waits for it to finish, notes how long
    the worker process outlived it and the app's private bytes 5 s later (PLAN.md 8, "After a job"),
    then waits settle_s and samples (PLAN.md 8, "Idle memory after use": the finished-job part; the
    dialogs and the pill click are driven by the integration run)."""
    name = test_name()
    # PLAN.md 8 states the busy target at Full motion (4 pose changes a second); following Windows would
    # measure Reduced on any machine with client-area animation off
    prepare_settings(name, 0 if state == "tray" else 1, 1 if state == "busy" else 0)
    exe_for_imports = app if app.lower().endswith(".exe") else sys.executable
    sp = winproc.Spawned(app_argv(app), env=winproc.env_with(COMPURR_TEST=name))
    hwnd = None
    proc = pd = None
    after = {}
    try:
        hwnd = wait_owner(name, sp)
        if not hwnd:
            raise RuntimeError("the owner window CompurrMainTest_%s never appeared" % name)
        if state in ("busy", "after_use"):
            work = cache("work", "idle-" + name)
            os.makedirs(work)
            copies = []
            for i in range(BUSY_COPIES if state == "busy" else 1):
                dst = os.path.join(work, "input-%d" % i)
                copy_input(busy_input, dst, i)
                copies.append(dst)
            time.sleep(min(settle_s, 5))
            base = len(sp.job.pids())
            for c in copies:
                winproc.send_paths(hwnd, [c])
            end = time.monotonic() + 10
            while winproc.query(hwnd, "jobs") == 0 and time.monotonic() < end:
                time.sleep(0.1)
        if state == "after_use":
            # a short job can be over before the first look: counter 12 still says a worker was started
            started = winproc.query(hwnd, "jobs") > 0 or winproc.query(hwnd, "workers_started") > 0
            end = time.monotonic() + job_timeout_s
            while winproc.query(hwnd, "jobs") > 0 and time.monotonic() < end:
                time.sleep(0.02)
            done = time.monotonic()
            finished = started and winproc.query(hwnd, "jobs") == 0 and not winproc.query(hwnd, "report_flags") & 1
            while len(sp.job.pids()) > base and time.monotonic() < done + 5:
                time.sleep(0.005)
            after = {"job_finished": finished, "worker_gone_s": round(time.monotonic() - done, 3),
                     "worker_processes_after_job": max(0, len(sp.job.pids()) - base)}
            time.sleep(max(0.0, done + 5 - time.monotonic()))
            with contextlib.closing(winproc.Process(sp.pid)) as p5:
                after["private_bytes_5s_after_job"] = p5.snapshot()["private_bytes"]
            time.sleep(settle_s)
        elif state != "busy":
            time.sleep(settle_s)
        image = os.path.splitext(os.path.basename(exe_for_imports))[0]
        dwm = [p for p, _, n in winproc.process_list() if n.lower() == "dwm.exe"]
        paths = {"pws": r"\Process V2(%s:%d)\Working Set - Private" % (image, sp.pid),
                 "gpu": r"\GPU Engine(pid_%d_*)\Utilization Percentage" % sp.pid,
                 "gpumem": r"\GPU Process Memory(pid_%d_*)\Dedicated Usage" % sp.pid}
        for i, p in enumerate(dwm):
            paths["dwm%d" % i] = r"\GPU Engine(pid_%d_*)\Utilization Percentage" % p
        pd = winproc.Pdh(paths)
        proc = winproc.Process(sp.pid)
        c0 = c1 = counters(hwnd)
        processes = len(sp.job.pids())
        s0 = proc.snapshot()
        samples, perf = [s0], []
        t_end = time.monotonic() + sample_s
        while time.monotonic() < t_end and sp.alive():
            time.sleep(1)
            if state == "busy":
                if winproc.query(hwnd, "jobs") == 0:
                    break  # the job is over: this second and all later ones are not "during a job"
                c1 = counters(hwnd)
                processes = len(sp.job.pids())
            perf.append(pd.collect())
            samples.append(proc.snapshot())
        if state != "busy":
            c1 = counters(hwnd)
        modules = proc.modules()
        s1 = samples[-1]
        dt = s1["t"] - s0["t"]
        gpu = [p["gpu"] for p in perf] or [0.0]
        dwm_now = [sum(v for k, v in p.items() if k.startswith("dwm")) for p in perf] or [0.0]
        if state != "busy":
            processes = len(sp.job.pids())
    finally:
        if pd:
            pd.close()
        if proc:
            proc.close()
        close_app(sp, hwnd)
        # what the clean-up cannot remove costs disk space, not the sample, and never hides why a probe failed
        left = []
        try:
            clean_test_namespace(name)
        except OSError as e:
            left.append("the test namespace %s (%s)" % (name, e))
        if state in ("busy", "after_use"):
            try:
                rmtree(cache("work", "idle-" + name))
            except OSError as e:
                left.append("%s (%s)" % (cache("work", "idle-" + name), e))
        if left:
            log("  clean-up left behind %s" % "; ".join(left))
    if state == "busy":
        after = {"busy_span_s": round(dt, 1)}
        valid = dt >= BUSY_MIN_SPAN_S
    elif state == "after_use":  # Loaf shows the result, so its hold timer may be armed: only the job counts
        valid = after["job_finished"]
    else:
        valid = c1[0] == c0[0] and c1[1] == c0[1] and c1[2] == 0
    cpu_s = s1["cpu_seconds"] - s0["cpu_seconds"]
    return dict(after, **{
        "app": "compurr", "version": "", "state": state, "settle_s": settle_s, "sample_s": round(dt, 1),
        "processes": processes, "valid": valid,
        "redraws_during_sample": c1[0] - c0[0], "timer_arms_during_sample": c1[1] - c0[1], "timer_armed": c1[2],
        "private_working_set_bytes": int(statistics.median([p["pws"] for p in perf])) if perf else 0,
        "private_bytes": int(statistics.median([s["private_bytes"] for s in samples])),
        "working_set_bytes": int(statistics.median([s["working_set_bytes"] for s in samples])),
        "cpu_seconds": round(cpu_s, 4), "cpu_ms_per_minute": round(cpu_s * 1000 * 60 / dt, 3) if dt else 0,
        "cpu_cycles": s1["cpu_cycles"] - s0["cpu_cycles"], "io_write_bytes": s1["io_write_bytes"] - s0["io_write_bytes"],
        "gpu_util_percent_mean": round(statistics.mean(gpu), 3), "gpu_util_percent_max": round(max(gpu), 3),
        "gpu_dedicated_bytes": int(max([p["gpumem"] for p in perf] or [0])),
        "dwm_gpu_util_percent_mean": round(statistics.mean(dwm_now), 3),
        "threads": s1["threads"], "handles": s1["handles"],
        "gpu_modules_loaded": winproc.gpu_modules(modules),
        "network_imports": winproc.network_imports(exe_for_imports),
    })


def dwm_baseline(seconds):
    dwm = [p for p, _, n in winproc.process_list() if n.lower() == "dwm.exe"]
    pd = winproc.Pdh({"dwm%d" % i: r"\GPU Engine(pid_%d_*)\Utilization Percentage" % p for i, p in enumerate(dwm)})
    vals = []
    try:
        for _ in range(seconds):
            time.sleep(1)
            vals.append(sum(pd.collect().values()))
    finally:
        pd.close()
    return statistics.mean(vals) if vals else 0.0


def cmd_idle(args):
    app = default_app(args)
    if not os.path.exists(app):
        log("app not found: %s" % app)
        return 2
    busy_input = args.busy_input or cache("corpora", "silesia")
    records = []
    missing = False  # a state with no sample at all fails the command; an invalid sample is still a sample
    for state in args.state:
        base = dwm_baseline(args.dwm_baseline)
        rec = None
        errors = []
        for attempt in range(1, 4):
            try:
                settle = 5 if state == "busy" else min(args.settle, 60) if state == "after_use" else args.settle
                with screen_turn(app):
                    got = probe(app, state, settle, args.sample, busy_input)
            except (OSError, RuntimeError) as e:  # one failed attempt never loses the other states
                errors.append(str(e))
                log("  %s attempt %d failed: %s" % (state, attempt, e))
                if rec:
                    rec["attempts"] = attempt
                continue
            rec = got
            rec["attempts"] = attempt
            if rec["valid"]:
                break
            if state == "busy":
                log("  busy sample invalid: the job ran for %.1f s of the sample, under the %d s minimum; retrying"
                    % (rec["busy_span_s"], BUSY_MIN_SPAN_S))
                continue
            log("  %s sample invalid (redraws %d, timer arms %d, armed %d); retrying" % (
                state, rec["redraws_during_sample"], rec["timer_arms_during_sample"], rec["timer_armed"]))
        if rec is None:
            log("  %s: no sample in 3 attempts" % state)
            records.append({"app": "compurr", "state": state, "valid": False, "attempts": 3,
                            "note": "; ".join(errors)[:300]})
            missing = True
            continue
        if errors:
            rec["note"] = "; ".join(errors)[:300]
        rec["dwm_gpu_util_percent_delta"] = round(rec.pop("dwm_gpu_util_percent_mean") - base, 3)
        rec["version"] = build_info(args.bin_dir)["version"]
        records.append(rec)
        for k, v in rec.items():
            log("  %-28s %s" % (k, v))
    return store_section("idle", records, args) or int(missing)


def store_section(section, records, args):
    path = args.results or cache("runs", "latest.json")
    if os.path.exists(path):
        doc = load_latest(path)
    else:
        doc = {"schema": 1, "run_id": time.strftime("%Y-%m-%dT%H-%M-%SZ", time.gmtime()), "machine": machine_info(),
               "harness": {"python": "%d.%d.%d" % sys.version_info[:3], "reps": 0, "priority_class": "normal"},
               "build": build_info(args.bin_dir),
               "tools": {}, "corpora": {}, "results": [], "idle": [], "startup": [], "not_measured": []}
    if section == "idle":  # a probe of some states keeps the records of the others
        states = {r.get("state") for r in records}
        records = [r for r in doc.get("idle", []) if r.get("state") not in states] + records
        order = ["asleep", "tray", "busy", "after_use"]
        records.sort(key=lambda r: order.index(r["state"]) if r.get("state") in order else len(order))
    doc[section] = records
    s = scrubber(args.bin_dir)
    privacy.write_json(path, doc, s)
    if path == cache("runs", "latest.json"):
        privacy.write_json(cache("runs", doc["run_id"] + ".json"), doc, s)
    log("wrote %s into %s" % (section, path))
    return 0


def cmd_startup(args):
    app = default_app(args)
    if not os.path.exists(app):
        log("app not found: %s" % app)
        return 2
    values, gaps, quiet = [], [], True
    for i in range(args.runs):
        quiet = quiet_window(args.gate, args.quiet_threshold)["quiet"] and quiet
        name = test_name()
        prepare_settings(name, 1)
        hwnd = None
        us = 0
        why = ""
        lock = contextlib.ExitStack()
        try:
            lock.enter_context(screen_turn(app))
            sp = winproc.Spawned(app_argv(app), env=winproc.env_with(COMPURR_TEST=name))
        except (OSError, RuntimeError) as e:
            lock.close()
            clean_test_namespace(name)
            log("  launch %d: could not start: %s" % (i + 1, e))
            continue
        try:
            gaps.append(sp.spawn_gap_s() * 1000)
            hwnd = wait_owner(name, sp)
            if not hwnd:
                why = "the app exited before its owner window appeared" if not sp.alive() else \
                    "the owner window CompurrMainTest_<name> did not appear within 15 s"
            end = time.monotonic() + 5
            while hwnd and not us and time.monotonic() < end:
                us = winproc.query(hwnd, "us_to_visible")
                if not us:
                    time.sleep(0.01)
            if hwnd and not us:
                why = "the owner window answered, but counter 3 (us_to_visible) stayed 0 for 5 s"
        except OSError as e:
            why = "the hook did not answer: %s" % e
        finally:
            close_app(sp, hwnd)
            lock.close()
            clean_test_namespace(name)
        if not us:
            log("  launch %d: no start-up time: %s" % (i + 1, why))
            continue
        values.append(us / 1000.0)
        log("  launch %d: %.2f ms (harness: %.2f ms from process creation to resume)" % (
            i + 1, us / 1000.0, gaps[-1]))
    rec = {"app": "compurr", "runs": len(values),
           "ms_to_visible_median": round(statistics.median(values), 3) if values else 0,
           "noisy": not quiet or len(values) < args.runs, "ms_to_visible": [round(v, 3) for v in values],
           "quiet_threshold": QUIET["threshold"] if args.quiet_threshold is None else args.quiet_threshold}
    log("  median %.2f ms over %d launches%s; harness creation-to-resume median %.2f ms" % (
        rec["ms_to_visible_median"], len(values), " (noisy)" if rec["noisy"] else "",
        statistics.median(gaps) if gaps else 0.0))
    return store_section("startup", [rec], args)


# ---------------------------------------------------------------- selftest


def cmd_selftest(args):
    py = [sys.executable, "-I", "-c"]
    mib = 1 << 20
    fails = []

    def check(name, ok, detail):
        log("%-46s %s  %s" % (name, "pass" if ok else "FAIL", detail))
        if not ok:
            fails.append(name)

    base = winproc.run(py + ["pass"])
    alloc = winproc.run(py + ["b = bytearray(200 * 2**20)\nb[::4096] = b'\\x01' * len(range(0, len(b), 4096))"])
    delta = alloc["peak_commit_bytes"] - base["peak_commit_bytes"]
    check("peak commit of a 200 MiB child", abs(delta - 200 * mib) <= 20 * mib,
          "job peak %.1f MiB, baseline %.1f MiB, difference %.1f MiB (want 200 +- 20)"
          % (alloc["peak_commit_bytes"] / mib, base["peak_commit_bytes"] / mib, delta / mib))
    burn = winproc.run(py + ["import time\nwhile time.process_time() < 2.0: pass"])
    cpu = burn["cpu_user_s"] + burn["cpu_kernel_s"]
    check("CPU time of a child burning 2 s", 1.8 <= cpu <= 2.2,
          "user %.3f s + kernel %.3f s = %.3f s, wall %.2f s, cycles %d"
          % (burn["cpu_user_s"], burn["cpu_kernel_s"], cpu, burn["wall_s"], burn["cpu_cycles"]))
    one = winproc.run(py + ["pass"])
    two = winproc.run(py + ["import subprocess, sys\nsubprocess.run([sys.executable, '-I', '-c', 'pass'])"])
    check("grandchild counted by the job", two["processes"] == one["processes"] + 1,
          "%d processes without, %d with a grandchild" % (one["processes"], two["processes"]))
    t0 = time.monotonic()
    g = winproc.quiet_gate(threshold=-1.0, hold_s=3, timeout_s=3)  # no reading is ever at or under -1
    took = time.monotonic() - t0
    check("quiet gate times out cleanly", not g["quiet"] and took < 6,
          "quiet=%s after %.1f s (timeout 3 s)" % (g["quiet"], took))
    g2 = winproc.quiet_gate(threshold=1.01, hold_s=1, timeout_s=10)
    check("quiet gate passes when the threshold allows", g2["quiet"], "waited %.1f s" % g2["waited_s"])
    n = logical_processors()
    check("quiet rule defaults", QUIET == {"threshold": 1 / n, "hold_s": 1, "wait_s": 60},
          "at or under %.3f of the CPU (one of %d logical processors) for %g s, waited for up to %g s"
          % (QUIET["threshold"], n, QUIET["hold_s"], QUIET["wait_s"]))
    t = winproc.run(py + ["import time\ntime.sleep(30)"], timeout_s=1)
    check("run timeout ends the job", t["timed_out"] and t["wall_s"] < 5, "wall %.1f s" % t["wall_s"])
    # The harness's own cost per launch: process creation to ResumeThread, and the wall time of a
    # trivial child against its lifetime as the kernel records it (creation to exit).
    triv = [winproc.run(["C:/Windows/System32/cmd.exe", "/c", "exit"]) for _ in range(9)]
    gap = statistics.median(r["spawn_gap_s"] for r in triv) * 1000
    excess = statistics.median(r["wall_s"] - r["lifetime_s"] for r in triv) * 1000
    check("creation to resume of a trivial child", gap <= 5,
          "median %.2f ms over 9 launches of cmd /c exit (want <= 5 ms)" % gap)
    check("wall time of a trivial child vs its lifetime", excess <= 5,
          "median wall minus kernel lifetime %.2f ms; median wall %.1f ms (want <= 5 ms)"
          % (excess, statistics.median(r["wall_s"] for r in triv) * 1000))
    log("selftest: %s" % ("all passed" if not fails else "FAILED: " + ", ".join(fails)))
    return 1 if fails else 0


# ---------------------------------------------------------------- CLI


def main(argv=None):
    ap = argparse.ArgumentParser(prog="bench.py", description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    f = sub.add_parser("fetch")
    f.add_argument("--only", nargs="+", help="tool or download ids to fetch, or photos (helpers always; other "
                                             "corpora not rebuilt)")
    g = sub.add_parser("gen")
    g.add_argument("--only", nargs="+", help="generated corpus ids to build (default: all)")
    r = sub.add_parser("run")
    r.add_argument("--corpus", nargs="+")
    r.add_argument("--tool", nargs="+", choices=TOOL_ORDER)
    r.add_argument("--preset", nargs="+")
    r.add_argument("--variant", nargs="+", choices=VARIANTS)
    r.add_argument("--threads", nargs="+", choices=["default", "t1"])
    r.add_argument("--reps", type=int)
    r.add_argument("--quick", action="store_true", help="one repetition, default threads, short quiet gate")
    r.add_argument("--release-set", action="store_true",
                   help="every release corpus; Compurr verify at default threads (3 reps) and one thread (once), its "
                        "ablations at default threads; other tools at default threads (3 reps, or 1 after a step "
                        "of 30 s or more) and one thread (once)")
    r.add_argument("--dry-run", action="store_true",
                   help="print the rows of this run and the repetitions planned for each; measure nothing")
    r.add_argument("--gate", type=float, help="seconds to wait for a quiet hold before each timing "
                                              "(default %g; 5 with --quick; 0 skips the wait, timings not quiet)"
                                              % QUIET["wait_s"])
    r.add_argument("--quiet-threshold", type=float,
                   help="quiet means total CPU at or under this fraction of all logical processors (default "
                        "%.3f, one of %d)" % (QUIET["threshold"], logical_processors()))
    r.add_argument("--fresh", action="store_true", help="start a new run even when an interrupted one can be resumed")
    r.add_argument("--timeout", type=float, default=3600, help="seconds per command before it is ended")
    r.add_argument("--bin-dir")
    for name in ("idle", "startup"):
        p = sub.add_parser(name)
        p.add_argument("--app", help="compurr.exe to measure (default: <bin dir>/compurr.exe); a .py runs with Python")
        p.add_argument("--bin-dir")
        p.add_argument("--results", help="results file to add to (default: <cache>/runs/latest.json)")
    p = sub.choices["idle"]
    p.add_argument("--state", nargs="+", default=["asleep", "tray", "busy", "after_use"],
                   choices=["asleep", "tray", "busy", "after_use"])
    p.add_argument("--settle", type=int, default=90)
    p.add_argument("--sample", type=int, default=60)
    p.add_argument("--dwm-baseline", type=int, default=10)
    p.add_argument("--busy-input", help="file or folder dropped for the busy and after_use states "
                                        "(default: the Silesia corpus)")
    p = sub.choices["startup"]
    p.add_argument("--runs", type=int, default=15)
    p.add_argument("--gate", type=float, default=QUIET["wait_s"],
                   help="seconds to wait for a quiet hold before each launch (default %g)" % QUIET["wait_s"])
    p.add_argument("--quiet-threshold", type=float,
                   help="quiet means total CPU at or under this fraction of all logical processors (default "
                        "%.3f, one of %d)" % (QUIET["threshold"], logical_processors()))
    p = sub.add_parser("report")
    p.add_argument("--results", help="results file (default: <cache>/runs/latest.json; with --check, "
                                     "bench/results/latest.json when it exists)")
    p.add_argument("--out", help="default: bench/results/stats.json, or stats.sample.json with --sample")
    p.add_argument("--check", action="store_true", help="write nothing; exit 1 if the file would change, is "
                                                        "not valid, or the binaries differ from the run's")
    p.add_argument("--sample", action="store_true", help="the placeholder stats.sample.json, from bench/sample.py")
    p.add_argument("--bin-dir")
    sub.add_parser("selftest")
    args = ap.parse_args(argv)
    if args.cmd == "fetch":
        return cmd_fetch(args)
    if args.cmd == "gen":
        import gen
        return gen.main(args, sys.modules[__name__])
    if args.cmd == "run":
        return cmd_run(args)
    if args.cmd == "idle":
        return cmd_idle(args)
    if args.cmd == "startup":
        return cmd_startup(args)
    if args.cmd == "report":
        if args.sample:
            out = args.out or os.path.join(BENCH, "results", "stats.sample.json")
            return report.main(None, out, args.check, "", privacy.Scrubber(), sample=True)
        args.out = args.out or os.path.join(BENCH, "results", "stats.json")
        # --check compares against the run that wrote stats.json (bench/results/latest.json), not
        # whatever development run reached the cache last
        published = os.path.join(os.path.dirname(os.path.abspath(args.out)), "latest.json")
        results = args.results or (published if args.check and os.path.exists(published)
                                   else cache("runs", "latest.json"))
        if not os.path.exists(results):
            log("no results file: %s (bench.py run writes one)" % results)
            return 2
        return report.main(results, args.out, args.check, bin_dir(args.bin_dir), scrubber(args.bin_dir))
    if args.cmd == "selftest":
        return cmd_selftest(args)
    return 2


if __name__ == "__main__":
    sys.exit(main())
