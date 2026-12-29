# The `.purr` archive format, version 1.0

This is the complete description of the files Compurr writes. A reader built from it alone can list and extract any version 1 archive. Archives in `testdata/golden/v1` are reference files; every later Compurr version extracts them bit for bit.

All integers are little-endian unless marked `BE`. A `varint` is unsigned LEB128 of at most 10 bytes; a decoder rejects a non-minimal encoding and a 10th byte greater than 1 (it would overflow 64 bits). `BLAKE3` is the standard 32-byte BLAKE3 hash; "first N bytes of BLAKE3" means its prefix. An archive is written strictly front to back, with no seeks.

## Reserved fields

Writers write 0 into every reserved field and bit. Readers ignore reserved bytes and unknown flag bits in the header, in frame headers and in the trailer, so a later minor version can use them for hints. Readers reject an unknown bit in an entry's `flags` or `attrs`, and any unknown codec, transform or non-skippable index section. A later version that needs one of those sets a new feature bit, and the feature check runs before the index is parsed, so an older reader reports "made by a newer version" and not "damaged".

## Layout

```
[prefix]   optional bytes that are not part of the archive (reserved for a self-extractor; v1 writers write none)
header     16 bytes + note
frames     DATA frames; frames of different chunks interleave freely
frames     INDEX frames, contiguous, running up to the trailer
trailer    64 bytes, the last 64 bytes of the file
```

`base = file_length - trailer.archive_len`. Every offset stored in the file is relative to `base`. A reader finds the trailer first, computes `base`, then checks the header at `base`.

## Header

| Offset | Size | Field | Value |
|---|---|---|---|
| 0 | 8 | magic | `89 50 55 52 52 0D 0A 1A` (`\x89PURR\r\n\x1a`) |
| 8 | 1 | major | 1. A reader refuses a larger value |
| 9 | 1 | minor | 0. A reader accepts any value |
| 10 | 2 | header_len | 16 + note length, 16..=4096. The first frame starts at `base + header_len` |
| 12 | 4 | reserved | 0 |
| 16 | header_len - 16 | note | Never parsed. Version 1 writers write exactly `Compurr archive. Open it with Compurr.\n` (39 bytes, so `header_len` is 55) |

## Frames

A frame is a 24-byte header followed by its payload.

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 1 | type | `0x01` DATA, `0x02` INDEX. An unknown type in `0x80..=0xFF` is skippable: its `payload_len` obeys the same bound, its tag is checked like any other, and it is then passed over. Any other unknown type is an error |
| 1 | 1 | flags | bit 0 `LAST`: the final frame of its chunk (or of the index). Other bits 0 |
| 2 | 2 | reserved | 0 |
| 4 | 4 | chunk_id | Index into the chunk table; `0xFFFFFFFF` for INDEX frames. A DATA frame whose `chunk_id` is not in the chunk table is an error. Skippable frames carry any value |
| 8 | 4 | seq | 0, 1, 2, ... within the chunk. A gap or a repeat is an error |
| 12 | 4 | payload_len | 1..=1,048,576 |
| 16 | 8 | tag | First 8 bytes of `BLAKE3(header bytes 0..16 ‖ payload)` |
| 24 | payload_len | payload | Codec output bytes |

A **chunk** is one independent codec run: the payloads of its frames in `seq` order form one complete codec stream that decodes with no outside state. A reader checks `tag` before any payload byte reaches a decoder. A chunk is **open** from its `seq` 0 frame to its `LAST` frame. Every frame of a chunk lies at or after the chunk's `first_frame`.

## Trailer

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | `index_offset`: offset of the first INDEX frame header |
| 8 | 8 | `index_raw_len`: length of the index after decoding, at most 2^28. A reader grows its buffer only as decoded bytes arrive (never sized from this field) and stops at the first byte beyond it |
| 16 | 8 | `archive_len`: bytes from the first header byte through the last trailer byte |
| 24 | 16 | `index_hash`: first 16 bytes of `BLAKE3(raw index)` |
| 40 | 4 | `required_features`: bit set, see "Feature bits" |
| 44 | 1 | `index_codec`: 0 STORE or 2 LZMA2. Writers use STORE when the raw index is under 256 bytes; readers accept a STORE index of any length |
| 45 | 1 | `index_dict_log2`: 12..=24 for LZMA2, 0 for STORE |
| 46 | 2 | reserved, 0 |
| 48 | 8 | `trailer_tag`: first 8 bytes of `BLAKE3(trailer bytes 0..48)` |
| 56 | 8 | end magic `50 55 52 52 45 4E 44 1A` (`PURREND\x1a`) |

The payloads of the INDEX frames, concatenated in `seq` order up to the one flagged `LAST`, are the index coded with `index_codec`. A file without a valid trailer is truncated when its first 8 bytes are the magic, and not an archive otherwise.

The trailer and the index exist once. If either is damaged nothing can be read, not even by salvage. Version 1 has no recovery record; the skippable frame types leave room for one.

## Index

The raw index is a sequence of sections: `tag u8`, `len varint`, `body`. Sections appear in ascending tag order, each at most once. An unknown tag with bit 7 set is skipped; any other unknown tag is an error. Sections `0x01`, `0x02` and `0x03` are required.

### `0x01` ARCHIVE

```
writer_major, writer_minor, writer_patch   varint x3    version of the program that wrote the file
profile                                    u8           0 Fast (Light in 0.1.0), 1 Balanced (informational)
max_unit_mem_kib                           varint       largest chunk decode memory M(chunk) in the file
max_open_mem_kib                           varint       largest sum of M(chunk) over the chunks open at any one frame
entry_count, chunk_count                   varint x2
```

There is no timestamp and no machine data: the same inputs, options and program version give the same index.

### `0x02` ENTRIES

`entry_count` records. A directory comes before its children. Directories may carry `mtime` and `attrs` like files.

```
kind       u8       0 file, 1 directory
flags      u8       bit0 has_mtime, bit1 has_attrs, bit2 is_dup, bit3 name_is_wtf8, bit4 changed_while_read; others 0
parent     varint   0 = archive root, otherwise 1 + index of an earlier directory entry
name_len   varint   1..=765
name       bytes    one path component: UTF-8, or WTF-8 when bit3 is set (Windows names with unpaired surrogates)
size       varint   files only
mtime      varint   if bit0: Windows FILETIME (100 ns units since 1601-01-01 UTC)
attrs      u8       if bit1: bit0 READONLY, bit1 HIDDEN, bit2 SYSTEM; others 0
dup_of     varint   if bit2: index of an earlier, non-dup file entry with identical bytes and equal size
```

A path is a parent pointer plus one component, never a string with separators, so an absolute path or a path that climbs out of the destination cannot be expressed. `changed_while_read` records that the file's size, time or content moved while it was being read; the stored bytes are what was read.

### `0x03` CHUNKS

`chunk_count` records. A chunk's position in this table is its `chunk_id`.

```
codec          u8        0 STORE, 1 ZSTD, 2 LZMA2, 3 PPMD7
codec_params   STORE: none | ZSTD: window_log u8 | LZMA2: dict_size u32 | PPMD7: order u8, mem_size u32
dec_len        varint    bytes the codec stream decodes to; 1..=67,108,864
first_frame    varint    offset of the chunk's seq 0 frame header
extent_count   varint    >= 1
extents        extent_count records:
    entry       varint    file entry index (a non-dup file), or the value entry_count for a discard extent
    raw_off     varint    offset of this extent in the original file; 0 for a discard extent
    raw_len     varint    original bytes covered, >= 1; for a typed extent at most 67,108,864
    transform   u8        see "Transforms"
    t_param     DELTA: distance - 1 as u8 | others: none
    enc_len     varint    only for transforms >= 16: bytes this extent occupies in the decoded chunk stream, 1..raw_len-1
    mem_kib     varint    only for transforms >= 16: decode memory estimate, including the blob and the output; at most 4,194,304
    hash        16 bytes  first 16 bytes of BLAKE3(original bytes raw_off .. raw_off + raw_len); absent in a discard extent
```

Extents lie back to back in the decoded chunk stream, in table order.

A **discard extent** (`entry == entry_count`) marks `raw_len` bytes of the decoded chunk stream that belong to no file. A chunk is streamed and its frames are already on disk when a source file fails halfway through a read; the bytes that file had already fed into the codec cannot be taken back, so they are marked as discarded and the file is left out of the archive. A discard extent uses a byte-filter transform (never a typed one) and carries no hash. Readers decode its bytes and drop them.

## Codecs

| Id | Name | Parameters | Chunk stream |
|---|---|---|---|
| 0 | STORE | none | the bytes |
| 1 | ZSTD | `window_log` 10..=27 | one zstd frame with the content size set, no checksum and no dictionary. The decoder limits its window to `window_log` |
| 2 | LZMA2 | `dict_size` 4,096..=67,108,864 | a raw LZMA2 chunk sequence with its end marker (no xz container), as the `lzma-rust2` crate's `Lzma2Writer` writes it |
| 3 | PPMD7 | `order` 2..=32, `mem_size` 2^20..=2^26 | PPMd7 (variant H) with the 7-Zip range coder, as the `ppmd-rust` crate's `Ppmd7Encoder` writes it with `finish(false)`; there is no end mark, `dec_len` ends the stream |

## Transforms

| Id | Name | Kind | Meaning |
|---|---|---|---|
| 0 | NONE | byte filter | the bytes as they are |
| 1 | BCJ_X86 | byte filter | the x86 branch-call-jump filter of `lzma-rust2`, start position 0 for every extent |
| 2 | BCJ_ARM64 | byte filter | the ARM64 branch filter of `lzma-rust2`, start position 0 for every extent |
| 3 | DELTA | byte filter | byte-wise delta, distance 1..=256 |
| 4..=15 | reserved | byte filters | length-preserving |
| 16 | JPEG_LEPTON | typed | see "JPEG_LEPTON" |
| 17 | DEFLATE_PACK | typed | see "DEFLATE_PACK" |
| 18 | PCM_FLAC | typed | see "PCM_FLAC" |
| 19 | PIXELS | typed | see "PIXELS" |
| 126 | TEST | typed | used only by test builds; never present in an archive a released build writes |

A byte filter is applied to one extent's bytes on their way into the chunk's codec, and undone per extent on the way out; for byte filters `enc_len == raw_len`. A typed extent is a self-contained blob of `enc_len` bytes that decodes to exactly `raw_len` original bytes. Typed extents occur only in STORE chunks.

## Feature bits

| Bit | Name | Set when the archive contains |
|---|---|---|
| 0 | `JPEG_LEPTON` | a transform 16 extent |
| 1 | `DEFLATE_PACK` | a transform 17 extent |
| 2 | `PCM_FLAC` | a transform 18 extent |
| 3 | `PIXELS` | a transform 19 extent |
| 31 | `TEST` | a transform 126 extent |

A reader that does not support a set bit (an unknown bit, or a reader built without that transform) refuses the whole archive as made by a newer version. The check runs on the trailer, right after `trailer_tag` and before the index is decoded or parsed.

## Validation before any data frame is decoded

Failing any rule makes the archive invalid. No allocation is sized from a field before that field has been checked against the bytes actually available.

1. Trailer end magic, `trailer_tag`, `archive_len <= file_length`, `index_offset` inside `[header_len, archive_len - 64)`, `index_raw_len <= 2^28`. Header magic at `base`, `major`, `header_len` range. Then `required_features` against the reader's supported set, before anything below.
2. The INDEX frames decode to exactly `index_raw_len` bytes whose hash equals `index_hash`.
3. Sections in order; the three required sections present; counts match.
4. Entries: `parent` refers to an earlier directory; the name is valid (not empty, not `.` or `..`, no `/`, `\` or NUL, valid UTF-8 or WTF-8 per bit 3); sibling names are unique byte for byte; the full path of an entry (its components from the root down, joined by one separator each) is at most 32,767 UTF-16 code units; `dup_of` refers to an earlier non-dup file of equal size; directories carry no size; no unknown `flags` or `attrs` bit.
5. Chunks: codec parameters in range; `first_frame` inside `[header_len, index_offset)`; `dec_len` equals the sum of the `enc_len` of all its extents, discard extents included.
6. Extents: a discard extent has `raw_off == 0` and a byte-filter transform. Any other extent names a non-dup file and has `raw_off + raw_len <= size`. A typed extent sits in a STORE chunk and has `raw_len <= 67,108,864`, `enc_len < raw_len` and `mem_kib <= 4,194,304`. A byte-filter extent has `enc_len == raw_len`.
7. For every non-dup file with `size > 0`, its extents over all chunks tile `[0, size)` exactly once; discard extents take no part. A file with `size == 0` has no extent.
8. `required_features` equals the union of the feature bits of the transforms present.
9. `max_unit_mem_kib` equals the largest `M(chunk)` (0 for an archive without chunks), and `max_open_mem_kib >= max_unit_mem_kib`.

While reading frames a reader also enforces: `seq` runs 0, 1, 2, ... per chunk; nothing follows a chunk's `LAST` frame; the decoded length of a chunk is exactly `dec_len`; each extent's bytes hash to its `hash`; and, when it decodes in one pass, the sum of `M(chunk)` over the chunks open at once never exceeds `max_open_mem_kib`, so a hostile archive cannot understate its need.

## Decode memory

The decode memory of a chunk, in KiB, is computed from index fields alone, by writer and reader alike:

```
M(chunk) = 2,048                                           stream buffers
         + codec state:  STORE 0 | ZSTD 2^window_log / 1024 + 1,024
                         LZMA2 dict_size / 1024 + 1,024 | PPMD7 mem_size / 1024 + 1,024
         + the largest mem_kib among the chunk's typed extents (0 when it has none)
```

`M(chunk)` assumes the typed extents of one chunk are decoded one after the other: read `enc_len` bytes of the STORE stream into a blob, decode it, hand on the output, free both. That is the least a reader needs. A reader with room to spare may decode several typed extents of a chunk side by side, each counted by its own `mem_kib`, as long as it hands on their outputs in extent order. `mem_kib` already counts the blob and the output.

- `max_unit_mem_kib` is the largest `M(chunk)`. A decoder that takes one chunk at a time needs this much plus its own fixed overhead.
- `max_open_mem_kib` is what a single front-to-back pass needs: the writer tracks which chunks are open as it writes each frame and records the largest sum of their `M`. With one writer thread it equals `max_unit_mem_kib`.
- Writers keep every `M(chunk)` within the memory budget they run under, so an archive never needs more per chunk than the machine that wrote it was allowed. Whatever an archive states, the limits of rule 6 and the PPMd7 maximum mean no archive can make a reader commit more than about 4.2 GiB for one chunk.

## Compatibility

- Additive changes bump `minor`. Optional index sections (tag bit 7 set), skippable frame types and uses of reserved header, frame or trailer bits need no feature bit. A new codec id, transform id, entry flag, attribute bit or required section always comes with a new feature bit.
- Every released version adds its archives to `testdata/golden/`, and every later version must extract them bit for bit.
- The `preflate-rs` corrections layout (pack version 1 is preflate-rs 0.7.6) and the Lepton stream layout are part of transforms 17 and 16. If an upstream release changes either, the old decoder is kept and the new layout gets a new id.
- With one writer thread, the same inputs, options and program version produce identical archive bytes. With more threads the frame order, `first_frame` values and `max_open_mem_kib` may differ; entries, chunk codecs and extents do not.

## Typed blobs

A blob never refers to anything outside itself. Every decoder takes a memory limit (the extent's `mem_kib x 1024`); a blob whose own header asks for more than the limit allows (a dictionary, a model size, a pixel count, a length) is refused before anything is allocated.

### JPEG_LEPTON (16)

The blob is the Lepton stream produced by `lepton_jpeg` 0.5.9 `encode_lepton` with `EnabledFeatures::compat_lepton_vector_write()`, `max_processor_threads = 1` and `max_partitions = 1`. Decoding with `decode_lepton` must yield exactly `raw_len` bytes. The decoder sets `max_jpeg_file_size = raw_len` and derives its pixel and coefficient limits from the memory limit, so a hostile Lepton stream cannot allocate past it.

### DEFLATE_PACK (17), pack version 1

```
pack_version  u8 = 1
body_codec    u8       0 STORE, 2 LZMA2, 3 PPMD7 (order 6)
body_param    u8       LZMA2: dict_log2 12..=26 | PPMD7: mem_log2 20..=26 | STORE: 0
pack_len      varint   length of the pack after decoding the body
body          rest of the blob; decodes to the pack
```

The pack rebuilds one contiguous byte range of the original file:

```
part_count  varint
part_count part headers:
    kind u8
    0 LITERAL          len varint
    1 DEFLATE          deflate_len varint, plain_len varint, corr_len varint
    2 DEFLATE_CHUNKED  deflate_len varint, plain_len varint, corr_len varint,
                       head_len u8, tail_len u8, n varint, n x (payload_len varint, crc u32 LE)
then the part bodies in the same order:
    LITERAL            len bytes, copied
    DEFLATE            corr_len bytes of preflate corrections, then plain_len bytes of inflated data
    DEFLATE_CHUNKED    head_len bytes, tail_len bytes, corr_len bytes of corrections, plain_len bytes of inflated data
```

- A DEFLATE part is rebuilt with `preflate_rs::recreate_whole_deflate_stream(plain, corrections)` and must yield exactly `deflate_len` bytes.
- DEFLATE_CHUNKED is the PNG case. The rebuilt stream is `head ‖ deflate ‖ tail` (the 2-byte zlib header and the 4-byte Adler-32), cut into `n` pieces; piece `i` is written as `payload_len u32 BE`, `"IDAT"`, the payload, `crc u32 BE`. The payload lengths sum to `head_len + deflate_len + tail_len`. CRCs are carried as data, so a PNG with a wrong CRC still round-trips.
- The sum of what all parts rebuild equals the extent's `raw_len`.
- The `crc` values are stored in the pack little-endian and written into the PNG big-endian, as PNG requires.
- Decoder limits: `pack_len`, every `plain_len` and every `deflate_len` are checked against the memory limit and against the bytes present before a buffer is sized; the sum of the `deflate_len` and `len` values may not exceed `raw_len`.

### PCM_FLAC (18)

```
version      u8 = 1
channels     u8       1..=8
bits         u8       8, 16 or 24
flags        u8       bit0 big-endian samples, bit1 unsigned samples (8-bit WAV)
sample_rate  varint   1..=655,350; the value given to the FLAC encoder
flac         rest of the blob: one complete FLAC stream (flac-codec 1.3.3, no padding, no seek table)
```

The blob rebuilds `raw_len` bytes of interleaved PCM: `raw_len` is a multiple of `channels x bits / 8` and equals the decoded sample count times `bits / 8`.

### PIXELS (19)

```
version        u8 = 1
channels       u8       1, 3 or 4
width          varint   pixels per row, >= 1
rows           varint   >= 1
row_pad        u8       0..=3 zero bytes after each row in the original
ppmd_mem_log2  u8       20..=24
body           rest of the blob: PPMd7 order 2 stream of the residual bytes
```

`raw_len = rows x (width x channels + row_pad)`; the pad bytes are zero. All arithmetic wraps modulo 256. With 3 or 4 channels, in stored channel order `c0 c1 c2 [c3]`, the planes are `c1`, `c0 - c1`, `c2 - c1`, `c3`; with 1 channel the plane is the channel. Each plane sample `x` becomes `x - med(W, N, W + N - NW)`, where W, N and NW are the left, upper and upper-left neighbours in the same plane and neighbours outside the image are 0. Residuals are written in strips of 64 rows: within a strip, all rows of plane 0, then plane 1, and so on. The predictor uses the true previous row across strip boundaries.
