"""Generated corpora for `bench.py gen` (standard library, ctypes, and ffmpeg for audio and PNG re-encoding).

Each generator writes a new folder <cache>/corpora/<id>/ and may leave a note in <id>.meta.json.
Screenshots are drawn with GDI into an off-screen bitmap: no window is opened and nothing from the
desktop is ever captured.
"""

import ctypes
import ctypes.wintypes as w
import glob
import gzip
import json
import os
import random
import re
import shutil
import struct
import subprocess
import zipfile
import zlib

import winproc

B = None  # the bench module, set by main()


def note(cid, text):
    with open(B.cache("corpora", cid + ".meta.json"), "w", encoding="utf-8") as f:
        json.dump({"note": text}, f)


def fresh(cid):
    dst = B.cache("corpora", cid)
    B.rmtree(dst)
    os.makedirs(dst)
    meta = B.cache("corpora", cid + ".meta.json")
    if os.path.exists(meta):
        os.remove(meta)
    return dst


def ffmpeg_version():
    r = subprocess.run(["ffmpeg", "-hide_banner", "-version"], capture_output=True, stdin=subprocess.DEVNULL,
                       creationflags=winproc.CREATE_NO_WINDOW)
    first = r.stdout.decode(errors="replace").splitlines()[0]
    return " ".join(first.split()[:3])


def ffmpeg(args):
    r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", "-y"] + args, capture_output=True,
                       stdin=subprocess.DEVNULL, creationflags=winproc.CREATE_NO_WINDOW, timeout=600)
    if r.returncode:
        raise RuntimeError("ffmpeg failed: " + r.stderr.decode(errors="replace")[:300])


# ---------------------------------------------------------------- screenshots (GDI, off screen)

gdi = ctypes.WinDLL("gdi32")


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [("biSize", w.DWORD), ("biWidth", w.LONG), ("biHeight", w.LONG), ("biPlanes", w.WORD),
                ("biBitCount", w.WORD), ("biCompression", w.DWORD), ("biSizeImage", w.DWORD),
                ("biXPelsPerMeter", w.LONG), ("biYPelsPerMeter", w.LONG), ("biClrUsed", w.DWORD),
                ("biClrImportant", w.DWORD)]


gdi.CreateCompatibleDC.restype = w.HDC
gdi.CreateCompatibleDC.argtypes = [w.HDC]
gdi.CreateDIBSection.restype = w.HBITMAP
gdi.CreateDIBSection.argtypes = [w.HDC, ctypes.c_void_p, w.UINT, ctypes.POINTER(ctypes.c_void_p), w.HANDLE, w.DWORD]
gdi.SelectObject.restype = w.HGDIOBJ
gdi.SelectObject.argtypes = [w.HDC, w.HGDIOBJ]
gdi.DeleteObject.argtypes = [w.HGDIOBJ]
gdi.DeleteDC.argtypes = [w.HDC]
gdi.CreateSolidBrush.restype = w.HBRUSH
gdi.CreatePen.restype = w.HPEN
gdi.CreateFontW.restype = w.HFONT
gdi.CreateFontW.argtypes = [ctypes.c_int] * 5 + [w.DWORD] * 8 + [w.LPCWSTR]
gdi.TextOutW.argtypes = [w.HDC, ctypes.c_int, ctypes.c_int, w.LPCWSTR, ctypes.c_int]
gdi.RoundRect.argtypes = [w.HDC] + [ctypes.c_int] * 6
gdi.Rectangle.argtypes = [w.HDC] + [ctypes.c_int] * 4
gdi.Ellipse.argtypes = [w.HDC] + [ctypes.c_int] * 4
gdi.SetTextColor.argtypes = [w.HDC, w.DWORD]
gdi.SetBkMode.argtypes = [w.HDC, ctypes.c_int]
u32 = ctypes.WinDLL("user32")
u32.FillRect.argtypes = [w.HDC, ctypes.POINTER(w.RECT), w.HBRUSH]

THEMES = {
    "light": {"bg": (243, 243, 243), "panel": (255, 255, 255), "chrome": (232, 232, 236), "text": (28, 28, 30),
              "muted": (110, 110, 118), "accent": (0, 103, 192), "line": (222, 222, 226), "key": (175, 0, 219),
              "str": (163, 21, 21), "num": (9, 134, 88)},
    "dark": {"bg": (32, 32, 34), "panel": (24, 24, 26), "chrome": (44, 44, 48), "text": (230, 230, 232),
             "muted": (150, 150, 158), "accent": (76, 160, 255), "line": (58, 58, 64), "key": (197, 134, 192),
             "str": (206, 145, 120), "num": (181, 206, 168)},
}
KEYWORDS = {"if", "else", "for", "while", "return", "int", "char", "void", "static", "struct", "const", "unsigned",
            "long", "case", "switch", "break", "include", "define", "typedef", "sizeof", "NULL"}


def rgb(c):
    return c[0] | (c[1] << 8) | (c[2] << 16)


class Canvas:
    def __init__(self, width, height):
        self.w, self.h = width, height
        self.dc = gdi.CreateCompatibleDC(None)
        bmi = BITMAPINFOHEADER(ctypes.sizeof(BITMAPINFOHEADER), width, -height, 1, 32, 0, 0, 0, 0, 0, 0)
        self.bits = ctypes.c_void_p()
        self.bmp = gdi.CreateDIBSection(self.dc, ctypes.byref(bmi), 0, ctypes.byref(self.bits), None, 0)
        gdi.SelectObject(self.dc, self.bmp)
        gdi.SetBkMode(self.dc, 1)
        self.objs = []

    def fill(self, x, y, wd, ht, color):
        br = gdi.CreateSolidBrush(rgb(color))
        r = w.RECT(x, y, x + wd, y + ht)
        u32.FillRect(self.dc, ctypes.byref(r), br)
        gdi.DeleteObject(br)

    def round(self, x, y, wd, ht, radius, fill, edge):
        br, pen = gdi.CreateSolidBrush(rgb(fill)), gdi.CreatePen(0, 1, rgb(edge))
        ob, op = gdi.SelectObject(self.dc, br), gdi.SelectObject(self.dc, pen)
        gdi.RoundRect(self.dc, x, y, x + wd, y + ht, radius, radius)
        gdi.SelectObject(self.dc, ob)
        gdi.SelectObject(self.dc, op)
        gdi.DeleteObject(br)
        gdi.DeleteObject(pen)

    def font(self, px, face, bold=False, cleartype=True):
        f = gdi.CreateFontW(-px, 0, 0, 0, 600 if bold else 400, 0, 0, 0, 1, 0, 0, 5 if cleartype else 4, 0, face)
        self.objs.append(f)
        return f

    def text(self, x, y, s, f, color):
        gdi.SelectObject(self.dc, f)
        gdi.SetTextColor(self.dc, rgb(color))
        gdi.TextOutW(self.dc, x, y, s, len(s))

    def rgb_bytes(self):
        raw = ctypes.string_at(self.bits, self.w * self.h * 4)
        out = bytearray(self.w * self.h * 3)
        out[0::3], out[1::3], out[2::3] = raw[2::4], raw[1::4], raw[0::4]
        return bytes(out)

    def close(self):
        for o in self.objs:
            gdi.DeleteObject(o)
        gdi.DeleteObject(self.bmp)
        gdi.DeleteDC(self.dc)


def write_png(path, width, height, data):
    """RGB PNG, filter 0 on every row, zlib level 6, IDAT split at 64 KiB."""
    stride = width * 3
    raw = b"".join(b"\0" + data[y * stride:(y + 1) * stride] for y in range(height))
    comp = zlib.compress(raw, 6)

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    out = [b"\x89PNG\r\n\x1a\n", chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))]
    out += [chunk(b"IDAT", comp[i:i + 65536]) for i in range(0, len(comp), 65536)]
    out.append(chunk(b"IEND", b""))
    with open(path, "wb") as f:
        f.write(b"".join(out))


def chrome(c, t, s, title, ui):
    """Window frame common to every scene: title bar, toolbar, status bar and a taskbar strip."""
    c.fill(0, 0, c.w, c.h, t["bg"])
    c.fill(0, 0, c.w, int(36 * s), t["chrome"])
    c.text(int(14 * s), int(9 * s), title, ui, t["text"])
    for x in (c.w - int(46 * s) * k for k in (1, 2, 3)):
        c.fill(x + int(16 * s), int(17 * s), int(14 * s), max(1, int(s)), t["muted"])
    c.fill(0, int(36 * s), c.w, int(44 * s), t["panel"])
    for i in range(9):
        c.round(int((12 + 40 * i) * s), int(44 * s), int(30 * s), int(28 * s), int(6 * s), t["chrome"], t["line"])
    c.fill(0, c.h - int(48 * s) - int(26 * s), c.w, int(26 * s), t["chrome"])
    c.text(int(12 * s), c.h - int(48 * s) - int(22 * s), "Ready", ui, t["muted"])
    c.fill(0, c.h - int(48 * s), c.w, int(48 * s), (30, 30, 36) if t is THEMES["dark"] else (220, 226, 236))
    for i in range(7):
        x = c.w // 2 - int(150 * s) + int(44 * s) * i
        c.round(x, c.h - int(40 * s), int(32 * s), int(32 * s), int(8 * s), t["accent"] if i == 2 else t["panel"],
                t["line"])


def scene_document(c, t, s, prose, start):
    ui = c.font(int(14 * s), "Segoe UI")
    chrome(c, t, s, "Notes.docx - Writer", ui)
    top, side = int(80 * s), int(260 * s)
    c.fill(0, top, side, c.h - top - int(74 * s), t["chrome"])
    for i, h in enumerate(["Contents", "Chapter I", "Chapter II", "Chapter III", "Notes", "Appendix"]):
        c.text(int(20 * s), top + int((16 + 30 * i) * s), h, ui, t["accent"] if i == 1 else t["text"])
    page_x, page_w = side + int(60 * s), min(int(820 * s), c.w - side - int(120 * s))
    c.fill(page_x, top + int(20 * s), page_w, c.h - top - int(114 * s), t["panel"])
    body, head = c.font(int(16 * s), "Georgia"), c.font(int(26 * s), "Segoe UI", True)
    c.text(page_x + int(48 * s), top + int(48 * s), "Chapter %d" % (start % 40 + 1), head, t["text"])
    y, line_h, i = top + int(100 * s), int(25 * s), start
    while y < c.h - int(140 * s):
        c.text(page_x + int(48 * s), y, prose[i % len(prose)][:int(page_w / (8.2 * s))], body, t["text"])
        y += line_h
        i += 1


def scene_code(c, t, s, code, start):
    ui, mono = c.font(int(13 * s), "Segoe UI"), c.font(int(15 * s), "Consolas")
    chrome(c, t, s, "fields.c - Editor", ui)
    top = int(80 * s)
    c.fill(0, top, int(48 * s), c.h - top - int(74 * s), t["chrome"])
    c.fill(int(48 * s), top, int(240 * s), c.h - top - int(74 * s), t["bg"])
    for i in range(18):
        c.text(int(64 * s), top + int((12 + 24 * i) * s), "src/module_%02d.c" % i, ui, t["text"])
    x0, y, line_h, i = int(300 * s), top + int(10 * s), int(21 * s), start
    c.fill(c.w - int(110 * s), top, int(110 * s), c.h - top - int(74 * s), t["bg"])
    while y < c.h - int(100 * s):
        line = code[i % len(code)].expandtabs(4)[:int((c.w - x0 - int(140 * s)) / (8.3 * s))]
        c.text(x0, y, "%4d" % (i + 1), mono, t["muted"])
        x = x0 + int(52 * s)
        for tok in re.split(r"(\W)", line):
            if not tok:
                continue
            col = t["key"] if tok in KEYWORDS else t["num"] if tok.isdigit() else t["text"]
            c.text(x, y, tok, mono, col)
            x += int(8.25 * s * len(tok))
        c.fill(c.w - int(100 * s), y // 8 + top, max(2, int(len(line) * s)), max(1, int(2 * s)), t["muted"])
        y += line_h
        i += 1


def scene_table(c, t, s, words, start):
    ui, cell = c.font(int(13 * s), "Segoe UI"), c.font(int(14 * s), "Calibri")
    chrome(c, t, s, "Budget 2026.xlsx - Sheets", ui)
    top, col_w, row_h = int(80 * s), int(118 * s), int(24 * s)
    rnd = random.Random(start)
    cols = (c.w - int(48 * s)) // col_w + 1
    c.fill(0, top, c.w, row_h, t["chrome"])
    for j in range(cols):
        c.text(int(48 * s) + j * col_w + int(6 * s), top + int(4 * s), chr(65 + j % 26), ui, t["muted"])
    r = 0
    y = top + row_h
    while y < c.h - int(100 * s):
        c.fill(0, y, c.w, 1, t["line"])
        c.text(int(8 * s), y + int(4 * s), str(r + 1), ui, t["muted"])
        for j in range(cols):
            x = int(48 * s) + j * col_w
            c.fill(x, y, 1, row_h, t["line"])
            if r == 0:
                c.text(x + int(6 * s), y + int(4 * s), words[(start + j) % len(words)][:12].title(), cell, t["text"])
            elif j == 0:
                c.text(x + int(6 * s), y + int(4 * s), words[(start + r * 7) % len(words)][:13], cell, t["text"])
            elif rnd.random() < 0.85:
                c.text(x + int(6 * s), y + int(4 * s), "{:,.2f}".format(rnd.random() * 10 ** rnd.randint(1, 5)),
                       cell, t["num"] if rnd.random() < 0.1 else t["text"])
        y += row_h
        r += 1


def scene_form(c, t, s, words, start):
    ui, big = c.font(int(14 * s), "Segoe UI"), c.font(int(28 * s), "Segoe UI", True)
    chrome(c, t, s, "Settings", ui)
    top, side = int(80 * s), int(300 * s)
    for i in range(12):
        y = top + int((20 + 40 * i) * s)
        if i == start % 12:
            c.round(int(10 * s), y - int(8 * s), side - int(20 * s), int(36 * s), int(8 * s), t["chrome"], t["chrome"])
        c.text(int(48 * s), y, words[(start + i * 3) % len(words)].title(), ui, t["text"])
    c.text(side + int(40 * s), top + int(24 * s), words[start % len(words)].title(), big, t["text"])
    y = top + int(90 * s)
    i = 0
    while y < c.h - int(160 * s):
        c.round(side + int(40 * s), y, c.w - side - int(80 * s), int(64 * s), int(8 * s), t["panel"], t["line"])
        c.text(side + int(64 * s), y + int(12 * s), " ".join(words[(start + i + k) % len(words)] for k in range(3)).title(),
               ui, t["text"])
        c.text(side + int(64 * s), y + int(34 * s), " ".join(words[(start + i * 5 + k) % len(words)] for k in range(8)),
               ui, t["muted"])
        on = (i + start) % 3 != 0
        x = c.w - int(140 * s)
        c.round(x, y + int(20 * s), int(44 * s), int(22 * s), int(22 * s), t["accent"] if on else t["panel"], t["muted"])
        k = x + (int(26 * s) if on else int(4 * s))
        gdi.Ellipse(c.dc, k, y + int(24 * s), k + int(14 * s), y + int(38 * s))
        y += int(76 * s)
        i += 1


def text_lines(path, encoding="latin-1"):
    with open(path, "rb") as f:
        data = f.read(4_000_000).decode(encoding, "replace")
    return [ln.rstrip() for ln in data.splitlines() if ln.strip() and all(32 <= ord(ch) < 127 or ch == "\t" for ch in ln)]


def gen_screenshots(cid):
    sil = B.cache("corpora", "silesia")
    if not os.path.isdir(sil):
        raise RuntimeError("needs the silesia corpus (bench.py fetch)")
    prose = text_lines(os.path.join(sil, "dickens"))
    code = [ln for ln in text_lines(os.path.join(sil, "samba"))
            if len(ln) < 120 and re.search(r"[;{}]\s*$", ln) and re.search(r"[(=]", ln)]
    words = sorted({x.lower() for x in re.findall(r"[A-Za-z]{4,10}", " ".join(prose[:3000]))})
    random.Random(7).shuffle(words)
    dst = fresh(cid)
    tmp = B.cache("work", "gen-screens")
    B.rmtree(tmp)
    os.makedirs(tmp)
    scenes = [("document", scene_document, prose), ("code", scene_code, code), ("table", scene_table, words),
              ("form", scene_form, words)]
    n = 0
    for i in range(15):
        size = [(1920, 1080), (2560, 1440)][i % 2]
        scale = [1.0, 1.5][(i // 2) % 2]
        theme = ["light", "dark"][(i // 4) % 2]
        for name, fn, src in scenes:
            c = Canvas(*size)
            try:
                fn(c, THEMES[theme], scale, src, i * 37 + 11)
                data = c.rgb_bytes()
            finally:
                c.close()
            n += 1
            out = os.path.join(dst, "%s-%02d-%dx%d-%s.png" % (name, i, size[0], size[1], theme))
            if n % 2:
                write_png(out, size[0], size[1], data)
            else:
                tmp_png = os.path.join(tmp, "raw.png")
                write_png(tmp_png, size[0], size[1], data)
                ffmpeg(["-i", tmp_png, "-pred", "mixed", "-bitexact", out])
    B.rmtree(tmp)
    note(cid, "%d PNGs; re-encoder %s" % (n, ffmpeg_version()))
    return n


# ---------------------------------------------------------------- other generated sets


def gen_versions(cid):
    """Two builds of the same large binaries from WinSxS: the near-duplicate case."""
    sxs = os.path.join(os.environ.get("SystemRoot", "C:\\Windows"), "WinSxS")
    parts = [("x64", "amd64_microsoft-windows-i..tmlrendering-legacy_31bf3856ad364e35_*", "mshtml.dll"),
             ("x86", "wow64_microsoft-windows-i..tmlrendering-legacy_31bf3856ad364e35_*", "mshtml.dll"),
             ("x64", "amd64_microsoft-windows-os-kernel_31bf3856ad364e35_*", "ntoskrnl.exe"),
             ("x64", "amd64_microsoft-windows-shell32_31bf3856ad364e35_*", "shell32.dll"),
             ("x86", "wow64_microsoft-windows-shell32_31bf3856ad364e35_*", "shell32.dll")]
    dst = fresh(cid)
    used = []
    for arch, pattern, name in parts:
        found = []
        for d in glob.glob(os.path.join(sxs, pattern)):
            f = os.path.join(d, name)
            ver = d.split("_")[-3]  # <arch>_<name>_<key>_<version>_<locale>_<hash>
            if os.path.isfile(f) and re.fullmatch(r"[\d.]+", ver):
                found.append((tuple(int(x) for x in ver.split(".")), f, ver))
        found.sort()
        if len(found) < 2:
            continue
        for label, (_, f, ver) in zip(("old", "new"), found[-2:]):
            out = os.path.join(dst, label, arch, name)
            os.makedirs(os.path.dirname(out), exist_ok=True)
            shutil.copyfile(f, out)
        used.append("%s %s %s and %s" % (arch, name, found[-2][2], found[-1][2]))
    if not used:
        raise RuntimeError("no binary has two builds in WinSxS on this machine")
    note(cid, "builds used: " + "; ".join(used))
    return 2 * len(used)


def gen_wav(cid):
    dst = fresh(cid)
    n = 0
    for track in ("02", "05", "11"):
        src = B.cache("unpacked", "goldberg-" + track, "goldberg-%s.flac" % track)
        if not os.path.exists(src):
            raise RuntimeError("needs goldberg-%s (bench.py fetch)" % track)
        ffmpeg(["-i", src, "-map_metadata", "-1", "-bitexact", "-c:a", "pcm_s16le", "-ar", "44100",
                os.path.join(dst, "goldberg-%s-16bit-44k.wav" % track)])
        n += 1
        if track == "05":
            ffmpeg(["-i", src, "-map_metadata", "-1", "-bitexact", "-c:a", "pcm_s24le",
                    os.path.join(dst, "goldberg-05-24bit-native.wav")])
            n += 1
    note(cid, "decoded by %s" % ffmpeg_version())
    return n


def gen_gzip(cid):
    sil = B.cache("corpora", "silesia")
    if not os.path.isdir(sil):
        raise RuntimeError("needs the silesia corpus (bench.py fetch)")
    dst = fresh(cid)
    names = sorted(os.listdir(sil))
    for name in names:
        with open(os.path.join(sil, name), "rb") as f:
            data = f.read()
        with open(os.path.join(dst, name + ".gz"), "wb") as f:
            f.write(gzip.compress(data, compresslevel=6, mtime=0))
    return len(names)


def media_share(path, prefix):
    try:
        with zipfile.ZipFile(path) as z:
            infos = z.infolist()
    except (zipfile.BadZipFile, OSError, ValueError):
        return 0.0
    total = sum(i.file_size for i in infos)
    media = sum(i.file_size for i in infos if i.filename.startswith(prefix))
    return media / total if total else 0.0


def gen_office_images(cid):
    dst = fresh(cid)
    n = 0
    for did, ext, prefix in (("napierone-docx", ".docx", "word/media/"), ("napierone-pptx", ".pptx", "ppt/media/")):
        src = B.cache("unpacked", did)
        if not os.path.isdir(src):
            raise RuntimeError("needs %s (bench.py fetch)" % did)
        files, _ = B.walk_files(src)
        for rel in files:
            if rel.lower().endswith(ext) and media_share(os.path.join(src, rel), prefix) >= 0.5:
                B.link_or_copy(os.path.join(src, rel), os.path.join(dst, os.path.basename(rel)))
                n += 1
    return n


def first(folder, pattern, count):
    if not os.path.isdir(folder):
        raise RuntimeError("needs %s" % folder)
    files, _ = B.walk_files(folder)
    picked = sorted(f for f in files if re.search(pattern, f, re.IGNORECASE))[:count]
    return [os.path.join(folder, f) for f in picked]


def gen_downloads_mix(cid):
    c, u = B.cache("corpora"), B.cache("unpacked")
    d = B.cache("downloads")
    picks = [os.path.join(d, "7zip-full", "7z2606-x64.exe"), os.path.join(d, "node", "node-v26.14.0-win-x64.zip"),
             os.path.join(d, "python-embed", "python-3.12.10-embed-amd64.zip"),
             os.path.join(d, "zstd", "zstd-v1.6.0-win64.zip"), os.path.join(d, "xz", "xz-5.8.4-windows.zip")]
    picks += first(os.path.join(c, "pdf"), r"\.pdf$", 20)
    picks += first(os.path.join(u, "napierone-docx"), r"\.docx$", 15)
    picks += first(os.path.join(u, "napierone-xlsx"), r"\.xlsx$", 15)
    picks += first(os.path.join(u, "napierone-pptx"), r"\.pptx$", 5)
    photos = os.path.isdir(os.path.join(c, "photos"))
    if photos:
        picks += first(os.path.join(c, "photos"), r"\.jpg$", 30)
    picks += first(os.path.join(c, "screenshots"), r"\.png$", 20)
    picks += first(os.path.join(u, "napierone-jpg"), r"\.jpe?g$", 20)
    picks += first(os.path.join(u, "napierone-png"), r"\.png$", 20)
    picks += [os.path.join(u, "sintel-480p", "sintel_trailer-480p.mp4"),
              os.path.join(u, "sintel-1080p", "sintel_trailer-1080p.mp4"),
              os.path.join(u, "goldberg-02", "goldberg-02.flac"), os.path.join(u, "goldberg-05", "goldberg-05.flac")]
    picks += first(os.path.join(c, "wav"), r"\.wav$", 1)
    picks += first(os.path.join(u, "napierone-csv"), r"\.csv$", 10)
    picks += first(os.path.join(u, "napierone-txt"), r"\.txt$", 10)
    picks += first(os.path.join(u, "napierone-html"), r"\.html?$", 10)
    missing = [p for p in picks if not os.path.exists(p)]
    if missing:
        raise RuntimeError("missing inputs, first: %s" % missing[0])
    dst = fresh(cid)
    for p in picks:
        name = os.path.basename(p)
        target = os.path.join(dst, name)
        if os.path.exists(target):
            target = os.path.join(dst, os.path.basename(os.path.dirname(p)) + "-" + name)
        B.link_or_copy(p, target)
    if not photos:
        note(cid, "built without the 30 photos: the photos corpus was not available")
    elif os.path.exists(B.cache("corpora", cid + ".meta.json")):
        os.remove(B.cache("corpora", cid + ".meta.json"))
    return len(picks)


def make_sparse(path, size):
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.DeviceIoControl.argtypes = [w.HANDLE, w.DWORD, w.LPVOID, w.DWORD, w.LPVOID, w.DWORD,
                                    ctypes.POINTER(w.DWORD), w.LPVOID]
    k32.SetFilePointerEx.argtypes = [w.HANDLE, ctypes.c_longlong, w.LPVOID, w.DWORD]
    k32.SetEndOfFile.argtypes = [w.HANDLE]
    import msvcrt
    with open(path, "wb") as f:
        h = msvcrt.get_osfhandle(f.fileno())
        got = w.DWORD()
        if not k32.DeviceIoControl(h, 0x000900C4, None, 0, None, 0, ctypes.byref(got), None):  # FSCTL_SET_SPARSE
            raise OSError("FSCTL_SET_SPARSE failed: %d" % ctypes.get_last_error())
        # f.truncate would write zeros (the C runtime's _chsize) and allocate the whole file
        if not (k32.SetFilePointerEx(h, size, None, 0) and k32.SetEndOfFile(h)):
            raise OSError("SetEndOfFile failed: %d" % ctypes.get_last_error())


def gen_stress(cid):
    dst = fresh(cid)
    notes = []
    open(os.path.join(dst, "empty.bin"), "wb").close()
    os.makedirs(os.path.join(dst, "empty folder"))
    big = os.path.join(dst, "big", "five-gib.bin")
    os.makedirs(os.path.dirname(big))
    make_sparse(big, 5 << 30)
    with open(B.cache("corpora", "enwik8", "enwik8"), "rb") as f:
        text = f.read()
    with open(big, "r+b") as f:
        f.write(text)
        f.seek((4 << 30) + 12345)
        f.write(text)
    notes.append("five-gib.bin is sparse: enwik8 at offset 0 and at 4 GiB + 12345, zeros elsewhere")
    many = os.path.join(dst, "many")
    for i in range(100_000):
        d = os.path.join(many, "d%02d" % (i // 1000), "s%d" % (i // 100 % 10))
        if i % 100 == 0:
            os.makedirs(d)
        with open(os.path.join(d, "f%05d.txt" % i), "wb") as f:
            f.write(("file %d\n" % i).encode() * (i % 7))
    deep = os.path.join(dst, "long")
    while len(deep) < 300:
        deep = os.path.join(deep, "a folder with a fairly long name to pass the old limit")
    os.makedirs(B.long(deep))
    with open(B.long(os.path.join(deep, "deep file.txt")), "wb") as f:
        f.write(b"more than 260 characters from the drive root\n")
    notes.append("the deep file's path is %d characters below the corpus folder" % (len(deep) - len(dst) + 15))
    names = os.path.join(dst, "names")
    os.makedirs(names)
    for n in ["naïve café.txt", "日本語のファイル.txt", "Ελληνικά.txt", "Кириллица.txt", "emoji 😺📦.txt",
              "a [b] {c} (d) #1 %20 & ' ` ~ ! @ $ ^ + = , ;.txt", "UPPER and lower.TXT", "x" * 200 + ".txt",
              "no extension", ".starts with a dot", "trailing.dots..txt"]:
        with open(os.path.join(names, n), "wb") as f:
            f.write(n.encode("utf-8"))
    attrs = os.path.join(dst, "attributes")
    os.makedirs(attrs)
    for n, flag in (("read-only.txt", 0x1), ("hidden.txt", 0x2)):
        p = os.path.join(attrs, n)
        with open(p, "wb") as f:
            f.write(n.encode())
        ctypes.windll.kernel32.SetFileAttributesW(p, flag)
    links = os.path.join(dst, "links")
    os.makedirs(links)
    r = subprocess.run(["cmd", "/c", "mklink", "/J", os.path.join(links, "junction to names"), names],
                       capture_output=True, stdin=subprocess.DEVNULL, creationflags=winproc.CREATE_NO_WINDOW)
    notes.append("junction: %s" % ("made" if r.returncode == 0 else "not made"))
    try:
        os.symlink(os.path.join(names, "no extension"), os.path.join(links, "file symlink.txt"))
        notes.append("file symlink: made")
    except OSError as e:
        notes.append("file symlink: not made without elevation or Developer Mode (%s)" % e.strerror)
    note(cid, "; ".join(notes))
    return 100_000 + 20


GENERATORS = {"screenshots": gen_screenshots, "versions": gen_versions, "wav": gen_wav, "gzip": gen_gzip,
              "office-images": gen_office_images, "stress": gen_stress, "downloads-mix": gen_downloads_mix}


def main(args, bench):
    global B
    B = bench
    corp = B.manifest("corpora.toml")["corpus"]
    order = [cid for cid, c in corp.items() if "gen" in c]
    order.sort(key=lambda cid: cid == "downloads-mix")  # it reuses the others
    failed = 0
    for cid in order:
        if args.only and cid not in args.only:
            continue
        try:
            n = GENERATORS[corp[cid]["gen"]](cid)
            B.log("gen %-14s built: %d files" % (cid, n))
        except Exception as e:  # noqa: BLE001 - report and go on with the next corpus
            failed += 1
            B.log("gen %-14s FAILED: %s" % (cid, e))
    return 1 if failed else 0
