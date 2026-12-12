//! Hand-built archives and the validation rules of docs/plan/CONTRACTS.md 3.7 and section 5.

use std::io::Cursor;

use crate::frames::{frame_bytes, frame_tag};
use crate::*;

const HELLO: &[u8] = b"hello";

fn put(out: &mut Vec<u8>, v: u64) {
    varint::put(out, v);
}

fn section(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    put(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

fn archive_body(entries: u64, chunks: u64, max_unit: u64, max_open: u64) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [0, 1, 0] {
        put(&mut b, v);
    }
    b.push(1);
    put(&mut b, max_unit);
    put(&mut b, max_open);
    put(&mut b, entries);
    put(&mut b, chunks);
    b
}

fn file_entry(flags: u8, parent: u64, name: &[u8], size: u64) -> Vec<u8> {
    let mut b = vec![0, flags];
    put(&mut b, parent);
    put(&mut b, name.len() as u64);
    b.extend_from_slice(name);
    put(&mut b, size);
    b
}

fn extent(entry: u64, off: u64, len: u64, transform: &[u8], hash: Option<[u8; 16]>) -> Vec<u8> {
    let mut b = Vec::new();
    put(&mut b, entry);
    put(&mut b, off);
    put(&mut b, len);
    b.extend_from_slice(transform);
    if let Some(h) = hash {
        b.extend_from_slice(&h);
    }
    b
}

fn chunk(codec: &[u8], dec_len: u64, first_frame: u64, extents: &[Vec<u8>]) -> Vec<u8> {
    let mut b = codec.to_vec();
    put(&mut b, dec_len);
    put(&mut b, first_frame);
    put(&mut b, extents.len() as u64);
    for x in extents {
        b.extend_from_slice(x);
    }
    b
}

/// Raw index of one file "a.txt" holding HELLO in one STORE chunk.
fn hello_index(entry_flags: u8, codec: &[u8], transform: &[u8], extra: &[u8]) -> Vec<u8> {
    let mut raw = section(0x01, &archive_body(1, 1, 2_048, 2_048));
    raw.extend(section(0x02, &file_entry(entry_flags, 0, b"a.txt", 5)));
    let x = extent(0, 0, 5, transform, Some(hash128(HELLO)));
    raw.extend(section(0x03, &chunk(codec, 5, 55, &[x])));
    raw.extend_from_slice(extra);
    raw
}

fn data(chunk: u32, seq: u32, last: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = frame_bytes(FRAME_DATA, last, chunk, seq, payload).to_vec();
    out.extend_from_slice(payload);
    out
}

fn header() -> Vec<u8> {
    let mut h = MAGIC.to_vec();
    h.extend_from_slice(&[1, 0, 55, 0, 0, 0, 0, 0]);
    h.extend_from_slice(NOTE);
    h
}

/// Header, the given frames, a STORE index in one frame, and the trailer.
fn assemble(frames: &[u8], raw_index: &[u8], features: u32) -> Vec<u8> {
    let mut out = header();
    out.extend_from_slice(frames);
    let index_offset = out.len() as u64;
    let mut idx = frame_bytes(FRAME_INDEX, true, INDEX_CHUNK, 0, raw_index).to_vec();
    idx.extend_from_slice(raw_index);
    out.extend(idx);
    let archive_len = out.len() as u64 + 64;
    let mut t = [0u8; 64];
    t[0..8].copy_from_slice(&index_offset.to_le_bytes());
    t[8..16].copy_from_slice(&(raw_index.len() as u64).to_le_bytes());
    t[16..24].copy_from_slice(&archive_len.to_le_bytes());
    t[24..40].copy_from_slice(&hash128(raw_index));
    t[40..44].copy_from_slice(&features.to_le_bytes());
    out.extend_from_slice(&t);
    retag_trailer(&mut out);
    out
}

fn retag_trailer(bytes: &mut [u8]) {
    let n = bytes.len();
    let tag = blake3::hash(&bytes[n - 64..n - 16]);
    bytes[n - 16..n - 8].copy_from_slice(&tag.as_bytes()[..8]);
    bytes[n - 8..].copy_from_slice(&END_MAGIC);
}

fn retag_frame(bytes: &mut [u8], at: usize) {
    let len = u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap()) as usize;
    let tag = frame_tag(&bytes[at..at + 24], &bytes[at + 24..at + 24 + len]);
    bytes[at + 16..at + 24].copy_from_slice(&tag);
}

type Opened<'a> = (Reader<Cursor<&'a [u8]>>, Index);

fn open(bytes: &[u8], features: u32) -> Result<Opened<'_>, FormatError> {
    Reader::open(Cursor::new(bytes), features)
}

/// Opens and reads every DATA frame, returning the payloads per chunk.
fn read_all(bytes: &[u8], features: u32) -> Result<(Index, Vec<Vec<u8>>), FormatError> {
    let (mut r, index) = open(bytes, features)?;
    let mut out = vec![Vec::new(); index.chunks.len()];
    let mut payload = Vec::new();
    while let Some(h) = r.next_frame(&mut payload)? {
        out[h.chunk as usize].extend_from_slice(&payload);
    }
    Ok((index, out))
}

fn hello_archive() -> Vec<u8> {
    assemble(&data(0, 0, true, HELLO), &hello_index(0, &[0], &[0], &[]), 0)
}

fn entry(kind: EntryKind, parent: Option<u32>, name: &str, size: u64) -> Entry {
    Entry {
        kind,
        parent,
        name: name.as_bytes().into(),
        name_is_wtf8: false,
        size,
        mtime: Some(133_000_000_000_000_000),
        attrs: None,
        dup_of: None,
        changed_while_read: false,
    }
}

fn plain(entry: u32, raw_off: u64, bytes: &[u8]) -> Extent {
    Extent {
        entry,
        raw_off,
        raw_len: bytes.len() as u64,
        transform: Transform::None,
        enc_len: bytes.len() as u64,
        mem_kib: 0,
        hash: hash128(bytes),
    }
}

/// A valid index used by the struct-level rule tests: a folder with two files, one duplicate
/// and an empty file; one LZMA2 chunk with a discard extent and one STORE chunk with a typed one.
fn rich_index() -> Index {
    let mut dup = entry(EntryKind::File, Some(0), "copy.txt", 10);
    dup.dup_of = Some(1);
    let mut odd = entry(EntryKind::File, Some(0), "x", 0);
    odd.name = (*name_from_wide(&[0x61, 0xD800]).0).into();
    odd.name_is_wtf8 = true;
    odd.attrs = Some(0b111);
    odd.changed_while_read = true;
    let typed = Extent {
        entry: 2,
        raw_off: 0,
        raw_len: 100,
        transform: Transform::Test,
        enc_len: 40,
        mem_kib: 300,
        hash: [7; 16],
    };
    let discard = Extent {
        entry: DISCARD,
        raw_off: 0,
        raw_len: 3,
        transform: Transform::BcjX86,
        enc_len: 3,
        mem_kib: 0,
        hash: [0; 16],
    };
    let mut delta = plain(1, 4, b"efghij");
    delta.transform = Transform::Delta { distance: 256 };
    let chunks = vec![
        Chunk {
            codec: Codec::Lzma2 { dict_size: 1 << 22 },
            dec_len: 13,
            first_frame: 55,
            extents: vec![plain(1, 0, b"abcd"), discard, delta],
        },
        Chunk { codec: Codec::Store, dec_len: 40, first_frame: 100, extents: vec![typed] },
    ];
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries: vec![
            entry(EntryKind::Dir, None, "folder", 0),
            entry(EntryKind::File, Some(0), "a.txt", 10),
            entry(EntryKind::File, Some(0), "b.bin", 100),
            dup,
            odd,
        ],
        chunks,
    };
    let max = index.chunks.iter().map(Chunk::mem_kib).max().unwrap();
    index.info.max_unit_mem_kib = max;
    index.info.max_open_mem_kib = max + 5;
    index
}

fn bad_index(index: &Index) -> &'static str {
    match index.validate() {
        Err(FormatError::BadIndex(why)) => why,
        other => panic!("expected BadIndex, got {other:?}"),
    }
}

// ---- Round trips -------------------------------------------------------------------------------

#[test]
fn rich_index_round_trips_through_its_raw_form() {
    let index = rich_index();
    index.validate().unwrap();
    let raw = index.encode();
    assert_eq!(Index::decode(&raw).unwrap(), index);
    assert_eq!(index.required_features(), FEATURE_TEST);
}

#[test]
fn writer_and_reader_round_trip_with_interleaved_chunks() {
    let a: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let b = b"second chunk".to_vec();
    let mut w = Writer::new(Vec::new()).unwrap();
    let mut first = [0u64; 2];
    let pieces: Vec<&[u8]> = a.chunks(FRAME_MAX).collect();
    // Chunk 0 opens, chunk 1 opens and closes inside it, chunk 0 closes.
    first[0] = w.data_frame(0, 0, false, pieces[0]).unwrap();
    first[1] = w.data_frame(1, 0, true, &b).unwrap();
    w.data_frame(0, 1, false, pieces[1]).unwrap();
    w.data_frame(0, 2, true, pieces[2]).unwrap();
    let file = |name: &str, size| entry(EntryKind::File, None, name, size);
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 0,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries: vec![file("a", a.len() as u64), file("b", b.len() as u64)],
        chunks: vec![
            Chunk {
                codec: Codec::Store,
                dec_len: a.len() as u64,
                first_frame: first[0],
                extents: vec![plain(0, 0, &a)],
            },
            Chunk {
                codec: Codec::Zstd { window_log: 21 },
                dec_len: b.len() as u64,
                first_frame: first[1],
                extents: vec![plain(1, 0, &b)],
            },
        ],
    };
    let (bytes, archive_len) = w.finish(&mut index).unwrap();
    assert_eq!(bytes.len() as u64, archive_len);
    // The two chunks were open at once.
    assert_eq!(index.info.max_unit_mem_kib, 5_120);
    assert_eq!(index.info.max_open_mem_kib, 2_048 + 5_120);

    let (back, chunks) = read_all(&bytes, 0).unwrap();
    assert_eq!(back, index);
    assert_eq!(chunks, [a, b]);
}

#[test]
fn sequential_chunks_open_one_at_a_time() {
    let mut w = Writer::new(Vec::new()).unwrap();
    let f0 = w.data_frame(0, 0, true, b"one").unwrap();
    let f1 = w.data_frame(1, 0, false, b"tw").unwrap();
    w.data_frame(1, 1, true, b"o").unwrap();
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries: vec![entry(EntryKind::File, None, "1", 3), entry(EntryKind::File, None, "2", 3)],
        chunks: vec![
            Chunk {
                codec: Codec::Lzma2 { dict_size: 1 << 22 },
                dec_len: 3,
                first_frame: f0,
                extents: vec![plain(0, 0, b"one")],
            },
            Chunk {
                codec: Codec::Store,
                dec_len: 3,
                first_frame: f1,
                extents: vec![plain(1, 0, b"two")],
            },
        ],
    };
    w.finish(&mut index).unwrap();
    assert_eq!(index.info.max_unit_mem_kib, 7_168);
    assert_eq!(index.info.max_open_mem_kib, 7_168);
}

#[test]
fn writer_refuses_bad_frame_sequences() {
    let mut w = Writer::new(Vec::new()).unwrap();
    assert!(w.data_frame(0, 1, false, b"x").is_err(), "first seq must be 0");
    w.data_frame(0, 0, false, b"x").unwrap();
    assert!(w.data_frame(0, 2, false, b"x").is_err(), "gap");
    assert!(w.data_frame(0, 0, false, b"x").is_err(), "repeat");
    w.data_frame(0, 1, true, b"x").unwrap();
    assert!(w.data_frame(0, 2, false, b"x").is_err(), "after LAST");
    assert!(w.data_frame(1, 0, false, b"").is_err(), "empty payload");
    assert!(w.data_frame(1, 0, false, &vec![0; FRAME_MAX + 1]).is_err());
    assert!(w.data_frame(INDEX_CHUNK, 0, true, b"x").is_err());
    w.data_frame(1, 0, false, b"y").unwrap();
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries: vec![entry(EntryKind::File, None, "f", 2)],
        chunks: vec![Chunk {
            codec: Codec::Store,
            dec_len: 2,
            first_frame: 55,
            extents: vec![plain(0, 0, b"xx")],
        }],
    };
    // Chunk 1 got frames but is not in the table, and never got its LAST frame.
    assert!(matches!(w.finish(&mut index), Err(FormatError::BadIndex(_))));
}

#[test]
fn a_large_index_is_lzma2_coded_over_several_frames() {
    // 70,000 files with incompressible names: the coded index is above 1 MiB.
    let mut state = 0x9E37_79B9u32;
    let mut entries = Vec::new();
    for i in 0..70_000u32 {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let mut name = format!("{i:05}-");
        for _ in 0..28 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            name.push(char::from(ALPHABET[(state % 62) as usize]));
        }
        entries.push(entry(EntryKind::File, None, &name, 0));
    }
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries,
        chunks: Vec::new(),
    };
    let (bytes, _) = Writer::new(Vec::new()).unwrap().finish(&mut index).unwrap();
    let n = bytes.len();
    assert_eq!(bytes[n - 64 + 44], 2, "LZMA2 index");
    let index_offset = u64::from_le_bytes(bytes[n - 64..n - 56].try_into().unwrap()) as usize;
    assert!(n - 64 - index_offset > FRAME_MAX + 24, "more than one frame");
    let (back, _) = read_all(&bytes, 0).unwrap();
    assert_eq!(back, index);
}

#[test]
fn an_empty_archive_opens() {
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 99,
            max_open_mem_kib: 99,
        },
        entries: Vec::new(),
        chunks: Vec::new(),
    };
    let (bytes, len) = Writer::new(Vec::new()).unwrap().finish(&mut index).unwrap();
    assert_eq!(len as usize, bytes.len());
    assert_eq!((index.info.max_unit_mem_kib, index.info.max_open_mem_kib), (0, 0));
    let (mut r, back) = open(&bytes, 0).unwrap();
    assert_eq!(back, index);
    assert_eq!(r.next_header().unwrap(), None);
}

// ---- The hand-built archive list of section 5 --------------------------------------------------

#[test]
fn hand_built_hello_archive_opens_and_reads() {
    let bytes = hello_archive();
    let (index, chunks) = read_all(&bytes, 0).unwrap();
    assert_eq!(index.entries[0].name.as_ref(), b"a.txt");
    assert_eq!(chunks, [HELLO.to_vec()]);
}

#[test]
fn unknown_features_win_over_unknown_ids() {
    const NEW: u32 = 1 << 5;
    let cases = [
        ("unknown codec id", hello_index(0, &[9], &[0], &[])),
        ("unknown transform id", hello_index(0, &[0], &[50], &[])),
        ("unknown entry flag", hello_index(0x20, &[0], &[0], &[])),
        ("unknown required section", hello_index(0, &[0], &[0], &section(0x04, &[]))),
    ];
    for (what, raw) in cases {
        let frames = data(0, 0, true, HELLO);
        let with_bit = assemble(&frames, &raw, NEW);
        assert!(
            matches!(open(&with_bit, FEATURE_TEST), Err(FormatError::UnknownFeature { bits: NEW })),
            "{what}"
        );
        let without = assemble(&frames, &raw, 0);
        assert!(matches!(open(&without, FEATURE_TEST), Err(FormatError::BadIndex(_))), "{what}");
    }
    // A known feature this build lacks is reported the same way, before the index.
    let raw = hello_index(0, &[0], &[0], &[]);
    let bytes = assemble(&data(0, 0, true, HELLO), &raw, FEATURE_JPEG_LEPTON);
    assert!(matches!(
        open(&bytes, 0),
        Err(FormatError::UnknownFeature { bits: FEATURE_JPEG_LEPTON })
    ));
}

#[test]
fn reserved_bytes_and_unknown_flag_bits_are_ignored() {
    let mut bytes = hello_archive();
    bytes[9] = 7; // minor
    bytes[12..16].copy_from_slice(&[1, 2, 3, 4]); // header reserved
    // DATA frame at 55: unknown flag bits and reserved bytes, re-tagged.
    bytes[55 + 1] |= 0xFE;
    bytes[55 + 2..55 + 4].copy_from_slice(&[0xAB, 0xCD]);
    retag_frame(&mut bytes, 55);
    // INDEX frame: the same.
    let n = bytes.len();
    let index_at = u64::from_le_bytes(bytes[n - 64..n - 56].try_into().unwrap()) as usize;
    bytes[index_at + 1] |= 0xF0;
    bytes[index_at + 3] = 0x11;
    retag_frame(&mut bytes, index_at);
    // Trailer reserved bytes, re-tagged.
    bytes[n - 64 + 46] = 0x5A;
    bytes[n - 64 + 47] = 0xA5;
    retag_trailer(&mut bytes);
    let (_, chunks) = read_all(&bytes, 0).unwrap();
    assert_eq!(chunks, [HELLO.to_vec()]);
}

#[test]
fn skippable_frames_are_checked_bounded_and_passed_over() {
    let raw = hello_index(0, &[0], &[0], &[]);
    let skippable = |kind: u8, payload: &[u8]| {
        let mut f = frame_bytes(kind, false, 12_345, 99, payload).to_vec();
        f.extend_from_slice(payload);
        f
    };
    // A good skippable frame before and after the DATA frame; first_frame moves accordingly.
    let good = skippable(0x80, b"a recovery record, one day");
    let mut frames = good.clone();
    let first = 55 + frames.len() as u64;
    frames.extend(data(0, 0, true, HELLO));
    frames.extend(skippable(0xFF, b"z"));
    let mut raw_moved = section(0x01, &archive_body(1, 1, 2_048, 2_048));
    raw_moved.extend(section(0x02, &file_entry(0, 0, b"a.txt", 5)));
    let x = extent(0, 0, 5, &[0], Some(hash128(HELLO)));
    raw_moved.extend(section(0x03, &chunk(&[0], 5, first, &[x])));
    let (_, chunks) = read_all(&assemble(&frames, &raw_moved, 0), 0).unwrap();
    assert_eq!(chunks, [HELLO.to_vec()]);

    // A bad tag on a skippable frame is caught.
    let mut bad_tag = good.clone();
    bad_tag[16] ^= 1;
    let mut frames = bad_tag;
    frames.extend(data(0, 0, true, HELLO));
    let bytes = assemble(&frames, &raw_moved, 0);
    assert!(matches!(read_all(&bytes, 0), Err(FormatError::BadTag { offset: 55 })));

    // payload_len 0 and above 1 MiB are refused.
    for len in [0u32, FRAME_MAX as u32 + 1] {
        let mut f = good.clone();
        f[12..16].copy_from_slice(&len.to_le_bytes());
        f.extend(data(0, 0, true, HELLO));
        let bytes = assemble(&f, &raw_moved, 0);
        assert!(
            matches!(read_all(&bytes, 0), Err(FormatError::BadFrame { offset: 55, .. })),
            "{len}"
        );
    }
    // A type below 0x80 that is not DATA or INDEX is not skippable.
    let mut frames = skippable(0x05, b"nope");
    frames.extend(data(0, 0, true, HELLO));
    let bytes = assemble(&frames, &raw_moved, 0);
    assert!(matches!(read_all(&bytes, 0), Err(FormatError::BadFrame { .. })));
    let _ = raw;
}

#[test]
fn a_data_frame_with_an_orphan_chunk_id_is_bad_frame() {
    let mut frames = data(0, 0, true, HELLO);
    frames.extend(data(1, 0, true, b"orphan"));
    let bytes = assemble(&frames, &hello_index(0, &[0], &[0], &[]), 0);
    let (mut r, _) = open(&bytes, 0).unwrap();
    let mut payload = Vec::new();
    r.next_frame(&mut payload).unwrap();
    assert!(matches!(
        r.next_header(),
        Err(FormatError::BadFrame { why, .. }) if why.contains("chunk")
    ));
}

#[test]
fn a_ten_byte_varint_ending_in_two_is_rejected() {
    let mut raw = section(0x01, &archive_body(1, 1, 2_048, 2_048));
    let mut entry = vec![0, 0, 0, 5];
    entry.extend_from_slice(b"a.txt");
    entry.extend_from_slice(&[0xFF; 9]);
    entry.push(0x02);
    raw.extend(section(0x02, &entry));
    let x = extent(0, 0, 5, &[0], Some(hash128(HELLO)));
    raw.extend(section(0x03, &chunk(&[0], 5, 55, &[x])));
    let bytes = assemble(&data(0, 0, true, HELLO), &raw, 0);
    assert!(matches!(open(&bytes, 0), Err(FormatError::BadIndex(why)) if why.contains("64 bits")));
}

#[test]
fn a_store_index_of_300_bytes_is_accepted() {
    // A name of 280 bytes makes the raw index longer than the 256 bytes a writer keeps raw.
    let name = vec![b'n'; 280];
    let mut raw = section(0x01, &archive_body(1, 1, 2_048, 2_048));
    raw.extend(section(0x02, &file_entry(0, 0, &name, 5)));
    let x = extent(0, 0, 5, &[0], Some(hash128(HELLO)));
    raw.extend(section(0x03, &chunk(&[0], 5, 55, &[x])));
    assert!((300..400).contains(&raw.len()), "{}", raw.len());
    let bytes = assemble(&data(0, 0, true, HELLO), &raw, 0);
    let (index, chunks) = read_all(&bytes, 0).unwrap();
    assert_eq!(index.entries[0].name.len(), 280);
    assert_eq!(chunks, [HELLO.to_vec()]);
}

#[test]
fn discard_extents_round_trip_and_take_no_part_in_tiling() {
    // Chunk stream: 4 discarded bytes, then the file.
    let payload = b"XXXXhello";
    let mut raw = section(0x01, &archive_body(1, 1, 2_048, 2_048));
    raw.extend(section(0x02, &file_entry(0, 0, b"a.txt", 5)));
    let discard = extent(1, 0, 4, &[0], None);
    let x = extent(0, 0, 5, &[0], Some(hash128(HELLO)));
    raw.extend(section(0x03, &chunk(&[0], 9, 55, &[discard, x])));
    let bytes = assemble(&data(0, 0, true, payload), &raw, 0);
    let (index, chunks) = read_all(&bytes, 0).unwrap();
    let c = &index.chunks[0];
    assert_eq!(c.extents[0].entry, DISCARD);
    assert_eq!(c.extents[0].hash, [0; 16]);
    assert_eq!(c.extents[1].entry, 0);
    assert_eq!(chunks, [payload.to_vec()]);
    assert_eq!(Index::decode(&index.encode()).unwrap(), index);

    // The same index through the struct API: a discard extent may use a byte filter but never a
    // typed transform, needs raw_off 0 and carries no hash.
    let mut x = index.clone();
    x.chunks[0].extents[0].transform = Transform::Delta { distance: 2 };
    x.validate().unwrap();
    let mut x = index.clone();
    x.chunks[0].extents[0].raw_off = 1;
    bad_index(&x);
    let mut x = index.clone();
    x.chunks[0].extents[0].hash = [1; 16];
    bad_index(&x);
    let mut x = index;
    x.chunks[0].extents[0].transform = Transform::Test;
    x.chunks[0].extents[0].enc_len = 3;
    x.chunks[0].dec_len = 8;
    bad_index(&x);
}

// ---- Rule 1: trailer and header ----------------------------------------------------------------

#[test]
fn prefix_bytes_before_the_header_are_ignored() {
    let archive = hello_archive();
    let mut bytes = vec![0x4Du8; 1_000];
    bytes.extend_from_slice(&archive);
    let (mut r, _) = open(&bytes, 0).unwrap();
    assert_eq!(r.base(), 1_000);
    let mut payload = Vec::new();
    assert!(r.next_frame(&mut payload).unwrap().is_some());
    assert_eq!(payload, HELLO);
}

#[test]
fn trailer_and_header_rules() {
    let good = hello_archive();
    let n = good.len();
    let t = n - 64;
    let with = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good.clone();
        f(&mut b);
        retag_trailer(&mut b);
        open(&b, 0).err().expect("must fail")
    };
    // End magic and tag: no valid trailer, and the file starts with the magic.
    let mut b = good.clone();
    b[n - 1] ^= 1;
    assert!(matches!(open(&b, 0), Err(FormatError::Truncated)));
    let mut b = good.clone();
    b[t + 48] ^= 1;
    assert!(matches!(open(&b, 0), Err(FormatError::Truncated)));
    // archive_len beyond the file or below the minimum.
    assert!(matches!(
        with(&|b| b[t + 16..t + 24].copy_from_slice(&(n as u64 + 1).to_le_bytes())),
        FormatError::BadIndex(_)
    ));
    assert!(matches!(
        with(&|b| b[t + 16..t + 24].copy_from_slice(&10u64.to_le_bytes())),
        FormatError::BadIndex(_)
    ));
    // index_offset outside [header_len, archive_len - 64).
    for off in [54u64, (n - 64) as u64] {
        assert!(matches!(
            with(&|b| b[t..t + 8].copy_from_slice(&off.to_le_bytes())),
            FormatError::BadIndex(_)
        ));
    }
    // index_raw_len above 2^28.
    assert!(matches!(
        with(&|b| b[t + 8..t + 16].copy_from_slice(&(INDEX_RAW_MAX + 1).to_le_bytes())),
        FormatError::Limit(_)
    ));
    // Header magic, major version, header_len.
    assert!(matches!(with(&|b| b[0] = b'X'), FormatError::BadIndex(_)));
    assert!(matches!(with(&|b| b[8] = 2), FormatError::NewerVersion { major: 2 }));
    assert!(matches!(with(&|b| b[8] = 0), FormatError::BadIndex(_)));
    for len in [15u16, 4097] {
        assert!(matches!(
            with(&|b| b[10..12].copy_from_slice(&len.to_le_bytes())),
            FormatError::BadIndex(_)
        ));
    }
    // Unknown index codec or dictionary size.
    assert!(matches!(with(&|b| b[t + 44] = 1), FormatError::BadIndex(_)));
    assert!(matches!(with(&|b| b[t + 45] = 12), FormatError::BadIndex(_)));
    // A file that is not an archive at all.
    assert!(matches!(
        open(b"PK\x03\x04 a zip file, really, long enough to hold a trailer.............", 0),
        Err(FormatError::NotAnArchive)
    ));
    assert!(matches!(open(b"", 0), Err(FormatError::NotAnArchive)));
}

#[test]
fn the_newer_version_is_reported_before_features() {
    let mut b = assemble(&data(0, 0, true, HELLO), &hello_index(0, &[0], &[0], &[]), 1 << 9);
    b[8] = 3;
    assert!(matches!(open(&b, 0), Err(FormatError::NewerVersion { major: 3 })));
}

// ---- Rule 2: the index frames ------------------------------------------------------------------

#[test]
fn index_length_and_hash_must_match_the_trailer() {
    let raw = hello_index(0, &[0], &[0], &[]);
    let good = assemble(&data(0, 0, true, HELLO), &raw, 0);
    let n = good.len();
    let t = n - 64;
    // Shorter raw length than the frames hold: the decoder stops with Limit.
    let mut b = good.clone();
    b[t + 8..t + 16].copy_from_slice(&(raw.len() as u64 - 1).to_le_bytes());
    retag_trailer(&mut b);
    assert!(matches!(open(&b, 0), Err(FormatError::Limit(_))));
    // Longer: BadIndex.
    let mut b = good.clone();
    b[t + 8..t + 16].copy_from_slice(&(raw.len() as u64 + 1).to_le_bytes());
    retag_trailer(&mut b);
    assert!(matches!(open(&b, 0), Err(FormatError::BadIndex(_))));
    // Wrong hash.
    let mut b = good;
    b[t + 24] ^= 1;
    retag_trailer(&mut b);
    assert!(matches!(open(&b, 0), Err(FormatError::BadIndex(_))));
}

#[test]
fn index_frames_must_be_in_sequence_and_reach_the_trailer() {
    let raw = hello_index(0, &[0], &[0], &[]);
    let good = assemble(&data(0, 0, true, HELLO), &raw, 0);
    let n = good.len();
    let index_at = u64::from_le_bytes(good[n - 64..n - 56].try_into().unwrap()) as usize;
    let mut b = good.clone();
    b[index_at + 8] = 1; // seq 1 first
    retag_frame(&mut b, index_at);
    assert!(matches!(open(&b, 0), Err(FormatError::BadFrame { .. })));
    let mut b = good.clone();
    b[index_at + 1] = 0; // no LAST flag
    retag_frame(&mut b, index_at);
    assert!(matches!(open(&b, 0), Err(FormatError::BadFrame { .. })));
    let mut b = good.clone();
    b[index_at + 4] = 0; // chunk id 0xFFFFFF00
    retag_frame(&mut b, index_at);
    assert!(matches!(open(&b, 0), Err(FormatError::BadFrame { .. })));
    let mut b = good;
    b[index_at + 30] ^= 0x40; // payload bit
    assert!(matches!(open(&b, 0), Err(FormatError::BadTag { .. })));
}

// ---- Rule 3: sections --------------------------------------------------------------------------

#[test]
fn sections_in_order_once_and_required() {
    let a = section(0x01, &archive_body(1, 1, 2_048, 2_048));
    let e = section(0x02, &file_entry(0, 0, b"a.txt", 5));
    let x = extent(0, 0, 5, &[0], Some(hash128(HELLO)));
    let c = section(0x03, &chunk(&[0], 5, 55, &[x]));
    let opt = section(0x90, b"anything at all");
    let ok = [a.clone(), e.clone(), c.clone(), opt.clone()].concat();
    Index::decode(&ok).unwrap();
    for (what, raw) in [
        ("missing chunks", [a.clone(), e.clone()].concat()),
        ("missing archive", [e.clone(), c.clone()].concat()),
        ("out of order", [a.clone(), c.clone(), e.clone()].concat()),
        ("repeated", [a.clone(), e.clone(), e.clone(), c.clone()].concat()),
        ("optional before required", [a.clone(), opt.clone(), e.clone(), c.clone()].concat()),
        ("unknown required", [a.clone(), e.clone(), c.clone(), section(0x05, &[])].concat()),
    ] {
        assert!(matches!(Index::decode(&raw), Err(FormatError::BadIndex(_))), "{what}");
    }
    // Counts: more entries in the body than the archive section says, or fewer.
    let two = [file_entry(0, 0, b"a.txt", 5), file_entry(0, 0, b"b", 0)].concat();
    let raw = [a.clone(), section(0x02, &two), c.clone()].concat();
    assert!(matches!(Index::decode(&raw), Err(FormatError::BadIndex(_))));
    let raw = [section(0x01, &archive_body(2, 1, 2_048, 2_048)), e.clone(), c.clone()].concat();
    assert!(Index::decode(&raw).is_err());
    // A count larger than the bytes could hold is a Limit, before any allocation.
    let raw = [section(0x01, &archive_body(u64::MAX >> 1, 1, 2_048, 2_048)), e, c].concat();
    assert!(matches!(Index::decode(&raw), Err(FormatError::Limit(_))));
    // A section length beyond the end.
    assert!(matches!(Index::decode(&[0x01, 0x7F, 0]), Err(FormatError::Limit(_))));
}

// ---- Rules 4 to 9 through the struct API -------------------------------------------------------

#[test]
fn entry_rules() {
    let base = rich_index();
    let mut x = base.clone();
    x.entries[1].parent = Some(1);
    bad_index(&x); // not earlier
    let mut x = base.clone();
    x.entries[2].parent = Some(1);
    bad_index(&x); // a file is no parent
    let mut x = base.clone();
    x.entries[0].parent = Some(9);
    bad_index(&x);
    for name in [&b""[..], b".", b"..", b"a/b", b"a\\b", b"a\0b", &[0xFF]] {
        let mut x = base.clone();
        x.entries[1].name = name.into();
        bad_index(&x);
    }
    let mut x = base.clone();
    x.entries[4].name_is_wtf8 = false; // a lone surrogate needs bit 3
    bad_index(&x);
    let mut x = base.clone();
    x.entries[2].name = b"a.txt".as_slice().into();
    bad_index(&x); // siblings share a name
    let mut x = base.clone();
    x.entries[2].name = b"A.TXT".as_slice().into();
    x.validate().unwrap(); // unique byte for byte is enough
    let mut x = base.clone();
    x.entries[3].dup_of = Some(2);
    bad_index(&x); // size differs
    let mut x = base.clone();
    x.entries[3].dup_of = Some(4);
    bad_index(&x); // not earlier
    let mut x = base.clone();
    x.entries[3].dup_of = Some(0);
    bad_index(&x); // a directory
    let mut x = base.clone();
    x.entries[0].size = 1;
    bad_index(&x); // directories carry no size
    let mut x = base.clone();
    x.entries[4].attrs = Some(0b1000);
    bad_index(&x);
}

/// CONTRACTS 3.7: a full path (components joined by one separator each) of more than 32,767
/// UTF-16 units cannot exist on Windows and is refused while the entries are walked.
#[test]
fn a_path_over_32767_utf16_units_is_bad_index() {
    // 127 folders of 255 units and one separator each, then one more name.
    let nested = |name: String, wtf8: bool| {
        let mut index = rich_index();
        index.entries.clear();
        index.chunks.clear();
        index.info.max_unit_mem_kib = 0;
        index.info.max_open_mem_kib = 0;
        for depth in 0..127u32 {
            let dir = entry(EntryKind::Dir, depth.checked_sub(1), &"d".repeat(255), 0);
            index.entries.push(dir);
        }
        let mut file = entry(EntryKind::File, Some(126), "", 0);
        file.name = name.into_bytes().into();
        file.name_is_wtf8 = wtf8;
        index.entries.push(file);
        index
    };
    let room = PATH_UNITS_MAX as usize - 127 * 256;
    assert_eq!(room, 255);
    let fits = nested("f".repeat(room), false);
    fits.validate().unwrap();
    Index::decode(&fits.encode()).unwrap();
    let long = nested("f".repeat(room + 1), false);
    assert_eq!(bad_index(&long), "a path is longer than 32,767 UTF-16 units");
    assert!(matches!(Index::decode(&long.encode()), Err(FormatError::BadIndex(_))));

    // UTF-16 units, not bytes: a three-byte character is one unit, a four-byte one is two.
    nested("\u{732b}".repeat(255), false).validate().unwrap();
    nested("\u{1F408}".repeat(127), false).validate().unwrap();
    bad_index(&nested("\u{1F408}".repeat(128), false));
    // A lone surrogate (WTF-8, three bytes) is one unit.
    let lone = |ascii: usize| {
        let mut index = nested("x".repeat(ascii), true);
        let mut name = index.entries[127].name.to_vec();
        name.extend_from_slice(&name_from_wide(&[0xD800]).0);
        index.entries[127].name = name.into();
        index
    };
    lone(254).validate().unwrap();
    bad_index(&lone(255));
}

#[test]
fn chunk_rules() {
    let base = rich_index();
    for codec in [
        Codec::Zstd { window_log: 9 },
        Codec::Zstd { window_log: 28 },
        Codec::Lzma2 { dict_size: 4_095 },
        Codec::Lzma2 { dict_size: (64 << 20) + 1 },
        Codec::Ppmd7 { order: 1, mem_size: 1 << 20 },
        Codec::Ppmd7 { order: 33, mem_size: 1 << 20 },
        Codec::Ppmd7 { order: 6, mem_size: (1 << 20) - 1 },
        Codec::Ppmd7 { order: 6, mem_size: PPMD_MEM_MAX + 1 },
    ] {
        let mut x = base.clone();
        x.chunks[0].codec = codec;
        bad_index(&x);
    }
    let mut x = base.clone();
    x.chunks[0].dec_len += 1;
    bad_index(&x); // not the sum of enc_len
    let mut x = base.clone();
    x.chunks[0].extents.clear();
    bad_index(&x);
    // first_frame range is checked by Reader::open.
    let raw = [
        section(0x01, &archive_body(1, 1, 2_048, 2_048)),
        section(0x02, &file_entry(0, 0, b"a.txt", 5)),
        section(0x03, &chunk(&[0], 5, 54, &[extent(0, 0, 5, &[0], Some(hash128(HELLO)))])),
    ]
    .concat();
    Index::decode(&raw).unwrap();
    let bytes = assemble(&data(0, 0, true, HELLO), &raw, 0);
    assert!(matches!(open(&bytes, 0), Err(FormatError::BadIndex(_))));
}

#[test]
fn extent_rules() {
    let base = rich_index();
    let mut x = base.clone();
    x.chunks[0].extents[0].entry = 3;
    bad_index(&x); // names a duplicate
    let mut x = base.clone();
    x.chunks[0].extents[0].entry = 0;
    bad_index(&x); // names a directory
    let mut x = base.clone();
    x.chunks[0].extents[0].entry = 77;
    bad_index(&x);
    let mut x = base.clone();
    x.chunks[0].extents[2].raw_off = 5;
    bad_index(&x); // runs past the end of the file
    let mut x = base.clone();
    x.chunks[0].extents[0].raw_len = 0;
    bad_index(&x);
    let mut x = base.clone();
    x.chunks[0].extents[0].enc_len = 3;
    x.chunks[0].dec_len = 12;
    bad_index(&x); // a byte filter keeps its length
    let mut x = base.clone();
    x.chunks[0].extents[2].transform = Transform::Delta { distance: 0 };
    bad_index(&x);
    // Typed extents: STORE only, enc_len < raw_len, raw_len and mem_kib bounded.
    let mut x = base.clone();
    x.chunks[1].codec = Codec::Zstd { window_log: 21 };
    bad_index(&x);
    let mut x = base.clone();
    x.chunks[1].extents[0].enc_len = 100;
    x.chunks[1].dec_len = 100;
    bad_index(&x);
    let mut x = base.clone();
    x.chunks[1].extents[0].mem_kib = MEM_KIB_MAX + 1;
    bad_index(&x);
    let mut x = base.clone();
    x.entries[2].size = CHUNK_MAX + 1;
    x.chunks[1].extents[0].raw_len = CHUNK_MAX + 1;
    bad_index(&x);
}

#[test]
fn tiling_rules() {
    let base = rich_index();
    // Chunks may arrive out of order. A delayed extent must still start at the prefix.
    let mut reversed = base.clone();
    reversed.chunks[0].extents.swap(0, 2);
    reversed.validate().unwrap();
    reversed.chunks[0].extents[0].raw_off -= 1;
    bad_index(&reversed);
    // A gap: the first extent of a.txt covers 3 bytes instead of 4.
    let mut x = base.clone();
    x.chunks[0].extents[0].raw_len = 3;
    x.chunks[0].extents[0].enc_len = 3;
    x.chunks[0].dec_len = 12;
    bad_index(&x);
    // An overlap.
    let mut x = base.clone();
    x.chunks[0].extents[2].raw_off = 3;
    x.entries[1].size = 9;
    x.entries[3].size = 9;
    bad_index(&x);
    // A file larger than its extents.
    let mut x = base.clone();
    x.entries[1].size = 11;
    x.entries[3].size = 11;
    bad_index(&x);
    // A size-0 file with an extent cannot exist: the extent would run past its end.
    let mut x = base.clone();
    x.chunks[0].extents[1].entry = 4;
    x.chunks[0].extents[1].hash = [1; 16];
    bad_index(&x);
    // A file covered twice by identical extents in two chunks.
    let mut x = base;
    let dup_chunk = Chunk {
        codec: Codec::Store,
        dec_len: 4,
        first_frame: 200,
        extents: vec![plain(1, 0, b"abcd")],
    };
    x.chunks.push(dup_chunk);
    bad_index(&x);
}

#[test]
fn features_must_match_the_transforms_present() {
    let raw = hello_index(0, &[0], &[0], &[]);
    let bytes = assemble(&data(0, 0, true, HELLO), &raw, FEATURE_TEST);
    assert!(matches!(open(&bytes, FEATURE_TEST), Err(FormatError::BadIndex(_))));
}

#[test]
fn memory_fields_must_match_the_chunks() {
    let mut x = rich_index();
    x.info.max_unit_mem_kib -= 1;
    bad_index(&x);
    let mut x = rich_index();
    x.info.max_open_mem_kib = x.info.max_unit_mem_kib - 1;
    bad_index(&x);
    let mut x = rich_index();
    x.chunks.clear();
    x.entries.truncate(1);
    x.info.max_unit_mem_kib = 0;
    x.info.max_open_mem_kib = 0;
    x.validate().unwrap();
}

// ---- Damage: truncation and bit flips ----------------------------------------------------------

/// A small archive written by the Writer: a STORE chunk and an LZMA2 index.
fn small_written_archive() -> (Vec<u8>, Vec<u8>) {
    let content: Vec<u8> =
        b"Small files. Quiet purr. Every bit back. ".iter().cycle().take(700).copied().collect();
    let mut w = Writer::new(Vec::new()).unwrap();
    let first = w.data_frame(0, 0, false, &content[..300]).unwrap();
    w.data_frame(0, 1, true, &content[300..]).unwrap();
    let mut entries = vec![entry(EntryKind::Dir, None, "folder", 0)];
    for i in 0..12 {
        entries.push(entry(EntryKind::File, Some(0), &format!("empty-{i}.txt"), 0));
    }
    entries.push(entry(EntryKind::File, Some(0), "tagline.txt", 700));
    let mut index = Index {
        info: ArchiveInfo {
            writer: (0, 1, 0),
            profile: 1,
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries,
        chunks: vec![Chunk {
            codec: Codec::Store,
            dec_len: 700,
            first_frame: first,
            extents: vec![plain(13, 0, &content)],
        }],
    };
    let (bytes, _) = w.finish(&mut index).unwrap();
    let n = bytes.len();
    assert_eq!(bytes[n - 64 + 44], 2, "the index is LZMA2-coded");
    (bytes, content)
}

#[test]
fn truncation_at_every_byte_is_detected() {
    let (bytes, _) = small_written_archive();
    for len in 0..bytes.len() {
        match open(&bytes[..len], 0) {
            Err(FormatError::Truncated) => assert!(len >= 8),
            Err(FormatError::NotAnArchive) => assert!(len < 8),
            other => panic!("length {len}: {:?}", other.map(|(_, i)| i)),
        }
    }
}

#[test]
fn a_flipped_bit_in_every_region_is_detected() {
    let (bytes, content) = small_written_archive();
    // Bytes no hash covers, by design: minor version, reserved header bytes and the note.
    let unprotected = |i: usize| i == 9 || (12..55).contains(&i);
    for i in 0..bytes.len() {
        for bit in 0..8 {
            let mut b = bytes.clone();
            b[i] ^= 1 << bit;
            match read_all(&b, 0) {
                Ok((_, chunks)) => {
                    assert!(unprotected(i), "flip at byte {i} bit {bit} went unnoticed");
                    assert_eq!(chunks, std::slice::from_ref(&content));
                }
                Err(_) => assert!(!unprotected(i), "byte {i} should be ignored"),
            }
        }
    }
}

#[test]
fn a_damaged_lzma2_index_with_a_good_frame_tag_is_bad_index_not_io() {
    // The frame tag is recomputed, so only the LZMA2 decoder or the index hash sees the damage.
    let (bytes, _) = small_written_archive();
    let n = bytes.len();
    let at = u64::from_le_bytes(bytes[n - 64..n - 56].try_into().unwrap()) as usize;
    for i in at + 24..n - 64 {
        for v in [0x01u8, 0x80, 0xFF] {
            let mut b = bytes.clone();
            b[i] ^= v;
            retag_frame(&mut b, at);
            match open(&b, 0) {
                Err(FormatError::BadIndex(_) | FormatError::Limit(_)) => {}
                other => panic!("byte {i} ^ {v:#x}: {:?}", other.map(|(_, i)| i)),
            }
        }
    }
}
