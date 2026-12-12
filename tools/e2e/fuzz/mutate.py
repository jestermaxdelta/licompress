"""The mutation classes of the hostile-input run. Each takes a random generator and a seed archive
and returns (bytes of the mutant, a short note). The raw classes damage bytes as they are; the
others rebuild the archive with valid tags and hashes around the damage, so the reader's own
checks, the codecs and the typed decoders see it."""
import struct

import purrfmt
from b3 import blake3
from purrfmt import LAST, PAYLOAD_MAX, U64, Frame

U32 = 0xFFFFFFFF
BIG = (255, 65535, 1 << 20, (1 << 20) + 1, 1 << 26, (1 << 26) + 1, 1 << 28, (1 << 28) + 1,
       0x7FFFFFFF, U32, 1 << 32, 1 << 40, (1 << 63) - 1, 1 << 63, U64)
MEM_KIB_MAX = 4_194_304
# Names an index must refuse, names only Windows refuses (among them 256 and 765 bytes long), and
# harmless ones.
NAMES = (b".", b"..", b"a/b", b"a\\b", b"", b"nul\x00x", b"\xff\xfe", b"\xed\xa0\x80",
         b"x" * 766, b"x" * 255, b"x" * 256, b"x" * 765, b"CON", b"aux.txt", b"a:b", b"trail. ",
         b"name?*.txt", b"plain.txt", "é日本.bin".encode(), b"\xf0\x9f\x90\x88")


class Skip(Exception):
    """This class has nothing to work on in this seed."""


def raised(rng, v, cap=U64):
    """A value above v (v itself only when v is already the cap)."""
    picks = [v + 1, v + rng.randint(2, 1 << 16), v * 2 + 1, v << rng.randint(1, 24)]
    picks += [b for b in BIG if b > v]
    return min(rng.choice(picks), cap)


def coding(rng):
    """How the rebuilt index is coded: 0 STORE, otherwise the LZMA2 dictionary log2."""
    return rng.choice((0, 0, 0, 12, 16, 24))


def bit(rng):
    return 1 << rng.randrange(8)


def bitflip(rng, s):
    d = bytearray(s.data)
    n = rng.choice((1, 1, 1, 2, 3, 8))
    where = rng.random()
    for _ in range(n):
        if where < 0.6:
            i = rng.randrange(len(d))
        elif where < 0.8:  # the trailer and the index
            i = len(d) - 1 - rng.randrange(min(len(d), 400))
        else:  # the header and the first frame header
            i = rng.randrange(min(len(d), 80))
        d[i] ^= bit(rng)
    return bytes(d), f"{n} bit(s)"


def byteedit(rng, s):
    d = bytearray(s.data)
    i = rng.randrange(len(d))
    n = len(d[i:i + rng.randint(1, 64)])
    op = rng.choice(("random", "zero", "ones", "delete", "insert", "repeat", "swap"))
    if op == "random":
        d[i:i + n] = rng.randbytes(n)
    elif op == "zero":
        d[i:i + n] = bytes(n)
    elif op == "ones":
        d[i:i + n] = b"\xff" * n
    elif op == "delete":
        del d[i:i + n]
    elif op == "insert":
        d[i:i] = rng.randbytes(n)
    elif op == "repeat":
        d[i:i] = d[i:i + n]
    else:
        j = rng.randrange(len(d))
        m = min(n, len(d) - j)
        d[i:i + m], d[j:j + m] = bytes(d[j:j + m]), bytes(d[i:i + m])
    return bytes(d), op


def truncate(rng, s):
    d = s.data
    op = rng.choice(("tail", "tail", "in-trailer", "head", "middle", "keep-trailer", "prefix",
                     "suffix", "tiny"))
    if op == "tail":
        out = d[:rng.randrange(len(d))]
    elif op == "in-trailer":
        out = d[:len(d) - rng.randint(1, 70)]
    elif op == "head":
        out = d[rng.randint(1, min(len(d) - 1, 4096)):]
    elif op == "middle":
        i = rng.randrange(len(d) - 64)
        out = d[:i] + d[i + rng.randint(1, len(d) - 64 - i):]
    elif op == "keep-trailer":
        out = d[:rng.randrange(len(d) - 64)] + d[-64:]
    elif op == "prefix":  # bytes before the archive are allowed (a self-extractor stub)
        out = rng.randbytes(rng.choice((1, 16, 4096, 70000))) + d
    elif op == "suffix":
        out = d + rng.randbytes(rng.randint(1, 100))
    else:
        out = rng.choice((b"", d[:8], d[:16], d[-64:], d[:8] + d[-64:], purrfmt.MAGIC * 12))
    return out, op


def trailer(rng, s):
    d = s.data
    t = purrfmt.trailer_fields(d)
    field = rng.choice(("index_offset", "index_raw_len", "archive_len", "index_hash", "index_codec",
                        "index_dict_log2", "reserved", "codec-swap"))
    v = t.get(field)
    if field == "index_offset":
        t[field] = rng.choice((0, 15, 16, 54, 55, 56, v - 24, v - 1, v + 1, v + 24,
                               rng.randrange(t["archive_len"] + 64), t["archive_len"] - 64,
                               t["archive_len"], raised(rng, v)))
    elif field == "index_raw_len":
        t[field] = rng.choice((0, v - 1, v + 1, raised(rng, v), raised(rng, v), 1 << 28,
                               (1 << 28) + 1))
    elif field == "archive_len":
        t[field] = rng.choice((0, 63, 64, 80, v - 1, v + 1, raised(rng, v)))
    elif field == "index_hash":
        h = bytearray(v)
        h[rng.randrange(16)] ^= bit(rng)
        t[field] = bytes(h)
    elif field == "index_codec":
        t[field] = rng.choice((1, 3, 4, 255, 2 if v == 0 else 0))
    elif field == "index_dict_log2":
        t[field] = rng.choice((0, 1, 11, 12, 20, 24, 25, 30, 31, 32, 40, 64, 255))
    elif field == "reserved":  # readers ignore it
        t[field] = rng.randint(1, 0xFFFF)
    else:
        t["index_codec"] = 0 if t["index_codec"] else 2
        t["index_dict_log2"] = rng.choice((0, 12, 24))
    tail = purrfmt.trailer_bytes(t)
    note = field
    if rng.random() < 0.1:
        tail = tail[:48] + d[-16:]
        note += ", stale tag"
    return d[:-64] + tail, note


def features(rng, s):
    d = bytearray(s.data)
    t = purrfmt.trailer_fields(d)
    op = rng.choice(("set-unknown", "set-unknown", "set-known", "set-test", "random", "clear",
                     "major", "minor"))
    if op == "major":
        d[8] = rng.choice((0, 2, 3, 127, 255))
        return bytes(d), op
    if op == "minor":  # any minor version is accepted
        d[9] = rng.choice((1, 7, 255))
        return bytes(d), op
    f = t["features"]
    if op == "set-unknown":
        f |= 1 << rng.randint(4, 30)
    elif op == "set-known":
        f |= 1 << rng.randint(0, 3)
    elif op == "set-test":
        f |= 1 << 31
    elif op == "random":
        f = rng.getrandbits(32)
    else:
        f &= rng.choice((0, ~(1 << rng.randint(0, 3))))
    t["features"] = f
    return bytes(d[:-64]) + purrfmt.trailer_bytes(t), f"{op} {f & U32:#010x}"


def header(rng, s):
    d = bytearray(s.data)
    header_len = struct.unpack_from("<H", d, 10)[0]
    op = rng.choice(("magic", "len", "len", "reserved", "note", "resize-note", "resize-note"))
    if op == "magic":
        d[rng.randrange(8)] ^= bit(rng)
    elif op == "len":
        struct.pack_into("<H", d, 10, rng.choice((0, 15, 16, header_len - 1, header_len + 1,
                                                  header_len + 24, 4096, 4097, 0xFFFF)))
    elif op == "reserved":  # readers ignore it
        d[rng.randrange(12, 16)] = rng.randint(1, 255)
    elif op == "note":  # never parsed
        if header_len <= 16:
            raise Skip
        d[rng.randrange(16, header_len)] = rng.randrange(256)
    else:  # a header of another length, the frames moved to match: valid up to 4,096
        a = s.archive()
        n = rng.choice((16, 17, 56, 4095, 4096, 4097, 5000))
        a.header = bytearray(a.header[:16]) + rng.randbytes(n - 16)
        struct.pack_into("<H", a.header, 10, n)
        return a.build(dict_log2=coding(rng)), f"{op} {n}"
    return bytes(d), op


def frame(rng, s):
    """One field of one frame header, DATA or INDEX, mostly with the tag made valid again."""
    d = bytearray(s.data)
    off, plen = rng.choice(s.frames)
    kind, flags, reserved, chunk_id, seq, _ = struct.unpack_from("<BBHIII", d, off)
    field = rng.choice(("type", "flags", "reserved", "chunk_id", "seq", "payload_len", "tag"))
    stated = plen
    if field == "type":
        kind = rng.choice((0, 1, 2, 3, 0x7F, 0x80, 0xC0, 0xFF))
    elif field == "flags":
        flags ^= rng.choice((LAST, LAST, 2, 4, 0x80, 0xFE))
    elif field == "reserved":
        reserved = rng.randint(1, 0xFFFF)
    elif field == "chunk_id":
        chunk_id = rng.choice((0, 1, chunk_id + 1, chunk_id - 1, U32 - 1, U32, rng.getrandbits(32)))
    elif field == "seq":
        seq = rng.choice((0, 1, seq + 1, seq + 2, U32))
    elif field == "payload_len":
        stated = rng.choice((0, 1, plen - 1, plen + 1, PAYLOAD_MAX, PAYLOAD_MAX + 1, 0x7FFFFFFF, U32))
    else:
        d[off + 16 + rng.randrange(8)] ^= bit(rng)
        return bytes(d), field
    struct.pack_into("<BBHIII", d, off, kind, flags, reserved, chunk_id & U32, seq & U32, stated & U32)
    note = field
    if rng.random() < 0.75:  # the tag a reader would compute over what it takes for the payload
        d[off + 16:off + 24] = blake3(d[off:off + 16] + d[off + 24:off + 24 + min(stated, PAYLOAD_MAX + 1)], 8)
        note += ", retagged"
    return bytes(d), note


def payload(rng, s):
    """Payload bytes changed and the frame's tag recomputed: the damage reaches the codec, the
    typed decoder or the index parser."""
    op = rng.choice(("flip", "flip", "flip", "random-range", "zero-range", "random-all", "copy",
                     "head", "tail", "blob-head", "blob-head", "shrink", "grow"))
    if op in ("shrink", "grow"):
        a = s.archive()
        if not a.frames:
            raise Skip
        f = rng.choice(a.frames)
        if op == "grow":
            f.payload += rng.randbytes(rng.randint(1, 64))
        elif len(f.payload) > 1:
            f.payload = f.payload[:rng.randrange(1, len(f.payload))]
        else:
            raise Skip
        f.retag()
        return a.build(dict_log2=coding(rng)), op

    d = bytearray(s.data)
    if op == "blob-head":  # the first bytes of a typed blob: its version, codec and length fields
        if not s.blobs:
            raise Skip
        off, plen, at = rng.choice(s.blobs)
        for _ in range(rng.choice((1, 1, 2, 3))):
            i = at + rng.randrange(min(24, plen - at))
            d[off + 24 + i] = rng.choice((d[off + 24 + i] ^ bit(rng), 0xFF, 0x80, 0, rng.randrange(256)))
    else:
        off, plen = rng.choice(s.frames)
        p = off + 24
        if op == "flip":
            for _ in range(rng.choice((1, 1, 2, 4))):
                d[p + rng.randrange(plen)] ^= bit(rng)
        elif op in ("random-range", "zero-range"):
            i = rng.randrange(plen)
            n = min(rng.randint(1, 32), plen - i)
            d[p + i:p + i + n] = rng.randbytes(n) if op == "random-range" else bytes(n)
        elif op == "random-all":
            d[p:p + plen] = rng.randbytes(plen)
        elif op == "copy":
            other, other_len = rng.choice(s.frames)
            n = min(plen, other_len)
            d[p:p + n] = s.data[other + 24:other + 24 + n]
        elif op == "head":
            d[p + rng.randrange(min(16, plen))] = rng.randrange(256)
        else:
            d[p + plen - 1 - rng.randrange(min(16, plen))] = rng.randrange(256)
    d[off + 16:off + 24] = blake3(d[off:off + 16] + d[off + 24:off + 24 + plen], 8)
    return bytes(d), op


def reorder(rng, s):
    a = s.archive()
    fr = a.frames
    op = rng.choice(("swap", "shuffle", "reverse", "move-end", "duplicate", "drop", "skippable",
                     "skippable", "unknown-type", "swap-seq"))
    if op in ("swap", "shuffle", "reverse", "move-end", "swap-seq") and len(fr) < 2:
        op = "skippable"
    if op in ("duplicate", "drop") and not fr:
        op = "skippable"
    if op == "swap":
        i, j = rng.sample(range(len(fr)), 2)
        fr[i], fr[j] = fr[j], fr[i]
    elif op == "shuffle":
        rng.shuffle(fr)
    elif op == "reverse":
        fr.reverse()
    elif op == "move-end":
        fr.append(fr.pop(rng.randrange(len(fr) - 1)))
    elif op == "duplicate":
        fr.insert(rng.randrange(len(fr) + 1), rng.choice(fr))
    elif op == "drop":
        fr.pop(rng.randrange(len(fr)))
    elif op == "swap-seq":
        by_chunk = {}
        for f in fr:
            by_chunk.setdefault(f.chunk_id, []).append(f)
        groups = [g for g in by_chunk.values() if len(g) > 1]
        if not groups:
            raise Skip
        x, y = rng.sample(rng.choice(groups), 2)
        x.seq, y.seq = y.seq, x.seq
        x.retag()
        y.retag()
    else:  # a frame of a type readers skip (0x80..0xFF), or of a type they must refuse
        kind = rng.randint(0x80, 0xFF) if op == "skippable" else rng.choice((0, 3, 0x40, 0x7F))
        fr.insert(rng.randrange(len(fr) + 1),
                  Frame(kind, rng.getrandbits(8), rng.getrandbits(16), rng.getrandbits(32),
                        rng.getrandbits(32), rng.randbytes(rng.choice((1, 1, 100, 5000)))))
    fix = rng.random() < 0.7
    return (a.build(fix_first_frame=fix, dict_log2=coding(rng)),
            op + ("" if fix else ", stale first_frame"))


def _extents(ix):
    return [(c, x) for c in ix.chunks for x in c["extents"]]


def ilen(rng, s):
    """A length, count or offset field of the index raised."""
    a = s.archive()
    ix = a.index
    fields = ["entry_count", "chunk_count", "section"]
    files = [e for e in ix.entries if e["kind"] == 0]
    typed = [x for _, x in _extents(ix) if x["transform"] >= 16]
    if files:
        fields.append("size")
    if ix.chunks:
        fields += ["dec_len", "first_frame", "extent_count", "raw_len", "raw_off", "grow-all"]
    if typed:
        fields.append("enc_len")
    field = rng.choice(fields)
    raw = None
    if field == "entry_count":
        ix.entry_count = raised(rng, len(ix.entries))
    elif field == "chunk_count":
        ix.chunk_count = raised(rng, len(ix.chunks))
    elif field == "size":
        e = rng.choice(files)
        e["size"] = raised(rng, e["size"])
    elif field in ("dec_len", "first_frame"):
        c = rng.choice(ix.chunks)
        c[field] = raised(rng, c[field])
    elif field == "extent_count":
        c = rng.choice(ix.chunks)
        c["extent_count"] = raised(rng, len(c["extents"]))
    elif field in ("raw_len", "raw_off"):
        x = rng.choice(_extents(ix))[1]
        x[field] = raised(rng, x[field])
        if field == "raw_len" and x["transform"] < 16:
            x["enc_len"] = x[field]
    elif field == "enc_len":
        x = rng.choice(typed)
        x[field] = raised(rng, x[field])
    elif field == "grow-all":  # extent, chunk and file agree on more bytes than the stream holds
        c, x = rng.choice(_extents(ix))
        k = rng.choice((1, 1000, 1 << 20, 1 << 26))
        x["raw_len"] += k
        x["enc_len"] += k
        c["dec_len"] += k
        if x["entry"] is not None and x["entry"] < len(ix.entries):
            ix.entries[x["entry"]]["size"] += k
    else:  # a section whose stated length is larger than its body
        sections = purrfmt.split_sections(ix.encode())
        which = rng.randrange(len(sections))
        out = bytearray()
        for i, (tag, body) in enumerate(sections):
            out.append(tag)
            purrfmt.put_varint(out, raised(rng, len(body)) if i == which else len(body))
            out += body
        raw = bytes(out)
    return (a.build(raw_index=raw, fix_first_frame=field != "first_frame", dict_log2=coding(rng)),
            field)


def imem(rng, s):
    """A memory field raised (or lowered), alone or with the index totals made to agree."""
    a = s.archive()
    ix = a.index
    fields = ["max_unit", "max_open"]
    typed = [x for _, x in _extents(ix) if x["transform"] >= 16]
    codecs = {c["codec"] for c in ix.chunks}
    fields += ["mem_kib"] * 3 if typed else []
    fields += ["window_log"] if 1 in codecs else []
    fields += ["dict_size"] if 2 in codecs else []
    fields += ["mem_size", "order"] if 3 in codecs else []
    fields += ["all"] if ix.chunks else []
    field = rng.choice(fields)
    agree = rng.random() < 0.6
    if field == "max_unit":
        ix.max_unit = raised(rng, ix.max_unit, U32)
        if agree:
            ix.max_open = max(ix.max_open, ix.max_unit)
        agree = False
    elif field == "max_open":
        ix.max_open = rng.choice((raised(rng, ix.max_open, U32), U32, ix.max_open - 1, 0))
        agree = False
    elif field == "mem_kib":
        x = rng.choice(typed)
        x[field] = rng.choice((raised(rng, x[field], U32), MEM_KIB_MAX, MEM_KIB_MAX + 1, U32,
                               x[field] // 2, 1, 0))
    elif field == "window_log":
        c = rng.choice([c for c in ix.chunks if c["codec"] == 1])
        c[field] = rng.choice((c[field] + 1, 27, 28, 31, 64, 255, 10, 9, 0))
    elif field == "dict_size":
        c = rng.choice([c for c in ix.chunks if c["codec"] == 2])
        c[field] = rng.choice((c[field] * 2, 1 << 26, (1 << 26) + 1, U32, 4096, 4095, 0))
    elif field == "mem_size":
        c = rng.choice([c for c in ix.chunks if c["codec"] == 3])
        c[field] = rng.choice((c[field] * 2, 1 << 26, (1 << 26) + 1, U32, 1 << 20, (1 << 20) - 1))
    elif field == "order":
        c = rng.choice([c for c in ix.chunks if c["codec"] == 3])
        c[field] = rng.choice((1, 2, 32, 33, 255, c[field] + 1))
    else:  # everything the format allows at its largest, and the totals agree
        for c in ix.chunks:
            c["window_log"], c["dict_size"] = 27, 1 << 26
        for x in typed:
            x["mem_kib"] = MEM_KIB_MAX
        ix.max_open = rng.choice((ix.max_open, U32))
        agree = True
    if agree:
        ix.fix_memory()
    return a.build(dict_log2=coding(rng)), field + (", totals agree" if agree else "")


def discard(rng, s):
    """Forged discard extents (3.4): entries turned into discards, discards added, a discard
    turned back into a file's bytes."""
    a = s.archive()
    ix = a.index
    if not ix.chunks:
        raise Skip
    c = rng.choice(ix.chunks)
    real = [x for x in c["extents"] if x["entry"] is not None]
    gone = [x for x in c["extents"] if x["entry"] is None]
    op = rng.choice(("convert", "convert-fit", "convert-fit", "append", "prepend", "malformed",
                     "revive"))
    if op == "revive" and not gone:
        op = "convert"
    if op in ("convert", "convert-fit") and not real:
        op = "append"
    if op == "revive":
        x = rng.choice(gone)
        files = [i for i, e in enumerate(ix.entries) if e["kind"] == 0]
        x["entry"] = rng.choice(files) if files else 0
        x["hash"] = rng.randbytes(16)
    elif op in ("convert", "convert-fit"):
        x = rng.choice(real)
        i = x["entry"]
        x["entry"], x["hash"] = None, bytes(16)
        if op == "convert-fit":
            # When the extent was the file's last, the file (and its duplicates) is cut to match:
            # a valid archive whose file lost its tail.
            e = ix.entries[i]
            if x["raw_off"] + x["raw_len"] == e["size"]:
                for other in ix.entries:
                    if other is e or (other["flags"] & 4 and other["dup_of"] == i):
                        other["size"] = x["raw_off"]
            x["raw_off"] = 0
    elif op in ("append", "prepend"):
        n = rng.choice((1, 100, 65536, c["dec_len"]))
        x = {"entry": None, "raw_off": 0, "raw_len": n, "enc_len": n, "mem_kib": 0,
             "transform": rng.choice((0, 0, 1, 2, 3)), "t_param": rng.randrange(256),
             "hash": bytes(16)}
        c["extents"].insert(0 if op == "prepend" else len(c["extents"]), x)
        if rng.random() < 0.7:
            c["dec_len"] += n
    else:  # a discard extent that breaks one rule of 3.7
        x = {"entry": None, "raw_off": 0, "raw_len": 100, "enc_len": 100, "mem_kib": 0,
             "transform": 0, "t_param": 0, "hash": bytes(16)}
        rule = rng.choice(("raw_off", "typed", "empty", "huge"))
        if rule == "raw_off":
            x["raw_off"] = rng.choice((1, 100, U64))
        elif rule == "typed":
            x.update(transform=rng.choice((16, 17, 18, 19)), enc_len=99, mem_kib=1024)
        elif rule == "empty":
            x["raw_len"] = x["enc_len"] = 0
        else:
            x["raw_len"] = x["enc_len"] = rng.choice(((1 << 26) + 1, 1 << 40, U64))
        c["extents"].append(x)
        c["dec_len"] = (c["dec_len"] + x["enc_len"]) & U64
        op += " " + rule
    if rng.random() < 0.5:
        ix.fix_memory()
    return a.build(dict_log2=coding(rng)), op


def ifield(rng, s):
    """One field of the index changed, the index hashed again."""
    a = s.archive()
    ix = a.index
    ops = ["writer", "profile"]
    if ix.entries:
        ops += ["kind", "flags", "parent", "name", "name", "size", "mtime", "attrs", "dup_of",
                "swap-entries", "drop-entry", "copy-entry"]
    if ix.chunks:
        ops += ["codec", "transform", "transform", "t_param", "extent-entry", "raw_off", "hash",
                "swap-chunks", "drop-chunk", "drop-extent", "copy-extent", "swap-extents"]
    op = rng.choice(ops)
    n = len(ix.entries)
    if ix.entries:
        i = rng.randrange(n)
        e = ix.entries[i]
    if ix.chunks:
        c, x = rng.choice(_extents(ix))
    if op == "writer":
        ix.writer[rng.randrange(3)] = rng.choice((0, 99, U32, 1 << 32))
    elif op == "profile":  # informational
        ix.profile = rng.choice((0, 1, 2, 255))
    elif op == "kind":
        e["kind"] = rng.choice((1 - e["kind"], 1 - e["kind"], 2, 255))
    elif op == "flags":
        e["flags"] ^= bit(rng)
    elif op == "parent":
        e["parent"] = rng.choice((0, i + 1, i + 2, n + 1, rng.randint(1, n), 1 << 32, (1 << 32) + 1))
    elif op == "name":
        e["name"] = rng.choice(NAMES + (rng.choice(ix.entries)["name"],))
    elif op == "size":
        e["size"] = rng.choice((0, e["size"] - 1, e["size"] + 1))
    elif op == "mtime":
        e["flags"] |= 1
        e["mtime"] = rng.choice((0, 1, 132_223_104_000_000_000, 1 << 63, U64))
    elif op == "attrs":
        e["flags"] |= 2
        e["attrs"] = rng.choice((0, 1, 2, 4, 7, 8, 0x80, 0xFF))
    elif op == "dup_of":
        e["flags"] |= 4
        e["dup_of"] = rng.choice((0, i, i + 1, rng.randrange(n), 1 << 32))
    elif op == "swap-entries":
        j = rng.randrange(n)
        ix.entries[i], ix.entries[j] = ix.entries[j], e
    elif op == "drop-entry":
        ix.entries.pop(rng.choice((i, n - 1)))
    elif op == "copy-entry":
        ix.entries.append(dict(e, name=e["name"] + b" copy"))
    elif op == "codec":
        c.update(codec=rng.choice((0, 1, 2, 3, 4, 255)), window_log=21, dict_size=1 << 22, order=6,
                 mem_size=1 << 24)
    elif op == "transform":
        t = rng.choice((0, 1, 2, 3, 4, 15, 16, 17, 18, 19, 20, 126, 255))
        x["transform"] = t
        if rng.random() < 0.5:  # with the feature bit the transform asks for
            a.trailer["features"] |= {16: 1, 17: 2, 18: 4, 19: 8, 126: 1 << 31}.get(t, 0)
    elif op == "t_param":
        x.update(transform=3, t_param=rng.randrange(256))
    elif op == "extent-entry":
        x["entry"] = rng.choice((rng.randrange(n + 1), n - 1, n + 1, 1 << 32))
    elif op == "raw_off":
        x["raw_off"] = rng.choice((0, x["raw_off"] - 1, x["raw_off"] + 1))
    elif op == "hash":
        h = bytearray(x["hash"])
        h[rng.randrange(16)] ^= bit(rng)
        x["hash"] = bytes(h)
    elif op == "swap-chunks":
        j = rng.randrange(len(ix.chunks))
        k = rng.randrange(len(ix.chunks))
        ix.chunks[j], ix.chunks[k] = ix.chunks[k], ix.chunks[j]
    elif op == "drop-chunk":
        ix.chunks.remove(c)
    elif op == "drop-extent":
        c["extents"].remove(x)
    elif op == "copy-extent":
        c["extents"].append(dict(x))
    else:
        rng.shuffle(c["extents"])
    if rng.random() < 0.5:
        ix.fix_memory()
    return a.build(fix_first_frame=op not in ("swap-chunks", "drop-chunk"), dict_log2=coding(rng)), op


def iraw(rng, s):
    """The raw index bytes damaged or restructured, then hashed and framed again."""
    a = s.archive()
    raw = bytearray(a.index.encode())
    op = rng.choice(("flip", "flip", "flip", "random-range", "delete", "insert", "truncate",
                     "append", "optional-section", "optional-first", "required-section",
                     "reorder-sections", "repeat-section", "long-varint", "empty", "zeros"))
    over = {}
    if op == "flip":
        for _ in range(rng.choice((1, 1, 2, 4))):
            raw[rng.randrange(len(raw))] ^= bit(rng)
    elif op == "random-range":
        i = rng.randrange(len(raw))
        raw[i:i + rng.randint(1, 8)] = rng.randbytes(rng.randint(1, 8))
    elif op == "delete":
        i = rng.randrange(len(raw))
        del raw[i:i + rng.randint(1, 8)]
    elif op == "insert":
        i = rng.randrange(len(raw) + 1)
        raw[i:i] = rng.randbytes(rng.randint(1, 8))
    elif op == "truncate":
        del raw[rng.randrange(len(raw)):]
    elif op == "append":
        raw += rng.randbytes(rng.randint(1, 40))
    elif op == "empty":
        raw.clear()
    elif op == "zeros":  # a long run of zeros where the index should be; the hash is not computed
        raw = bytes(rng.choice((1 << 16, 1 << 20, 1 << 20, 1 << 24, 1 << 26, (1 << 28) + 1)))
        over = {"index_hash": bytes(16)}
        if rng.random() < 0.5:
            over["index_raw_len"] = rng.choice((len(a.index.encode()), 1 << 20, 1 << 28))
        return a.build(raw_index=raw, dict_log2=20, trailer=over), f"{op} {len(raw)}"
    else:
        sections = purrfmt.split_sections(raw)
        junk = rng.randbytes(rng.randint(0, 300))
        if op == "optional-section":  # readers skip a section whose tag has bit 7 set
            sections.append((rng.randint(0x80, 0xFF), junk))
        elif op == "optional-first":
            sections.insert(0, (rng.randint(0x80, 0xFF), junk))
        elif op == "required-section":
            sections.append((rng.randint(4, 0x7F), junk))
        elif op == "reorder-sections":
            i, j = rng.sample(range(len(sections)), 2)
            sections[i], sections[j] = sections[j], sections[i]
        elif op == "repeat-section":
            sections.append(rng.choice(sections))
        raw = bytearray(purrfmt.join_sections(sections))
        if op == "long-varint":  # a length written with one byte more than it needs
            which = rng.randrange(len(sections))
            raw.clear()
            for i, (tag, body) in enumerate(sections):
                length = bytearray()
                purrfmt.put_varint(length, len(body))
                if i == which:
                    length[-1] |= 0x80
                    length.append(0)
                raw += bytes((tag,)) + length + body
    return a.build(raw_index=bytes(raw), dict_log2=coding(rng), trailer=over), op


# (name, function, weight)
CLASSES = (("bitflip", bitflip, 12), ("byteedit", byteedit, 6), ("truncate", truncate, 8),
           ("trailer", trailer, 7), ("features", features, 5), ("header", header, 3),
           ("frame", frame, 9), ("payload", payload, 14), ("reorder", reorder, 8),
           ("index-length", ilen, 8), ("index-memory", imem, 7), ("discard", discard, 6),
           ("index-field", ifield, 9), ("index-raw", iraw, 8))


def mutate(rng, seed):
    """(class name, mutant bytes, note). Classes with nothing to do in this seed are passed over."""
    while True:
        name, fn, _ = rng.choices(CLASSES, weights=[w for _, _, w in CLASSES])[0]
        try:
            data, note = fn(rng, seed)
        except Skip:
            continue
        return name, data, note
