"""The .purr container as the fuzzer needs it (docs/plan/CONTRACTS.md section 3): read an archive
into header, frames, index and trailer, change any of it, and write it back with the tags, hashes
and offsets recomputed, so a mutation reaches the code behind the integrity checks."""
import lzma
import struct

from b3 import blake3

MAGIC = b"\x89PURR\r\n\x1a"
END_MAGIC = b"PURREND\x1a"
DATA, INDEX = 1, 2
LAST = 1
INDEX_CHUNK = 0xFFFFFFFF
PAYLOAD_MAX = 1 << 20
U64 = (1 << 64) - 1
TRAILER = struct.Struct("<QQQ16sIBBH")  # the 48 tagged bytes


def put_varint(out, n):
    n &= U64
    while n >= 0x80:
        out.append(n & 0x7F | 0x80)
        n >>= 7
    out.append(n)


def get_varint(buf, pos):
    value = shift = 0
    while True:
        b = buf[pos]
        pos += 1
        value |= (b & 0x7F) << shift
        if b < 0x80:
            return value, pos
        shift += 7
        if shift > 63:
            raise ValueError("varint too long")


def lzma2_filters(dict_log2):
    return [{"id": lzma.FILTER_LZMA2, "dict_size": 1 << dict_log2}]


class Frame:
    def __init__(self, kind, flags, reserved, chunk_id, seq, payload, tag=None):
        self.kind, self.flags, self.reserved = kind, flags, reserved
        self.chunk_id, self.seq, self.payload = chunk_id, seq, payload
        self.tag = tag
        if tag is None:
            self.retag()

    def head(self):
        return struct.pack("<BBHIII", self.kind, self.flags, self.reserved, self.chunk_id,
                           self.seq, len(self.payload))

    def retag(self):
        self.tag = blake3(self.head() + self.payload, 8)

    def encode(self):
        return self.head() + self.tag + self.payload


def trailer_fields(data):
    """The trailer of the file `data` as a dict."""
    names = ("index_offset", "index_raw_len", "archive_len", "index_hash", "features",
             "index_codec", "index_dict_log2", "reserved")
    return dict(zip(names, TRAILER.unpack(data[-64:-16])))


def trailer_bytes(t):
    """64 trailer bytes with a valid tag."""
    head = TRAILER.pack(t["index_offset"] & U64, t["index_raw_len"] & U64, t["archive_len"] & U64,
                        t["index_hash"], t["features"] & 0xFFFFFFFF, t["index_codec"] & 0xFF,
                        t["index_dict_log2"] & 0xFF, t["reserved"] & 0xFFFF)
    return head + blake3(head, 8) + END_MAGIC


def frame_offsets(data):
    """(offset, payload_len) of every frame of an untouched archive, INDEX frames included."""
    t = trailer_fields(data)
    base = len(data) - t["archive_len"]
    pos = base + struct.unpack_from("<H", data, base + 10)[0]
    out = []
    while pos < len(data) - 64:
        plen = struct.unpack_from("<I", data, pos + 12)[0]
        out.append((pos, plen))
        pos += 24 + plen
    return out


def read_index(data):
    """The index as a reader finds it: the INDEX frames from the trailer's `index_offset` up to
    the trailer. Unlike `Archive` it does not walk the frames before the index, so it also reads
    an archive whose bytes between the header and the index are not a plain run of frames."""
    t = trailer_fields(data)
    base = len(data) - t["archive_len"]
    pos, end = base + t["index_offset"], len(data) - 64
    if base < 0 or pos < base:
        raise ValueError("trailer offsets")
    coded = bytearray()
    while pos < end:
        plen = struct.unpack_from("<I", data, pos + 12)[0]
        if data[pos] != INDEX or pos + 24 + plen > end:
            raise ValueError("index frames")
        coded += data[pos + 24:pos + 24 + plen]
        pos += 24 + plen
    if t["index_codec"] == 0:
        return Index(bytes(coded))
    return Index(lzma.decompress(bytes(coded), lzma.FORMAT_RAW,
                                 filters=lzma2_filters(t["index_dict_log2"])))


class Index:
    """The raw index of section 3.4 as plain lists and dicts. Fields keep whatever value a
    mutation gives them; `encode` writes them as they are."""

    def __init__(self, raw):
        self.optional = []  # (tag, body) of sections this reader may skip
        self.entry_count = self.chunk_count = None  # None: the real count
        for tag, body in split_sections(raw):
            if tag == 1:
                self._archive(body)
            elif tag == 2:
                self._entries(body)
            elif tag == 3:
                self._chunks(body)
            elif tag & 0x80:
                self.optional.append((tag, body))
            else:
                raise ValueError("unknown section")

    def _archive(self, b):
        pos = 0
        self.writer = [0, 0, 0]
        for i in range(3):
            self.writer[i], pos = get_varint(b, pos)
        self.profile = b[pos]
        self.max_unit, pos = get_varint(b, pos + 1)
        self.max_open, pos = get_varint(b, pos)
        self._entry_count, pos = get_varint(b, pos)
        self._chunk_count, pos = get_varint(b, pos)

    def _entries(self, b):
        pos = 0
        self.entries = []
        for _ in range(self._entry_count):
            e = {"kind": b[pos], "flags": b[pos + 1], "size": 0, "mtime": 0, "attrs": 0, "dup_of": 0}
            e["parent"], pos = get_varint(b, pos + 2)
            n, pos = get_varint(b, pos)
            e["name"] = bytes(b[pos:pos + n])
            pos += n
            if e["kind"] == 0:
                e["size"], pos = get_varint(b, pos)
            if e["flags"] & 1:
                e["mtime"], pos = get_varint(b, pos)
            if e["flags"] & 2:
                e["attrs"] = b[pos]
                pos += 1
            if e["flags"] & 4:
                e["dup_of"], pos = get_varint(b, pos)
            self.entries.append(e)
        if pos != len(b):
            raise ValueError("ENTRIES length")

    def _chunks(self, b):
        pos = 0
        self.chunks = []
        for _ in range(self._chunk_count):
            c = {"codec": b[pos], "window_log": 0, "dict_size": 0, "order": 0, "mem_size": 0,
                 "extent_count": None}
            pos += 1
            if c["codec"] == 1:
                c["window_log"] = b[pos]
                pos += 1
            elif c["codec"] == 2:
                c["dict_size"] = struct.unpack_from("<I", b, pos)[0]
                pos += 4
            elif c["codec"] == 3:
                c["order"], c["mem_size"] = struct.unpack_from("<BI", b, pos)
                pos += 5
            c["dec_len"], pos = get_varint(b, pos)
            c["first_frame"], pos = get_varint(b, pos)
            count, pos = get_varint(b, pos)
            c["extents"] = []
            for _ in range(count):
                x = {"t_param": 0, "mem_kib": 0, "hash": bytes(16)}
                entry, pos = get_varint(b, pos)
                x["entry"] = None if entry == self._entry_count else entry  # None: discard
                x["raw_off"], pos = get_varint(b, pos)
                x["raw_len"], pos = get_varint(b, pos)
                x["transform"] = b[pos]
                pos += 1
                if x["transform"] == 3:
                    x["t_param"] = b[pos]
                    pos += 1
                x["enc_len"] = x["raw_len"]
                if x["transform"] >= 16:
                    x["enc_len"], pos = get_varint(b, pos)
                    x["mem_kib"], pos = get_varint(b, pos)
                if x["entry"] is not None:
                    x["hash"] = bytes(b[pos:pos + 16])
                    pos += 16
                c["extents"].append(x)
            self.chunks.append(c)
        if pos != len(b):
            raise ValueError("CHUNKS length")

    def encode(self):
        entry_count = len(self.entries) if self.entry_count is None else self.entry_count
        chunk_count = len(self.chunks) if self.chunk_count is None else self.chunk_count
        a = bytearray()
        for v in self.writer:
            put_varint(a, v)
        a.append(self.profile & 0xFF)
        for v in (self.max_unit, self.max_open, entry_count, chunk_count):
            put_varint(a, v)

        e_body = bytearray()
        for e in self.entries:
            e_body += bytes((e["kind"] & 0xFF, e["flags"] & 0xFF))
            put_varint(e_body, e["parent"])
            put_varint(e_body, len(e["name"]))
            e_body += e["name"]
            if e["kind"] == 0:
                put_varint(e_body, e["size"])
            if e["flags"] & 1:
                put_varint(e_body, e["mtime"])
            if e["flags"] & 2:
                e_body.append(e["attrs"] & 0xFF)
            if e["flags"] & 4:
                put_varint(e_body, e["dup_of"])

        c_body = bytearray()
        for c in self.chunks:
            c_body.append(c["codec"] & 0xFF)
            if c["codec"] == 1:
                c_body.append(c["window_log"] & 0xFF)
            elif c["codec"] == 2:
                c_body += struct.pack("<I", c["dict_size"] & 0xFFFFFFFF)
            elif c["codec"] == 3:
                c_body += struct.pack("<BI", c["order"] & 0xFF, c["mem_size"] & 0xFFFFFFFF)
            put_varint(c_body, c["dec_len"])
            put_varint(c_body, c["first_frame"])
            put_varint(c_body, len(c["extents"]) if c["extent_count"] is None else c["extent_count"])
            for x in c["extents"]:
                put_varint(c_body, entry_count if x["entry"] is None else x["entry"])
                put_varint(c_body, x["raw_off"])
                put_varint(c_body, x["raw_len"])
                c_body.append(x["transform"] & 0xFF)
                if x["transform"] == 3:
                    c_body.append(x["t_param"] & 0xFF)
                if x["transform"] >= 16:
                    put_varint(c_body, x["enc_len"])
                    put_varint(c_body, x["mem_kib"])
                if x["entry"] is not None:
                    c_body += x["hash"]

        return join_sections([(1, a), (2, e_body), (3, c_body)] + self.optional)

    def fix_memory(self):
        """Makes the two memory fields consistent with the chunks again (3.7 rule 9)."""
        self.max_unit = max((chunk_mem(c) for c in self.chunks), default=0)
        self.max_open = max(self.max_open, self.max_unit)

    def path(self, i):
        """Name components of entry i from the root, or None when the parent chain is broken."""
        parts = []
        for _ in range(len(self.entries) + 1):
            e = self.entries[i]
            parts.append(e["name"])
            if e["parent"] == 0:
                return tuple(reversed(parts))
            i = e["parent"] - 1
            if not 0 <= i < len(self.entries):
                return None
        return None


def split_sections(raw):
    """[(tag, body)] of a raw index."""
    out, pos = [], 0
    while pos < len(raw):
        tag = raw[pos]
        length, pos = get_varint(raw, pos + 1)
        if length > len(raw) - pos:
            raise ValueError("section runs past the end")
        out.append((tag, bytes(raw[pos:pos + length])))
        pos += length
    return out


def join_sections(sections):
    out = bytearray()
    for tag, body in sections:
        out.append(tag)
        put_varint(out, len(body))
        out += body
    return bytes(out)


def chunk_mem(c):
    """M(chunk) of section 3.9 in KiB."""
    codec = {1: (1 << min(c["window_log"], 63)) // 1024 + 1024,
             2: c["dict_size"] // 1024 + 1024,
             3: c["mem_size"] // 1024 + 1024}.get(c["codec"], 0)
    typed = max((x["mem_kib"] for x in c["extents"] if x["transform"] >= 16), default=0)
    return min(2048 + codec + typed, 0xFFFFFFFF)


class Archive:
    def __init__(self, data):
        if len(data) < 80 or data[-8:] != END_MAGIC:
            raise ValueError("no trailer")
        self.trailer = trailer_fields(data)
        base = len(data) - self.trailer["archive_len"]
        if base < 0:
            raise ValueError("archive_len")
        self.prefix = bytes(data[:base])
        a = memoryview(data)[base:]
        header_len = struct.unpack_from("<H", a, 10)[0]
        self.header = bytearray(a[:header_len])
        self.frames = []  # DATA frames and frames a reader skips, in file order
        coded = bytearray()
        pos = header_len
        while pos < len(a) - 64:
            kind, flags, reserved, chunk_id, seq, plen = struct.unpack_from("<BBHIII", a, pos)
            payload = bytes(a[pos + 24:pos + 24 + plen])
            if len(payload) != plen:
                raise ValueError("frame runs past the end")
            if kind == INDEX:
                coded += payload
            else:
                self.frames.append(Frame(kind, flags, reserved, chunk_id, seq, payload,
                                         bytes(a[pos + 16:pos + 24])))
            pos += 24 + plen
        if self.trailer["index_codec"] == 0:
            raw = bytes(coded)
        else:
            raw = lzma.decompress(bytes(coded), lzma.FORMAT_RAW,
                                  filters=lzma2_filters(self.trailer["index_dict_log2"]))
        self.index = Index(raw)

    def build(self, raw_index=None, fix_first_frame=True, dict_log2=0, trailer=None):
        """The archive's bytes. Frames keep the tag they carry; the index frames, the index hash,
        the offsets and the trailer tag are computed. `raw_index` replaces the encoded index,
        `dict_log2` > 0 writes the index as LZMA2, `trailer` overrides trailer fields."""
        out = bytearray(self.header)
        first = {}
        for f in self.frames:
            if f.kind == DATA and (f.seq == 0 or f.chunk_id not in first):
                first[f.chunk_id] = len(out)
            out += f.encode()
        if fix_first_frame:
            for i, c in enumerate(self.index.chunks):
                c["first_frame"] = first.get(i, c["first_frame"])
        raw = self.index.encode() if raw_index is None else raw_index
        coded = raw
        if dict_log2:
            coded = lzma.compress(raw, lzma.FORMAT_RAW, filters=lzma2_filters(min(dict_log2, 30)))
        trailer = trailer or {}
        t = dict(self.trailer, index_offset=len(out), index_raw_len=len(raw),
                 index_codec=2 if dict_log2 else 0, index_dict_log2=dict_log2)
        if "index_hash" not in trailer:
            t["index_hash"] = blake3(raw, 16)
        pieces = [coded[i:i + PAYLOAD_MAX] for i in range(0, len(coded), PAYLOAD_MAX)] or [b""]
        for seq, piece in enumerate(pieces):
            last = LAST if seq == len(pieces) - 1 else 0
            out += Frame(INDEX, last, 0, INDEX_CHUNK, seq, piece).encode()
        t["archive_len"] = len(out) + 64
        t.update(trailer)
        return self.prefix + bytes(out) + trailer_bytes(t)
