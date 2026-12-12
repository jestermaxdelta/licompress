//! Golden archives (docs/FORMAT.md, "Compatibility"): `testdata/golden/v1/*.purr` were written by
//! Compurr 0.1.0 and must extract bit for bit, with their times and attributes, in every later
//! version. The sources are rebuilt here from fixed generators, so the test needs nothing else.
//!
//! The archives are frozen once 0.1.0 is released. Until then, when the sources below change,
//! write them again from the repository root (PowerShell, then Git Bash):
//!
//! ```text
//! $env:COMPURR_GOLDEN_WRITE = "1"; cargo test --locked -p compurr-core --features failpoints --test golden -- --ignored write_golden_archives
//! COMPURR_GOLDEN_WRITE=1 cargo test --locked -p compurr-core --features failpoints --test golden -- --ignored write_golden_archives
//! ```
//!
//! The `failpoints` feature is needed for `discard.purr`, whose middle file fails to read halfway.
//!
//! `big-wave1.purr` is never rewritten: the build before the 16 MiB cut of LZMA2 chunks wrote it
//! from the sources of `big.purr` (`purr c --threads 1` on the file that
//! `COMPURR_GOLDEN_SOURCES=<folder>` makes the writer test leave in `<folder>\big.purr`), and it
//! stands for every archive written before that cut.

mod common;

use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::{Tmp, set_attributes};
use compurr_core::format::{Codec, DISCARD, Transform};
use compurr_core::*;

const READONLY: u32 = 0x1;
const HIDDEN: u32 = 0x2;
/// 2024-01-02 03:04:05 UTC as a FILETIME, the first time stamp the sources get.
const T0: u64 = 133_486_334_450_000_000;

fn golden_dir() -> PathBuf {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    crates.parent().unwrap().join("testdata").join("golden").join("v1")
}

/// xorshift bytes; frozen with the archives.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

/// Word text; frozen with the archives.
fn words(len: usize, seed: u64) -> Vec<u8> {
    const WORDS: [&str; 24] = [
        "the", "cat", "sat", "on", "a", "warm", "loaf", "of", "bread", "and", "purred", "softly",
        "while", "rain", "fell", "over", "the", "quiet", "town", "every", "morning", "baker",
        "opened", "shop",
    ];
    let r = noise(len + 16, seed);
    let mut out = Vec::with_capacity(len + 16);
    let mut i = 0;
    while out.len() < len {
        out.extend_from_slice(WORDS[r[i] as usize % WORDS.len()].as_bytes());
        out.push(if r[i + 1].is_multiple_of(13) { b'\n' } else { b' ' });
        i += 2;
    }
    out.truncate(len);
    out
}

/// A table of little-endian records: compressible, not text.
fn table(records: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..records {
        out.extend_from_slice(&(i * 3).to_le_bytes());
        out.extend_from_slice(&((i % 17) as u16).to_le_bytes());
        out.extend_from_slice(&[0, (i % 5) as u8]);
    }
    out
}

/// A PE head for x86-64 followed by code-like bytes with CALL rel32 instructions.
fn pe(len: usize) -> Vec<u8> {
    let mut h = vec![0u8; 256];
    h[..2].copy_from_slice(b"MZ");
    h[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    h[0x80..0x84].copy_from_slice(b"PE\0\0");
    h[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
    let r = noise(len, 77);
    let mut i = 0;
    while h.len() < len {
        let at = h.len() as u32;
        let target = 0x1000 + u32::from(r[i] % 64) * 0x40;
        h.extend_from_slice(&[0x48, 0x89, 0xC8 | (r[i + 1] % 8), 0xE8]);
        h.extend_from_slice(&target.wrapping_sub(at + 8).to_le_bytes());
        i += 2;
    }
    h.truncate(len);
    h
}

/// A PE head for x86-64 and then zeros with a counter every 64 KiB: an executable of more than
/// one 16 MiB LZMA2 chunk that packs into a few kilobytes.
fn big_exe() -> Vec<u8> {
    let mut b = pe(256);
    b.resize((16 << 20) + 300_000, 0);
    for (i, at) in (65_536..b.len()).step_by(65_536).enumerate() {
        b[at..at + 4].copy_from_slice(&(i as u32).to_le_bytes());
    }
    b
}

/// 16-bit stereo PCM at 44.1 kHz: two tones and a little noise.
fn wav(frames: u32) -> Vec<u8> {
    let data_len = frames * 4;
    let mut w = b"RIFF".to_vec();
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt \x10\0\0\0");
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&44_100u32.to_le_bytes());
    w.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
    w.extend_from_slice(&4u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    let r = noise(frames as usize * 2, 5);
    for i in 0..frames as usize {
        // Integer-only waveforms, so every machine makes the same bytes.
        let saw = ((i * 440 * 2 * 1000 / 44_100) % 2000) as i32 - 1000;
        let tri = (((i * 660 * 4 * 800 / 44_100) % 3200) as i32 - 1600).abs() - 800;
        let left = saw * 8 + i32::from(r[2 * i] % 16) - 8;
        let right = tri * 8 + i32::from(r[2 * i + 1] % 16) - 8;
        w.extend_from_slice(&(left as i16).to_le_bytes());
        w.extend_from_slice(&(right as i16).to_le_bytes());
    }
    w
}

/// One node of a source tree.
enum Node {
    Dir(&'static str, u32, Vec<Node>),
    File(&'static str, u32, Vec<u8>),
}

use Node::{Dir, File};

/// The sources of every golden archive: (archive name, profile, top-level nodes, nodes left out
/// because their read fails under `failpoints`).
fn cases() -> Vec<(&'static str, Profile, Vec<Node>, Vec<&'static str>)> {
    let mixed = || {
        vec![Dir(
            "Mixed",
            0,
            vec![
                File("readme.txt", READONLY, words(40_000, 1)),
                File(".settings", HIDDEN, words(300, 2)),
                File("empty.txt", 0, Vec::new()),
                File("na\u{ef}ve \u{65e5}\u{672c}.txt", 0, words(2_000, 3)),
                Dir("empty folder", HIDDEN, Vec::new()),
                Dir(
                    "data",
                    0,
                    vec![
                        File("noise.bin", 0, noise(66_000, 4)),
                        File("table.bin", 0, table(4_000)),
                    ],
                ),
                Dir("bin", 0, vec![File("tool.exe", 0, pe(30_000))]),
            ],
        )]
    };
    vec![
        ("empty.purr", Profile::Balanced, vec![Dir("Empty", 0, Vec::new())], vec![]),
        ("text.purr", Profile::Balanced, vec![File("notes.txt", 0, words(60_000, 6))], vec![]),
        ("mixed.purr", Profile::Balanced, mixed(), vec![]),
        ("mixed-light.purr", Profile::Light, mixed(), vec![]),
        (
            "dedup.purr",
            Profile::Balanced,
            vec![Dir(
                "Dedup",
                0,
                vec![
                    File("a.txt", 0, words(20_000, 7)),
                    File("b.txt", 0, words(20_000, 7)),
                    Dir("c", 0, vec![File("a copy.txt", READONLY, words(20_000, 7))]),
                    File("d.bin", 0, table(1_000)),
                ],
            )],
            vec![],
        ),
        (
            "discard.purr",
            Profile::Balanced,
            vec![Dir(
                "Discard",
                0,
                vec![
                    File("a.txt", 0, words(30_000, 8)),
                    File("b failread-20000.txt", 0, words(50_000, 9)),
                    File("c.txt", 0, words(30_000, 10)),
                ],
            )],
            vec!["b failread-20000.txt"],
        ),
        ("wav.purr", Profile::Balanced, vec![File("tone.wav", 0, wav(22_050))], vec![]),
        // Eight typed extents in one STORE chunk: what the decoder takes side by side.
        (
            "wavs.purr",
            Profile::Balanced,
            vec![Dir(
                "Wavs",
                0,
                (0..8).map(|i| File(WAV_NAMES[i], 0, wav(1_500 + 250 * i as u32))).collect(),
            )],
            vec![],
        ),
        // One executable just over 16 MiB: two LZMA2 chunks.
        ("big.purr", Profile::Balanced, vec![File("big.exe", 0, big_exe())], vec![]),
    ]
}

const WAV_NAMES: [&str; 8] =
    ["1.wav", "2.wav", "3.wav", "4.wav", "5.wav", "6.wav", "7.wav", "8.wav"];

/// Archives that are only ever read: (archive, the case whose sources it holds).
const DECODE_ONLY: [(&str, &str); 1] = [("big-wave1.purr", "big.purr")];

fn filetime(t: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_nanos((t - 116_444_736_000_000_000) * 100)
}

fn set_mtime(path: &Path, t: u64) {
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap();
    f.set_modified(filetime(t)).unwrap();
}

/// Writes `nodes` under `dir`, then fixed times (children first), then attributes. Leaves out the
/// names in `skip`. Returns the next time stamp.
fn build(dir: &Path, nodes: &[Node], skip: &[&str], mut t: u64) -> u64 {
    for node in nodes {
        match node {
            File(name, attrs, bytes) => {
                if skip.contains(name) {
                    // Same time stamps for the rest as when it was there.
                    t += 10_000_000;
                    continue;
                }
                let p = dir.join(name);
                std::fs::write(&p, bytes).unwrap();
                set_mtime(&p, t);
                if *attrs != 0 {
                    set_attributes(&p, *attrs);
                }
            }
            Dir(name, attrs, children) => {
                let p = dir.join(name);
                std::fs::create_dir(&p).unwrap();
                t = build(&p, children, skip, t + 10_000_000);
                set_mtime(&p, t);
                if *attrs != 0 {
                    set_attributes(&p, *attrs);
                }
            }
        }
        t += 10_000_000;
    }
    t
}

/// (relative path, attribute bits 0..3, mtime, bytes or None for a folder), sorted by path.
type Listing = Vec<(PathBuf, u32, u64, Option<Vec<u8>>)>;

fn listing(root: &Path) -> Listing {
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir).unwrap() {
            let p = item.unwrap().path();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            let rel = p.strip_prefix(root).unwrap().to_owned();
            let bits = meta.file_attributes() & 7;
            if meta.is_dir() {
                out.push((rel, bits, meta.last_write_time(), None));
                stack.push(p);
            } else {
                out.push((rel, bits, meta.last_write_time(), Some(std::fs::read(&p).unwrap())));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn serial() -> Options {
    Options { threads: 1, ..Options::default() }
}

#[test]
#[ignore]
fn write_golden_archives() {
    if std::env::var_os("COMPURR_GOLDEN_WRITE").is_none() {
        eprintln!("set COMPURR_GOLDEN_WRITE=1 to write testdata/golden/v1");
        return;
    }
    if cfg!(not(feature = "failpoints")) {
        panic!("discard.purr needs --features failpoints");
    }
    // Only the sources, kept: for writing an archive with another build.
    if let Some(dir) = std::env::var_os("COMPURR_GOLDEN_SOURCES") {
        for (name, _, nodes, _) in cases() {
            let dir = Path::new(&dir).join(name);
            std::fs::create_dir_all(&dir).unwrap();
            build(&dir, &nodes, &[], T0);
        }
        return;
    }
    let out = golden_dir();
    std::fs::create_dir_all(&out).unwrap();
    for (name, profile, nodes, _) in cases() {
        let t = Tmp::new("golden-src");
        build(&t.0, &nodes, &[], T0);
        let inputs: Vec<PathBuf> = nodes
            .iter()
            .map(|n| match n {
                Dir(n, ..) | File(n, ..) => t.join(n),
            })
            .collect();
        let target = out.join(name);
        let _ = std::fs::remove_file(&target);
        let o = Options { profile, ..serial() };
        let s = compress(&inputs, &Dest::File(target.clone()), &o, &Control::new()).unwrap();
        assert_eq!(s.output, target);
    }
}

#[test]
fn golden_archives_extract_bit_for_bit() {
    let dir = golden_dir();
    let all = cases();
    // Every case, and after it the read-only archives that hold the same sources.
    let mut archives = Vec::new();
    for case in &all {
        archives.push((case.0, case));
        archives.extend(DECODE_ONLY.iter().filter(|d| d.1 == case.0).map(|d| (d.0, case)));
    }
    for (name, (_, _, nodes, skip)) in archives {
        let archive = dir.join(name);
        assert!(archive.is_file(), "{} is missing", archive.display());
        let t = Tmp::new("golden");
        let want = t.join("want");
        std::fs::create_dir(&want).unwrap();
        build(&want, nodes, skip, T0);

        let ctl = Control::new();
        test(&archive, &Options::default(), &ctl).unwrap_or_else(|e| panic!("{name}: {e}"));
        let x = extract(&archive, &Dest::Dir(t.join("got")), &Options::default(), &ctl)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(x.warnings.is_empty(), "{name}: {:?}", x.warnings);
        // A single top-level entry is published as itself; several go into a folder.
        let got = if nodes.len() == 1 { t.join("got") } else { x.output.clone() };
        assert_eq!(listing(&got), listing(&want), "{name}");
        // The per-chunk decoder gives the same files.
        let s =
            salvage(&archive, &Dest::Dir(t.join("salvaged")), &Options::default(), &ctl).unwrap();
        assert!(s.warnings.is_empty(), "{name}: {:?}", s.warnings);
        let a: Vec<_> = listing(&s.output).into_iter().map(|(p, _, _, b)| (p, b)).collect();
        let b: Vec<_> = listing(&want).into_iter().map(|(p, _, _, b)| (p, b)).collect();
        assert_eq!(a, b, "{name} salvaged");
    }
}

/// Each archive carries what it is there for.
#[test]
fn golden_archives_cover_every_codec_and_feature() {
    let dir = golden_dir();
    let index = |name: &str| list(&dir.join(name)).unwrap();
    let codecs = |name: &str| index(name).chunks.iter().map(|c| c.codec.id()).collect::<Vec<_>>();
    let transforms = |name: &str| {
        index(name)
            .chunks
            .iter()
            .flat_map(|c| c.extents.iter().map(|e| e.transform))
            .collect::<Vec<_>>()
    };
    let empty = index("empty.purr");
    assert_eq!((empty.entries.len(), empty.chunks.len()), (1, 0));
    let mixed = codecs("mixed.purr");
    for id in [
        Codec::Store.id(),
        Codec::Lzma2 { dict_size: 0 }.id(),
        Codec::Ppmd7 { order: 0, mem_size: 0 }.id(),
    ] {
        assert!(mixed.contains(&id), "mixed.purr codecs {mixed:?}");
    }
    assert!(transforms("mixed.purr").contains(&Transform::BcjX86));
    assert!(codecs("mixed-light.purr").contains(&Codec::Zstd { window_log: 0 }.id()));
    assert!(index("dedup.purr").entries.iter().filter(|e| e.dup_of.is_some()).count() == 2);
    let discard = index("discard.purr");
    assert!(discard.chunks.iter().flat_map(|c| &c.extents).any(|e| e.entry == DISCARD));
    assert!(transforms("wav.purr").contains(&Transform::PcmFlac));
    let wavs = index("wavs.purr");
    let side_by_side = |c: &format::Chunk| c.extents.iter().all(|e| e.transform.is_typed());
    assert!(wavs.chunks.iter().any(|c| c.extents.len() == 8 && side_by_side(c)));
    // The 16 MiB cut: two LZMA2 chunks today, one chunk in the archive written before it.
    let lzma2 = |name: &str| {
        index(name)
            .chunks
            .iter()
            .filter(|c| matches!(c.codec, Codec::Lzma2 { .. }))
            .map(|c| c.dec_len)
            .collect::<Vec<_>>()
    };
    assert_eq!(lzma2("big.purr"), [16 << 20, 300_000]);
    assert_eq!(lzma2("big-wave1.purr"), [(16 << 20) + 300_000]);
    let total: u64 =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().metadata().unwrap().len()).sum();
    assert!(total < 400_000, "golden set is {total} bytes");
}
