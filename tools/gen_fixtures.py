"""Generate the small deterministic fixtures of the typed routes into testdata/fixtures/.

    python tools/gen_fixtures.py           write every fixture
    python tools/gen_fixtures.py --check   regenerate in memory and compare byte for byte

Everything comes from the Python standard library (zlib, zipfile, gzip, wave, struct), except the
JPEG files, which need Pillow. Byte-exact output depends on the encoder versions, so the script
checks them first: zlib 1.3.1 (the one CPython 3.12 for Windows bundles) and Pillow 12.3.0. Run
it from a virtual environment that has exactly that Pillow, for example:

    python -m venv <scratch>/venv && <scratch>/venv/Scripts/python -m pip install pillow==12.3.0
    <scratch>/venv/Scripts/python tools/gen_fixtures.py --check
"""

import gzip
import io
import os
import struct
import sys
import wave
import zipfile
import zlib

ZLIB_VERSION = "1.3.1"
PILLOW_VERSION = "12.3.0"
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "testdata", "fixtures")
DATE = (2024, 5, 17, 12, 30, 0)


class Rng:
    """xorshift32, so every byte is reproducible without the random module."""

    def __init__(self, seed):
        self.s = seed or 1

    def next(self):
        s = self.s
        s ^= (s << 13) & 0xFFFFFFFF
        s ^= s >> 17
        s ^= (s << 5) & 0xFFFFFFFF
        self.s = s
        return s

    def byte(self):
        return self.next() & 0xFF


def picture(width, height, channels, seed=7, noise=12):
    """A smooth scene with a little noise: gradients, a disc and a stripe band."""
    rng = Rng(seed)
    out = bytearray()
    for y in range(height):
        for x in range(width):
            r = (x * 255) // max(1, width - 1)
            g = (y * 255) // max(1, height - 1)
            b = 128 + ((x - width // 2) * (y - height // 2)) // max(1, width)
            if (x - width // 3) ** 2 + (y - height // 2) ** 2 < (min(width, height) // 4) ** 2:
                r, g, b = 240, 200, 40
            if height // 5 <= y < height // 5 + 3:
                r, g, b = 20, 20, 20
            px = [r, g, b, 255 - (x + y) % 256]
            for c in range(channels):
                n = rng.next() % (2 * noise + 1) - noise if noise else 0
                out.append(max(0, min(255, (px[c] if channels != 1 else (r + g + b) // 3) + n)))
    return bytes(out)


def text(words, seed):
    rng = Rng(seed)
    vocab = ["loaf", "purr", "knead", "mint", "archive", "quiet", "small", "files", "every",
             "bit", "back", "window", "tray", "sleep", "stretch", "paw", "whisker", "nap"]
    return " ".join(vocab[rng.next() % len(vocab)] for _ in range(words)).encode()


def xml_body(paragraphs, seed):
    rng = Rng(seed)
    parts = ['<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<w:document xmlns:w='
             '"http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>']
    for i in range(paragraphs):
        words = text(8 + rng.next() % 20, seed + i).decode()
        parts.append(f'<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:b w:val="{i % 2}"/>'
                     f'</w:rPr><w:t xml:space="preserve">{words}</w:t></w:r></w:p>')
    parts.append("</w:body></w:document>")
    return "".join(parts).encode()


# ---------------------------------------------------------------- ZIP

def raw_deflate(data, level):
    c = zlib.compressobj(level, zlib.DEFLATED, -15)
    return c.compress(data) + c.flush()


def build_zip(members, descriptors=False):
    """members: (name, data, method, level). A minimal writer with optional data descriptors."""
    out = bytearray()
    central = bytearray()
    for name, data, method, level in members:
        name_b = name.encode()
        body = raw_deflate(data, level) if method == 8 else data
        crc = zlib.crc32(data)
        flags = 0x08 if descriptors else 0
        offset = len(out)
        local_crc, local_c, local_u = (0, 0, 0) if descriptors else (crc, len(body), len(data))
        out += struct.pack("<IHHHHHIIIHH", 0x04034B50, 20, flags, method, 0x6000, 0x58B1,
                           local_crc, local_c, local_u, len(name_b), 0) + name_b + body
        if descriptors:
            out += struct.pack("<IIII", 0x08074B50, crc, len(body), len(data))
        central += struct.pack("<IHHHHHHIIIHHHHHII", 0x02014B50, 20, 20, flags, method, 0x6000,
                               0x58B1, crc, len(body), len(data), len(name_b), 0, 0, 0, 0, 0,
                               offset) + name_b
    cd_off = len(out)
    out += central
    out += struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, len(members), len(members), len(central),
                       cd_off, 0)
    return bytes(out)


def zipfile_bytes(members, force_zip64=False):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, data, method, level in members:
            info = zipfile.ZipInfo(name, DATE)
            info.compress_type = method
            if force_zip64:
                z.compresslevel = level
                with z.open(info, "w", force_zip64=True) as f:
                    f.write(data)
            else:
                z.writestr(info, data, compresslevel=level if method else None)
    return buf.getvalue()


def office(kind, seed):
    """docx/xlsx/pptx-shaped: the parts and paths Office writes, Deflate level 6."""
    ct = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.'
          'openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType='
          '"application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" '
          'ContentType="application/xml"/></Types>').encode()
    rels = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://'
            'schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type='
            '"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" '
            f'Target="{kind}"/></Relationships>').encode()
    members = [("[Content_Types].xml", ct, 8, 6), ("_rels/.rels", rels, 8, 6)]
    if kind == "word/document.xml":
        members.append(("word/document.xml", xml_body(120, seed), 8, 6))
        members.append(("word/styles.xml", xml_body(30, seed + 1), 8, 6))
    elif kind == "xl/workbook.xml":
        rows = "".join(f'<row r="{r}">' + "".join(
            f'<c r="{chr(65 + c)}{r}"><v>{(r * 37 + c * 11) % 1000}</v></c>' for c in range(8))
            + "</row>" for r in range(1, 200))
        members.append(("xl/workbook.xml", b"<workbook><sheets><sheet name=\"S\"/></sheets></workbook>", 8, 6))
        members.append(("xl/worksheets/sheet1.xml", f"<worksheet><sheetData>{rows}</sheetData></worksheet>".encode(), 8, 6))
    else:
        for i in range(1, 4):
            members.append((f"ppt/slides/slide{i}.xml", xml_body(25, seed + i), 8, 6))
        members.append(("ppt/media/image1.png", png_file(24, 16, 2, picture(24, 16, 3, 5), level=9), 0, 0))
    members.append(("docProps/core.xml", text(40, seed + 9), 8, 6))
    return zipfile_bytes(members)


# ---------------------------------------------------------------- PNG

def png_chunk(kind, data, crc=None):
    c = zlib.crc32(kind + data) if crc is None else crc
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", c)


def filtered_rows(width, height, channels, pixels):
    stride = width * channels
    out = bytearray()
    for y in range(height):
        row = pixels[y * stride:(y + 1) * stride]
        ftype = y % 3  # none, sub, up
        out.append(ftype)
        for i, v in enumerate(row):
            if ftype == 1:
                v = (v - (row[i - channels] if i >= channels else 0)) & 0xFF
            elif ftype == 2:
                v = (v - (pixels[(y - 1) * stride + i] if y else 0)) & 0xFF
            out.append(v)
    return bytes(out)


def adam7(width, height, channels, pixels):
    passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
    out = bytearray()
    for x0, y0, dx, dy in passes:
        cols = range(x0, width, dx)
        for y in range(y0, height, dy):
            if not cols:
                continue
            out.append(0)
            for x in cols:
                i = (y * width + x) * channels
                out += pixels[i:i + channels]
    return bytes(out)


def png_file(width, height, color, pixels, level=6, splits=(), interlace=0, bad_crc=None):
    channels = {0: 1, 2: 3, 6: 4}[color]
    raw = adam7(width, height, channels, pixels) if interlace else filtered_rows(width, height, channels, pixels)
    z = zlib.compress(raw, level)
    out = b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, color, 0, 0, interlace))
    out += png_chunk(b"tEXt", b"Software\0fixtures")
    cuts = [0, *splits, len(z)]
    for i in range(len(cuts) - 1):
        crc = 0xDEADBEEF if bad_crc == i else None
        out += png_chunk(b"IDAT", z[cuts[i]:cuts[i + 1]], crc)
    return out + png_chunk(b"IEND", b"")


def screenshot(width, height):
    """Flat UI-like content: bars, boxes and glyph-like dots."""
    out = bytearray()
    for y in range(height):
        for x in range(width):
            c = (246, 246, 248)
            if y < 12:
                c = (40, 44, 52)
            elif 20 <= y < 30 and 8 <= x < width - 8:
                c = (255, 255, 255) if (x // 3 + y // 2) % 5 else (60, 60, 60)
            elif x < 18:
                c = (230, 232, 236)
            out += bytes(c)
    return bytes(out)


# ---------------------------------------------------------------- gzip

def gzip_member(data, name=None, level=9, extra=None, comment=None, hcrc=False):
    flags = (4 if extra else 0) | (8 if name else 0) | (16 if comment else 0) | (2 if hcrc else 0)
    head = struct.pack("<BBBBIBB", 0x1F, 0x8B, 8, flags, 0, 2 if level == 9 else 0, 255)
    if extra:
        head += struct.pack("<H", len(extra)) + extra
    if name:
        head += name + b"\0"
    if comment:
        head += comment + b"\0"
    if hcrc:
        head += struct.pack("<H", zlib.crc32(head) & 0xFFFF)
    return head + raw_deflate(data, level) + struct.pack("<II", zlib.crc32(data), len(data) & 0xFFFFFFFF)


def gzip_module(data, name):
    buf = io.BytesIO()
    with gzip.GzipFile(filename=name, mode="wb", fileobj=buf, mtime=0, compresslevel=6) as g:
        g.write(data)
    return buf.getvalue()


# ---------------------------------------------------------------- PDF

def pdf():
    objs = []
    content = b"BT /F1 12 Tf 72 720 Td (" + text(60, 3) + b") Tj ET\n" * 6
    stream2 = text(400, 11)
    objs.append(b"<< /Type /Catalog /Pages 2 0 R >>")
    objs.append(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
    objs.append(b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << >> >>")
    for data, eol in ((content, b"\r\n"), (stream2, b"\n")):
        z = zlib.compress(data, 6)
        objs.append(b"<< /Length " + str(len(z)).encode() + b" /Filter /FlateDecode >>\nstream" + eol + z + b"\nendstream")
    out = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets = []
    for i, o in enumerate(objs, 1):
        offsets.append(len(out))
        out += f"{i} 0 obj\n".encode() + o + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(objs) + 1}\n0000000000 65535 f \n".encode()
    for off in offsets:
        out += f"{off:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return bytes(out)


# ---------------------------------------------------------------- WAV

def tone(frames, channels, bits, seed):
    rng = Rng(seed)
    out = bytearray()
    amp = {8: 90, 16: 9000, 24: 2_000_000}[bits]
    phase = [0, 0]
    for i in range(frames):
        for c in range(channels):
            phase[c] = (phase[c] + 7 + 3 * c) % 1000
            tri = abs(phase[c] - 500) - 250
            v = tri * amp // 250 + (rng.next() % 17 - 8) * (amp // 400 + 1)
            if bits == 8:
                out.append(max(0, min(255, v + 128)))
            elif bits == 16:
                out += struct.pack("<h", max(-32768, min(32767, v)))
            else:
                out += struct.pack("<i", v)[:3]
    return bytes(out)


def wav_module(frames, channels, bits, rate, seed):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(bits // 8)
        w.setframerate(rate)
        w.writeframes(tone(frames, channels, bits, seed))
    return buf.getvalue()


def riff(chunks):
    body = b"WAVE" + b"".join(cid + struct.pack("<I", len(data)) + data + (b"\0" if len(data) % 2 else b"")
                              for cid, data in chunks)
    return b"RIFF" + struct.pack("<I", len(body)) + body


def fmt_chunk(channels, bits, rate):
    align = channels * bits // 8
    return struct.pack("<HHIIHH", 1, channels, rate, rate * align, align, bits)


# ---------------------------------------------------------------- BMP, PNM

def bmp(width, height, bpp, pixels, top_down=False):
    channels = bpp // 8
    stride = (width * channels + 3) & ~3
    rows = []
    for y in range(height):
        row = bytearray()
        for x in range(width):
            i = (y * width + x) * channels
            px = pixels[i:i + channels]
            row += bytes([px[2], px[1], px[0]] + ([px[3]] if channels == 4 else []))
        rows.append(bytes(row) + b"\0" * (stride - len(row)))
    data = b"".join(rows if top_down else reversed(rows))
    head = struct.pack("<2sIHHI", b"BM", 54 + len(data), 0, 0, 54)
    info = struct.pack("<IiiHHIIiiII", 40, width, -height if top_down else height, 1, bpp, 0, len(data), 2835, 2835, 0, 0)
    return head + info + data


def pnm(magic, width, height, pixels, comment=True):
    head = magic + (b"\n# fixture\n" if comment else b"\n") + f"{width} {height}\n255\n".encode()
    return head + pixels


# ---------------------------------------------------------------- JPEG

def jpegs():
    from PIL import Image

    rgb = Image.frombytes("RGB", (96, 72), picture(96, 72, 3, 21, 6))
    out = {}

    def save(img, **kw):
        buf = io.BytesIO()
        img.save(buf, "JPEG", **kw)
        return buf.getvalue()

    base = save(rgb, quality=85)
    out["jpeg_baseline.jpg"] = base
    out["jpeg_progressive.jpg"] = save(rgb, quality=85, progressive=True)
    out["jpeg_gray.jpg"] = save(rgb.convert("L"), quality=90)
    out["jpeg_444_q95.jpg"] = save(rgb, quality=95, subsampling=0)
    out["jpeg_optimized.jpg"] = save(rgb, quality=75, optimize=True)
    out["jpeg_cmyk.jpg"] = save(rgb.convert("CMYK"), quality=85)
    out["jpeg_truncated.jpg"] = base[: len(base) * 6 // 10]
    out["jpeg_trailing.jpg"] = base + bytes(Rng(99).byte() for _ in range(300))
    out["jpeg_restart.jpg"] = save(rgb, quality=80, restart_marker_blocks=4)
    return out


# ---------------------------------------------------------------- all

def fixtures():
    f = {}
    f.update(jpegs())

    doc = xml_body(60, 1)
    blob = bytes(Rng(5).byte() for _ in range(3000))
    f["zip_mixed.zip"] = zipfile_bytes([
        ("readme.txt", text(300, 2), zipfile.ZIP_STORED, 0),
        ("level1.xml", doc, zipfile.ZIP_DEFLATED, 1),
        ("level6.xml", doc, zipfile.ZIP_DEFLATED, 6),
        ("level9.txt", text(900, 4), zipfile.ZIP_DEFLATED, 9),
        ("noise.bin", blob, zipfile.ZIP_DEFLATED, 6),
        ("tiny.txt", b"purr", zipfile.ZIP_DEFLATED, 6),
        ("empty.txt", b"", zipfile.ZIP_DEFLATED, 6),
    ])
    f["zip_zip64.zip"] = zipfile_bytes([
        ("a.xml", xml_body(40, 8), zipfile.ZIP_DEFLATED, 6),
        ("b.txt", text(500, 9), zipfile.ZIP_DEFLATED, 9),
    ], force_zip64=True)
    f["zip_descriptor.zip"] = build_zip([
        ("one.xml", xml_body(50, 12), 8, 6),
        ("two.txt", text(400, 13), 0, 0),
        ("three.txt", text(700, 14), 8, 9),
    ], descriptors=True)
    f["office.docx"] = office("word/document.xml", 20)
    f["office.xlsx"] = office("xl/workbook.xml", 30)
    f["office.pptx"] = office("ppt/presentation.xml", 40)

    pic = picture(64, 48, 3, 3)
    f["png_idat_split.png"] = png_file(64, 48, 2, pic, splits=(100, 101, 900))
    f["png_bad_crc.png"] = png_file(64, 48, 2, pic, splits=(500,), bad_crc=1)
    f["png_interlaced.png"] = png_file(40, 30, 6, picture(40, 30, 4, 4), interlace=1)
    f["png_gray_level9.png"] = png_file(50, 40, 0, picture(50, 40, 1, 6), level=9)
    f["png_screenshot.png"] = png_file(160, 90, 2, screenshot(160, 90), level=6)

    data = text(3000, 50)
    f["gz_named.gz"] = gzip_module(data, "notes.txt")
    f["gz_multi.gz"] = gzip_member(data[:9000], b"part1.txt") + gzip_member(xml_body(40, 51), None, level=6)
    f["gz_fields.gz"] = gzip_member(text(800, 52), b"x.txt", extra=b"AB\x02\x00hi", comment=b"loaf", hcrc=True)

    f["pdf_flate.pdf"] = pdf()

    f["wav_s16_stereo.wav"] = wav_module(6000, 2, 16, 22050, 60)
    f["wav_u8_mono.wav"] = wav_module(7001, 1, 8, 11025, 61)
    f["wav_s24_stereo.wav"] = wav_module(4000, 2, 24, 48000, 62)
    f["wav_s16_mono.wav"] = wav_module(5000, 1, 16, 16000, 63)
    pcm = tone(4000, 2, 16, 64)
    f["wav_extra_chunks.wav"] = riff([
        (b"fmt ", fmt_chunk(2, 16, 22050)),
        (b"LIST", b"INFOISFT\x06\0\0\0Loaf\0\0"),
        (b"data", pcm),
        (b"id3 ", b"ID3\x04\0\0\0\0\0\0"),
    ])
    odd = tone(3001, 2, 16, 65)[:-1]
    f["wav_odd_length.wav"] = riff([(b"fmt ", fmt_chunk(2, 16, 22050)), (b"data", odd)])

    f["bmp_24.bmp"] = bmp(13, 11, 24, picture(13, 11, 3, 70))
    f["bmp_32_topdown.bmp"] = bmp(10, 9, 32, picture(10, 9, 4, 71), top_down=True)
    f["bmp_24_large.bmp"] = bmp(97, 70, 24, picture(97, 70, 3, 72, 3))
    f["ppm_p6.ppm"] = pnm(b"P6", 40, 30, picture(40, 30, 3, 73, 4))
    f["pgm_p5.pgm"] = pnm(b"P5", 45, 33, picture(45, 33, 1, 74, 4), comment=False)
    return f


def main():
    if zlib.ZLIB_RUNTIME_VERSION != ZLIB_VERSION:
        sys.exit(f"needs zlib {ZLIB_VERSION}, found {zlib.ZLIB_RUNTIME_VERSION}")
    try:
        import PIL
    except ImportError:
        sys.exit(f"needs Pillow {PILLOW_VERSION} (see the docstring)")
    if PIL.__version__ != PILLOW_VERSION:
        sys.exit(f"needs Pillow {PILLOW_VERSION}, found {PIL.__version__}")
    made = fixtures()
    total = sum(len(v) for v in made.values())
    if total > 3_000_000:
        sys.exit(f"fixtures are {total} bytes, over the 3 MB budget")
    check = "--check" in sys.argv[1:]
    os.makedirs(OUT, exist_ok=True)
    on_disk = {n for n in os.listdir(OUT) if n != ".gitkeep"}
    bad = []
    for name, data in sorted(made.items()):
        path = os.path.join(OUT, name)
        if check:
            if not os.path.exists(path) or open(path, "rb").read() != data:
                bad.append(name)
        else:
            with open(path, "wb") as fh:
                fh.write(data)
    stale = sorted(on_disk - set(made))
    if check:
        if bad or stale:
            sys.exit(f"differs: {bad}; not generated by this script: {stale}")
        print(f"ok: {len(made)} fixtures, {total} bytes, identical")
    else:
        for name in stale:
            os.remove(os.path.join(OUT, name))
        print(f"wrote {len(made)} fixtures, {total} bytes")


if __name__ == "__main__":
    main()
