//! Link smoke tests: every third-party codec the engine depends on really links and round-trips
//! on this toolchain, with the settings docs/plan/CONTRACTS.md 3.5 names. They exercise the
//! crates directly, not our pipeline.

use std::io::{Read, Write};

const LEN: usize = 1 << 20;

/// 1 MiB of mixed content: text, x86-like code (CALL rel32), noise and zeros, a quarter each.
fn mixed() -> Vec<u8> {
    let mut state = 0x2545_F491u32;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let words = ["loaf ", "purr ", "knead ", "mint ", "archive ", "quiet ", "small ", "files\n"];
    let quarter = LEN / 4;
    let mut data = Vec::with_capacity(LEN + 16);
    while data.len() < quarter {
        data.extend_from_slice(words[next() as usize % words.len()].as_bytes());
    }
    data.truncate(quarter);
    while data.len() < 2 * quarter {
        // A few opcode bytes, then a call whose target repeats often.
        data.extend_from_slice(&[0x48, 0x89, 0xC8 | (next() % 8) as u8, 0xE8]);
        let target = 0x1000 + (next() % 64) * 0x40;
        let rel = target.wrapping_sub(data.len() as u32 + 4);
        data.extend_from_slice(&rel.to_le_bytes());
    }
    data.truncate(2 * quarter);
    while data.len() < 3 * quarter {
        data.extend_from_slice(&next().to_le_bytes());
    }
    data.resize(LEN, 0);
    data
}

#[test]
fn zstd_round_trips_with_the_light_profile_settings() {
    let data = mixed();
    let encode = |checksum: bool| {
        let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
        enc.set_pledged_src_size(Some(data.len() as u64)).unwrap();
        enc.include_checksum(checksum).unwrap();
        enc.window_log(21).unwrap();
        enc.write_all(&data).unwrap();
        enc.finish().unwrap()
    };
    let packed = encode(false);
    assert!(packed.len() < data.len());
    // One frame with its content size in the header, and no 4-byte checksum at the end.
    assert_eq!(zstd::zstd_safe::get_frame_content_size(&packed).unwrap(), Some(data.len() as u64));
    assert_eq!(encode(true).len(), packed.len() + 4);

    let mut dec = zstd::stream::read::Decoder::new(&packed[..]).unwrap();
    dec.window_log_max(21).unwrap();
    let mut back = Vec::new();
    dec.read_to_end(&mut back).unwrap();
    assert_eq!(back, data);

    // A decoder limited below the frame's window refuses it.
    let mut small = zstd::stream::read::Decoder::new(&packed[..]).unwrap();
    small.window_log_max(10).unwrap();
    assert!(small.read_to_end(&mut Vec::new()).is_err());
}

#[test]
fn lzma2_round_trips_raw_with_a_4_mib_dictionary_and_the_x86_filter() {
    use lzma_rust2::filter::bcj::{BcjReader, BcjWriter};
    use lzma_rust2::{Lzma2Options, Lzma2Reader, Lzma2Writer};

    const DICT: u32 = 4 << 20;
    let data = mixed();
    let options = || {
        let mut options = Lzma2Options::with_preset(6);
        options.lzma_options.dict_size = DICT;
        options
    };

    let mut plain = Lzma2Writer::new(Vec::new(), options());
    plain.write_all(&data).unwrap();
    let plain = plain.finish().unwrap();

    let mut filtered = BcjWriter::new_x86(Lzma2Writer::new(Vec::new(), options()), 0);
    filtered.write_all(&data).unwrap();
    let filtered = filtered.finish().unwrap().finish().unwrap();

    // Raw LZMA2: no xz container, and the chunk sequence ends with its 0x00 marker.
    assert_ne!(&filtered[..6], b"\xFD7zXZ\0");
    assert_eq!(filtered.last(), Some(&0));
    // The filter turns the repeated call targets into repeated bytes.
    assert!(filtered.len() < plain.len(), "{} >= {}", filtered.len(), plain.len());
    assert!(plain.len() < data.len());

    let mut back = Vec::new();
    BcjReader::new_x86(Lzma2Reader::new(&filtered[..], DICT, None), 0)
        .read_to_end(&mut back)
        .unwrap();
    assert_eq!(back, data);

    back.clear();
    Lzma2Reader::new(&plain[..], DICT, None).read_to_end(&mut back).unwrap();
    assert_eq!(back, data);
}

#[test]
fn ppmd7_round_trips_at_order_6_without_an_end_marker() {
    use ppmd_rust::{Ppmd7Decoder, Ppmd7Encoder};

    const ORDER: u32 = 6;
    const MEM: u32 = 16 << 20;
    let data = mixed();

    let mut enc = Ppmd7Encoder::new(Vec::new(), ORDER, MEM).unwrap();
    enc.write_all(&data).unwrap();
    let packed = enc.finish(false).unwrap();
    assert!(packed.len() < data.len());

    // No end marker: the decoded length ends the stream.
    let dec = Ppmd7Decoder::new(&packed[..], ORDER, MEM).unwrap();
    let mut back = Vec::new();
    dec.take(data.len() as u64).read_to_end(&mut back).unwrap();
    assert_eq!(back, data);
}

#[test]
fn blake3_hashes_whole_and_streamed_input_alike() {
    assert_eq!(
        blake3::hash(b"").to_hex().as_str(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    let data = mixed();
    let mut hasher = blake3::Hasher::new();
    for piece in data.chunks(65_536) {
        hasher.update(piece);
    }
    assert_eq!(hasher.finalize(), blake3::hash(&data));
    assert_eq!(compurr_format::hash128(&data)[..], blake3::hash(&data).as_bytes()[..16]);
}
