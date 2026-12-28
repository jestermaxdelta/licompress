//! Crate-level tests. Round trips reach every route through the switch-free planner `plan_any`,
//! so flipping a ship-gate switch in `routes.rs` leaves them green. A counting global allocator
//! (per thread, so parallel tests do not disturb each other) measures the real peak of every
//! `encode` and `decode` call against the route's own estimate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

use crate::*;

struct Counting;

thread_local! {
    static LIVE: Cell<u64> = const { Cell::new(0) };
    static PEAK: Cell<u64> = const { Cell::new(0) };
    /// Live bytes this thread may reach; an allocation past it fails (see `cap_above_live`).
    static CAP: Cell<u64> = const { Cell::new(u64::MAX) };
}

/// Counts `n` more live bytes, or refuses them when they would pass the thread's cap.
fn grow(n: u64) -> bool {
    LIVE.try_with(|l| {
        let v = l.get() + n;
        if v > CAP.try_with(Cell::get).unwrap_or(u64::MAX) {
            return false;
        }
        l.set(v);
        let _ = PEAK.try_with(|p| p.set(p.get().max(v)));
        true
    })
    .unwrap_or(true)
}

fn shrink(n: u64) {
    let _ = LIVE.try_with(|l| l.set(l.get().saturating_sub(n)));
}

// SAFETY: forwards to the system allocator; the counters are plain thread-local cells. A refused
// allocation returns null, which `GlobalAlloc` allows (realloc then leaves the old block alone).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !grow(layout.size() as u64) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !grow(layout.size() as u64) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        shrink(layout.size() as u64);
        unsafe { System.dealloc(ptr, layout) }
    }

    /// Counted as a fresh allocation followed by a free, so a moving realloc's moment with both
    /// buffers alive is part of the peak.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !grow(new_size as u64) {
            return std::ptr::null_mut();
        }
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        shrink(layout.size() as u64);
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Runs `f` and returns its result with the peak of bytes it allocated on this thread on top of
/// what was live when it started.
pub(crate) fn peak_of<T>(f: impl FnOnce() -> T) -> (T, u64) {
    let start = LIVE.with(Cell::get);
    PEAK.with(|p| p.set(start));
    let r = f();
    (r, PEAK.with(Cell::get) - start)
}

/// Runs `f` with this thread allowed `extra` bytes above what is live now; an allocation past
/// that fails, and Rust then aborts the process unless the caller used `try_reserve`. Only for
/// tests that run in a child process (`deflate::tests::corrections_child`).
#[cfg(feature = "deflate")]
pub(crate) fn cap_above_live<T>(extra: u64, f: impl FnOnce() -> T) -> T {
    CAP.with(|c| c.set(LIVE.with(Cell::get).saturating_add(extra)));
    let r = f();
    CAP.with(|c| c.set(u64::MAX));
    r
}

/// CPU seconds (user plus kernel) the calling thread has used so far. Windows charges CPU time
/// in clock ticks of 15.6 ms, so only sums over many calls or long calls mean anything.
#[cfg(windows)]
pub(crate) fn cpu_seconds() -> f64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> isize;
        fn GetThreadTimes(
            thread: isize,
            creation: *mut u64,
            exit: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
    }
    // Each time is a FILETIME: 100 ns units as two little-endian u32, read here as one u64.
    let (mut creation, mut exit, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the four pointers are valid for writes of 8 bytes and the pseudo handle of the
    // current thread needs no closing.
    let ok = unsafe {
        GetThreadTimes(GetCurrentThread(), &mut creation, &mut exit, &mut kernel, &mut user)
    };
    assert_ne!(ok, 0, "GetThreadTimes failed");
    (kernel + user) as f64 / 1e7
}

/// Elsewhere the harness has no thread CPU clock and reports 0.
#[cfg(not(windows))]
pub(crate) fn cpu_seconds() -> f64 {
    0.0
}

pub(crate) fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/fixtures")
}

pub(crate) fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

pub(crate) fn all_fixtures() -> Vec<(String, Vec<u8>)> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n != ".gitkeep")
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let data = fixture(&n);
            (n, data)
        })
        .collect()
}

pub(crate) fn class_of(data: &[u8]) -> FileClass {
    sniff(&data[..data.len().min(SNIFF_LEN)], data.len() as u64)
}

/// What one unit did in a round trip.
#[derive(Debug)]
pub(crate) struct Trip {
    pub unit: Unit,
    pub blob_len: Option<usize>,
}

/// Plans with the switch-free planner, encodes every unit, decodes every blob with exactly its
/// `dec_mem` as the limit, compares bytes and checks both memory estimates against the counted
/// peaks (raw input and blob counted as part of the call, as the estimates promise).
pub(crate) fn round_trip(name: &str, data: &[u8]) -> Vec<Trip> {
    round_trip_within(name, data, u64::MAX)
}

/// `round_trip` with the units planned under `max_unit_mem`.
pub(crate) fn round_trip_within(name: &str, data: &[u8], max_unit_mem: u64) -> Vec<Trip> {
    let class = class_of(data);
    let units = plan_any(class, &SliceSource(data), max_unit_mem);
    let mut end = 0;
    let mut trips = Vec::new();
    for unit in units {
        assert!(unit.offset >= end, "{name}: units overlap or are unsorted");
        assert!((1..=UNIT_MAX).contains(&unit.len), "{name}: unit length");
        assert!(unit.transform.is_typed(), "{name}: unit transform");
        end = unit.offset + unit.len;
        assert!(end <= data.len() as u64, "{name}: unit past the end");
        let raw = &data[unit.offset as usize..end as usize];
        let (enc, enc_peak) = peak_of(|| encode(&unit, raw, Effort::Full, false));
        let enc_peak = enc_peak + raw.len() as u64;
        assert!(
            enc_peak <= unit.enc_mem,
            "{name}: encode peak {enc_peak} over the estimate {}",
            unit.enc_mem
        );
        let Some(enc) = enc else {
            trips.push(Trip { unit, blob_len: None });
            continue;
        };
        assert!(enc.blob.len() * 100 <= raw.len() * 99, "{name}: blob does not pay");
        let mut out = Vec::new();
        let (res, dec_peak) =
            peak_of(|| decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut out));
        res.unwrap_or_else(|e| panic!("{name}: decode at offset {}: {e}", unit.offset));
        assert!(out == raw, "{name}: round trip differs at offset {}", unit.offset);
        let dec_peak = dec_peak + enc.blob.len() as u64;
        assert!(
            dec_peak <= enc.dec_mem,
            "{name}: decode peak {dec_peak} over the estimate {}",
            enc.dec_mem
        );
        trips.push(Trip { unit, blob_len: Some(enc.blob.len()) });
    }
    trips
}

#[test]
fn slice_source_reads_inside_and_fails_outside() {
    let src = SliceSource(b"0123456789");
    assert_eq!(src.len(), 10);
    assert!(!src.is_empty());
    assert!(SliceSource(b"").is_empty());
    let mut buf = [0u8; 4];
    src.read_exact_at(6, &mut buf).unwrap();
    assert_eq!(&buf, b"6789");
    assert!(src.read_exact_at(7, &mut buf).is_err());
    assert!(src.read_exact_at(u64::MAX, &mut buf).is_err());
    src.read_exact_at(10, &mut []).unwrap();
}

#[test]
fn feature_bits() {
    let f = supported_features();
    assert_ne!(f & compurr_format::FEATURE_JPEG_LEPTON, 0);
    assert_ne!(f & compurr_format::FEATURE_PCM_FLAC, 0);
    assert_ne!(f & compurr_format::FEATURE_PIXELS, 0);
    assert_eq!(f & compurr_format::FEATURE_DEFLATE_PACK != 0, cfg!(feature = "deflate"));
    assert_eq!(f & compurr_format::FEATURE_TEST != 0, cfg!(feature = "fault-injection"));
}

#[test]
fn unknown_transforms_are_unsupported() {
    let mut out = vec![1];
    for t in [Transform::None, Transform::BcjX86, Transform::Delta { distance: 2 }] {
        assert!(matches!(
            decode(t, b"abc", 10, u64::MAX, &mut out),
            Err(TypedError::Unsupported(_))
        ));
        assert!(out.is_empty());
    }
    // Without the `deflate` feature the Deflate route cannot decode.
    assert_eq!(
        matches!(
            decode(Transform::DeflatePack, b"abc", 10, u64::MAX, &mut out),
            Err(TypedError::Unsupported(_))
        ),
        !cfg!(feature = "deflate")
    );
}

#[test]
fn jpeg_fixtures_round_trip() {
    for name in [
        "jpeg_baseline.jpg",
        "jpeg_progressive.jpg",
        "jpeg_gray.jpg",
        "jpeg_444_q95.jpg",
        "jpeg_optimized.jpg",
        "jpeg_truncated.jpg",
        "jpeg_trailing.jpg",
        "jpeg_restart.jpg",
    ] {
        let data = fixture(name);
        assert_eq!(class_of(&data), FileClass::Jpeg, "{name}");
        let trips = round_trip(name, &data);
        assert_eq!(trips.len(), 1, "{name}: one unit");
        assert_eq!((trips[0].unit.offset, trips[0].unit.len), (0, data.len() as u64));
        assert!(trips[0].blob_len.is_some(), "{name}: Lepton declined");
    }
    // CMYK: Lepton cannot code four components; encode declines.
    let cmyk = fixture("jpeg_cmyk.jpg");
    let trips = round_trip("jpeg_cmyk.jpg", &cmyk);
    assert!(trips.iter().all(|t| t.blob_len.is_none()));
}

/// A JPEG whose bytes lie mostly outside the image costs Lepton the most memory for its length
/// (it keeps them as they are, in several copies): a larger picture after the first, bytes that
/// do not compress after the image or in its header segments, and text, which Lepton shrinks so
/// that the decoder's estimate is checked too.
#[test]
fn jpeg_trailers_stay_inside_the_estimates() {
    // Just over a power of two, where a buffer grown by doubling has the most spare room.
    const N: usize = (1 << 21) + 64;
    let first = fixture("jpeg_gray.jpg");
    let larger = fixture("jpeg_444_q95.jpg");
    assert!(larger.len() > first.len());
    let mut rng = Rng(0x7A11);
    let noise: Vec<u8> = (0..N).map(|_| rng.next() as u8).collect();
    let line = b"<x:xmpmeta attr='value'>lorem ipsum dolor</x:xmpmeta>
";
    let text: Vec<u8> = line.iter().copied().cycle().take(N).collect();
    let mut in_header = first[..2].to_vec();
    for segment in noise.chunks(65533) {
        in_header.extend([0xFF, 0xE2]);
        in_header.extend((segment.len() as u16 + 2).to_be_bytes());
        in_header.extend(segment);
    }
    in_header.extend(&first[2..]);
    for (name, data, coded) in [
        (
            "larger pictures after",
            [&first[..], &larger.repeat(N / larger.len() + 1)].concat(),
            true,
        ),
        ("text after", [&first[..], &text].concat(), true),
        ("noise after", [&first[..], &noise].concat(), false),
        ("noise in the header", in_header, false),
    ] {
        let trips = round_trip(name, &data);
        assert_eq!(trips.len(), 1, "{name}: one unit");
        assert_eq!(trips[0].blob_len.is_some(), coded, "{name}");
    }
}

/// Fixtures of the Deflate family: (name, class, smallest number of accepted units).
#[cfg(feature = "deflate")]
const DEFLATE_FIXTURES: &[(&str, FileClass, usize)] = &[
    ("zip_mixed.zip", FileClass::Zip, 1),
    ("zip_zip64.zip", FileClass::Zip, 1),
    ("zip_descriptor.zip", FileClass::Zip, 1),
    ("office.docx", FileClass::Zip, 1),
    ("office.xlsx", FileClass::Zip, 1),
    ("office.pptx", FileClass::Zip, 1),
    ("png_idat_split.png", FileClass::Png, 1),
    ("png_bad_crc.png", FileClass::Png, 1),
    ("png_interlaced.png", FileClass::Png, 1),
    ("png_gray_level9.png", FileClass::Png, 1),
    ("png_screenshot.png", FileClass::Png, 0),
    ("gz_named.gz", FileClass::Gzip, 1),
    ("gz_multi.gz", FileClass::Gzip, 1),
    ("gz_fields.gz", FileClass::Gzip, 1),
    ("pdf_flate.pdf", FileClass::Pdf, 1),
];

#[cfg(feature = "deflate")]
#[test]
fn deflate_fixtures_round_trip() {
    for &(name, class, min_accepted) in DEFLATE_FIXTURES {
        let data = fixture(name);
        assert_eq!(class_of(&data), class, "{name}");
        let trips = round_trip(name, &data);
        let accepted = trips.iter().filter(|t| t.blob_len.is_some()).count();
        assert!(accepted >= min_accepted, "{name}: {accepted} of {} units accepted", trips.len());
    }
}

/// Measures real samples: `COMPURR_SAMPLES=<dir> cargo test --release -p compurr-typed --lib
/// measure_samples -- --ignored --nocapture`. One TSV row per file: class, raw bytes, typed
/// total (blobs plus LZMA2 of every byte outside an accepted unit), LZMA2 of the whole file,
/// units planned and accepted, the worst peak-to-estimate ratios, wall timings, peaks, and the
/// CPU seconds of this thread inside `encode` and `decode`. With `COMPURR_UNITS` set, one more
/// row per unit (`unit`, file, offset, raw, blob or 0, encode peak and estimate, decode peak and
/// estimate, all in bytes) for calibrating the estimates. `COMPURR_MAX_UNIT_MEM` (bytes) plans
/// under that limit instead of without one. Fails if a round trip differs, and
/// after the last file if any peak passed its estimate.
#[test]
#[ignore]
fn measure_samples() {
    use std::time::Instant;
    let Ok(dir) = std::env::var("COMPURR_SAMPLES") else {
        return;
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.is_file() && p.extension().is_none_or(|e| e != "json" && e != "log" && e != "txt")
        })
        .collect();
    files.sort();
    let per_unit = std::env::var_os("COMPURR_UNITS").is_some();
    let max_unit_mem =
        std::env::var("COMPURR_MAX_UNIT_MEM").ok().and_then(|v| v.parse().ok()).unwrap_or(u64::MAX);
    let mut over = Vec::new();
    println!(
        "file\tclass\traw\ttyped\tlzma2\tunits\taccepted\tenc_ratio\tdec_ratio\tenc_s\tdec_s\tenc_max_s\tdec_max_s\tenc_peak_mb\tdec_peak_mb\tenc_cpu_s\tdec_cpu_s"
    );
    for path in files {
        let data = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let class = class_of(&data);
        let units = plan_any(class, &SliceSource(&data), max_unit_mem);
        let (mut typed, mut accepted) = (0u64, 0);
        let (mut enc_ratio, mut dec_ratio) = (0f64, 0f64);
        let (mut enc_s, mut dec_s, mut enc_max, mut dec_max) = (0f64, 0f64, 0f64, 0f64);
        let (mut enc_peak_max, mut dec_peak_max) = (0u64, 0u64);
        let (mut enc_cpu, mut dec_cpu) = (0f64, 0f64);
        let mut generic: Vec<&[u8]> = Vec::new();
        let mut pos = 0usize;
        for unit in &units {
            let (start, end) = (unit.offset as usize, (unit.offset + unit.len) as usize);
            generic.push(&data[pos..start]);
            pos = end;
            let raw = &data[start..end];
            let (t, cpu) = (Instant::now(), cpu_seconds());
            let (enc, peak) = peak_of(|| encode(unit, raw, Effort::Full, false));
            let secs = t.elapsed().as_secs_f64();
            enc_cpu += cpu_seconds() - cpu;
            enc_s += secs;
            enc_max = enc_max.max(secs);
            let enc_peak = peak + raw.len() as u64;
            enc_peak_max = enc_peak_max.max(enc_peak);
            enc_ratio = enc_ratio.max(enc_peak as f64 / unit.enc_mem as f64);
            let Some(enc) = enc else {
                if per_unit {
                    println!(
                        "unit\t{name}\t{start}\t{}\t0\t{enc_peak}\t{}\t0\t0",
                        raw.len(),
                        unit.enc_mem
                    );
                }
                generic.push(raw);
                continue;
            };
            let mut out = Vec::new();
            let (t, cpu) = (Instant::now(), cpu_seconds());
            let (res, peak) =
                peak_of(|| decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut out));
            let secs = t.elapsed().as_secs_f64();
            dec_cpu += cpu_seconds() - cpu;
            res.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(out == raw, "{name}: round trip differs");
            dec_s += secs;
            dec_max = dec_max.max(secs);
            let peak = peak + enc.blob.len() as u64;
            dec_peak_max = dec_peak_max.max(peak);
            dec_ratio = dec_ratio.max(peak as f64 / enc.dec_mem as f64);
            if per_unit {
                println!(
                    "unit\t{name}\t{start}\t{}\t{}\t{enc_peak}\t{}\t{peak}\t{}",
                    raw.len(),
                    enc.blob.len(),
                    unit.enc_mem,
                    enc.dec_mem
                );
            }
            typed += enc.blob.len() as u64;
            accepted += 1;
        }
        generic.push(&data[pos..]);
        let rest: usize = generic.iter().map(|g| g.len()).sum();
        if rest > 0 {
            typed += crate::body::lzma2_encode(
                &generic,
                crate::body::preset6(crate::body::log2_for(rest as u64, 16, 22)),
                &[],
                rest + rest / 8 + 4096,
            )
            .unwrap()
            .len() as u64;
        }
        let whole = crate::body::lzma2_encode(
            &[&data],
            crate::body::preset6(crate::body::log2_for(data.len() as u64, 16, 22)),
            &[],
            data.len() + data.len() / 8 + 4096,
        )
        .unwrap()
        .len();
        println!(
            "{name}\t{class:?}\t{}\t{typed}\t{whole}\t{}\t{accepted}\t{enc_ratio:.3}\t{dec_ratio:.3}\t{enc_s:.2}\t{dec_s:.2}\t{enc_max:.2}\t{dec_max:.2}\t{:.1}\t{:.1}\t{enc_cpu:.3}\t{dec_cpu:.3}",
            data.len(),
            units.len(),
            enc_peak_max as f64 / 1048576.0,
            dec_peak_max as f64 / 1048576.0,
        );
        if enc_ratio > 1.0 || dec_ratio > 1.0 {
            over.push(name);
        }
    }
    assert!(over.is_empty(), "a peak passed its estimate: {over:?}");
}

#[test]
fn wav_fixtures_round_trip() {
    for name in [
        "wav_s16_stereo.wav",
        "wav_u8_mono.wav",
        "wav_s24_stereo.wav",
        "wav_s16_mono.wav",
        "wav_extra_chunks.wav",
        "wav_odd_length.wav",
    ] {
        let data = fixture(name);
        assert_eq!(class_of(&data), FileClass::Wav, "{name}");
        let trips = round_trip(name, &data);
        assert_eq!(trips.len(), 1, "{name}: one unit");
        assert!(trips[0].blob_len.is_some(), "{name}: FLAC declined");
        // The unit is whole sample frames inside the data chunk.
        let align = u64::from(wav_block_align(&data).unwrap());
        assert_eq!(trips[0].unit.len % align, 0, "{name}");
    }
}

#[test]
fn raster_fixtures_round_trip() {
    for name in ["bmp_24.bmp", "bmp_32_topdown.bmp", "bmp_24_large.bmp", "ppm_p6.ppm", "pgm_p5.pgm"]
    {
        let data = fixture(name);
        assert_eq!(class_of(&data), FileClass::Raster, "{name}");
        let trips = round_trip(name, &data);
        assert_eq!(trips.len(), 1, "{name}: one unit");
        assert!(trips[0].blob_len.is_some(), "{name}: PIXELS declined");
    }
}

#[test]
fn pixels_decline_non_zero_row_padding() {
    let mut data = fixture("bmp_24.bmp");
    let unit = plan_any(FileClass::Raster, &SliceSource(&data), u64::MAX).remove(0);
    // bmp_24 is 13 pixels wide: 39 bytes of pixels, then one pad byte per row.
    data[unit.offset as usize + 39] = 7;
    let raw = &data[unit.offset as usize..(unit.offset + unit.len) as usize];
    assert!(encode(&unit, raw, Effort::Full, false).is_none());
}

/// Each ship-gate switch in `routes.rs` gates public `plan` for its route: units come back
/// exactly when the switch is on (and the route is built), while `plan_any` ignores switches.
#[test]
fn switches_gate_public_plan() {
    let deflate = cfg!(feature = "deflate");
    for (name, class, switch, built) in [
        ("jpeg_baseline.jpg", FileClass::Jpeg, routes::JPEG, true),
        ("zip_mixed.zip", FileClass::Zip, routes::ZIP, deflate),
        ("png_idat_split.png", FileClass::Png, routes::PNG, deflate),
        ("gz_named.gz", FileClass::Gzip, routes::GZIP, deflate),
        ("pdf_flate.pdf", FileClass::Pdf, routes::PDF, deflate),
        ("wav_s16_stereo.wav", FileClass::Wav, routes::PCM, true),
        ("bmp_24.bmp", FileClass::Raster, routes::PIXELS, true),
    ] {
        let data = fixture(name);
        let src = SliceSource(&data);
        assert_eq!(!plan_any(class, &src, u64::MAX).is_empty(), built, "{name}");
        assert_eq!(
            !plan(class, &src, u64::MAX, Effort::Full).is_empty(),
            switch && built,
            "{name}"
        );
    }
}

#[test]
fn fast_keeps_audio_pictures_and_small_photos_and_leaves_pdf_generic() {
    for (name, class, enabled) in [
        ("jpeg_baseline.jpg", FileClass::Jpeg, routes::JPEG),
        ("wav_s16_stereo.wav", FileClass::Wav, routes::PCM),
        ("bmp_24.bmp", FileClass::Raster, routes::PIXELS),
        ("pdf_flate.pdf", FileClass::Pdf, false),
    ] {
        let data = fixture(name);
        let units = plan(class, &SliceSource(&data), 200 << 20, Effort::Fast);
        assert_eq!(!units.is_empty(), enabled, "{name}");
    }
    let mut jpeg = fixture("jpeg_baseline.jpg");
    jpeg.resize((32 << 10) + 1, 0);
    assert!(plan(FileClass::Jpeg, &SliceSource(&jpeg), u64::MAX, Effort::Fast).is_empty());
}

/// No unit needs more than `max_unit_mem`: a unit that would is left out.
#[test]
fn plans_stay_under_max_unit_mem() {
    for (name, data) in all_fixtures() {
        let class = class_of(&data);
        let src = SliceSource(&data);
        let full = plan_any(class, &src, u64::MAX);
        let Some(biggest) = full.iter().map(|u| u.enc_mem).max() else {
            continue;
        };
        for max in [biggest, biggest - 1, biggest / 2, 0] {
            let mut end = 0;
            for u in plan_any(class, &src, max) {
                assert!(u.enc_mem <= max, "{name}: unit over max_unit_mem {max}");
                assert!(u.offset >= end, "{name}: units overlap or are unsorted");
                end = u.offset + u.len;
            }
        }
        // gzip and PDF shrink their plain budget to fit instead; ZIP regroups its members.
        if full.len() == 1 && !matches!(class, FileClass::Gzip | FileClass::Pdf | FileClass::Zip) {
            assert!(plan_any(class, &src, biggest - 1).is_empty(), "{name}");
        }
    }
}

/// A `mem_limit` below what a blob needs is refused with `Limit`, and the refusal allocates
/// no more than the limit. One below the estimate may still decode (JPEG rounds its
/// coefficient budget), but then within the limit.
#[test]
fn decode_refuses_limits_below_the_need() {
    let mut names = vec![
        "jpeg_baseline.jpg",
        "jpeg_progressive.jpg",
        "wav_s16_stereo.wav",
        "bmp_24_large.bmp",
        "pgm_p5.pgm",
    ];
    if cfg!(feature = "deflate") {
        names.extend(["zip_mixed.zip", "png_idat_split.png", "gz_named.gz", "pdf_flate.pdf"]);
    }
    for name in names {
        let data = fixture(name);
        let (unit, enc) = plan_any(class_of(&data), &SliceSource(&data), u64::MAX)
            .into_iter()
            .find_map(|u| {
                let enc = encode(
                    &u,
                    &data[u.offset as usize..(u.offset + u.len) as usize],
                    Effort::Full,
                    false,
                )?;
                Some((u, enc))
            })
            .unwrap_or_else(|| panic!("{name}: no unit encodes"));
        for limit in [0, enc.dec_mem / 2, enc.dec_mem - 1] {
            let mut out = Vec::new();
            let (res, peak) =
                peak_of(|| decode(unit.transform, &enc.blob, unit.len, limit, &mut out));
            match res {
                Err(TypedError::Limit(_)) => {
                    assert!(peak <= limit, "{name}: refusing {limit} allocated {peak}")
                }
                Ok(()) if limit == enc.dec_mem - 1 => {
                    assert!(peak + enc.blob.len() as u64 <= limit, "{name}: over {limit}")
                }
                other => panic!("{name}: mem_limit {limit} of {}: {other:?}", enc.dec_mem),
            }
        }
    }
}

// ------------------------------------------------------------------------------ mutation tests

/// Mutated units per route through `encode`, and as many mutated blobs through `decode`.
pub(crate) const FUZZ_CASES: usize = 10_000;
/// What a mutation-test call may allocate above its estimate or `mem_limit`.
pub(crate) const FUZZ_SLACK: u64 = 1 << 20;
/// `max_unit_mem` for planning mutated files.
const FUZZ_MAX_UNIT_MEM: u64 = 1 << 30;

/// xorshift64*, so every run mutates the same way.
pub(crate) struct Rng(pub u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    /// A position in `0..len`, half the time inside the first 64 bytes where headers live.
    fn pos(&mut self, len: usize) -> usize {
        let span = if self.below(2) == 0 { len.min(64) } else { len };
        self.below(span)
    }
}

/// One random mutation: flipped bits, a field overwritten with an extreme value or random
/// bytes, a cut, a removed range or appended bytes.
pub(crate) fn mutate(rng: &mut Rng, data: &[u8]) -> Vec<u8> {
    let mut m = data.to_vec();
    let len = m.len();
    match rng.below(6) {
        0 => {
            for _ in 0..1 + rng.below(4) {
                let i = rng.pos(len);
                if let Some(b) = m.get_mut(i) {
                    *b ^= 1 << rng.below(8);
                }
            }
        }
        1 => {
            let i = rng.pos(len);
            let v = [0u8, 0xFF, 0x7F, 0x80][rng.below(4)];
            let n = 1 + rng.below(4);
            m.iter_mut().skip(i).take(n).for_each(|b| *b = v);
        }
        2 => {
            let bytes = rng.next().to_le_bytes();
            let i = rng.pos(len);
            m.iter_mut().skip(i).zip(bytes).for_each(|(b, v)| *b = v);
        }
        3 => m.truncate(rng.below(len)),
        4 => {
            let i = rng.pos(len);
            let n = rng.below(len - i.min(len) + 1).min(256);
            m.drain(i.min(len)..(i + n).min(len));
        }
        _ => {
            for _ in 0..1 + rng.below(64) {
                m.push(rng.next() as u8);
            }
        }
    }
    m
}

thread_local! {
    static CATCHING: Cell<bool> = const { Cell::new(false) };
    static PANIC_IN_CRATE: Cell<bool> = const { Cell::new(false) };
    static PANIC_AT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Where the last caught dependency panic was raised.
pub(crate) fn last_panic_site() -> String {
    PANIC_AT.with(|p| p.borrow().clone())
}

/// Runs `f`, catching a panic: None after one. A panic raised in this crate's own source fails
/// the test; one raised inside a dependency is only counted by the caller.
pub(crate) fn guarded<T>(what: &str, f: impl FnOnce() -> T) -> Option<T> {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !CATCHING.with(Cell::get) {
                return default(info);
            }
            let at = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
            let ours = at.as_ref().is_some_and(|f| f.contains("compurr-typed"));
            PANIC_IN_CRATE.with(|c| c.set(ours));
            PANIC_AT.with(|p| *p.borrow_mut() = at.unwrap_or_default());
            if ours {
                default(info);
            }
        }));
    });
    CATCHING.with(|c| c.set(true));
    PANIC_IN_CRATE.with(|c| c.set(false));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    CATCHING.with(|c| c.set(false));
    assert!(!PANIC_IN_CRATE.with(Cell::get), "{what}: panic inside compurr-typed");
    r.ok()
}

#[derive(Debug, Default)]
struct FuzzStats {
    inputs: usize,
    units: usize,
    accepted: usize,
    blobs: usize,
    blobs_decoded: usize,
    plan_panics: usize,
    encode_panics: usize,
    decode_panics: usize,
    /// Where dependency panics were raised.
    panic_sites: std::collections::BTreeSet<String>,
}

impl FuzzStats {
    fn panicked(&mut self) {
        self.panic_sites.insert(last_panic_site());
    }
}

/// Mutated copies of the seed files through `plan_any` until `FUZZ_CASES` units have gone
/// through `encode` (an accepted blob must round-trip), then `FUZZ_CASES` mutated blobs of the
/// seeds through `decode` with the seed's `dec_mem` as the limit. Every call stays within its
/// estimate or limit plus `FUZZ_SLACK`. Dependency panics are counted and printed, never hidden.
fn fuzz_route(route: &str, class: FileClass, seeds: &[&str], seed: u64) -> FuzzStats {
    let seeds: Vec<Vec<u8>> = seeds.iter().map(|n| fixture(n)).collect();
    let mut blobs = Vec::new();
    for s in &seeds {
        for unit in plan_any(class, &SliceSource(s), u64::MAX) {
            let raw = &s[unit.offset as usize..(unit.offset + unit.len) as usize];
            if let Some(enc) = encode(&unit, raw, Effort::Full, false) {
                blobs.push((unit.transform, unit.len, enc));
            }
        }
    }
    assert!(!blobs.is_empty(), "{route}: no seed blob");
    let mut rng = Rng(seed);
    let mut st = FuzzStats::default();
    let mut case = 0;
    while st.units < FUZZ_CASES {
        assert!(case < 10 * FUZZ_CASES, "{route}: too few mutated inputs plan a unit");
        let input = mutate(&mut rng, &seeds[case % seeds.len()]);
        case += 1;
        st.inputs += 1;
        let Some(units) =
            guarded(route, || plan_any(class, &SliceSource(&input), FUZZ_MAX_UNIT_MEM))
        else {
            st.plan_panics += 1;
            st.panicked();
            continue;
        };
        let mut end = 0;
        for unit in &units {
            assert!(unit.offset >= end && unit.enc_mem <= FUZZ_MAX_UNIT_MEM, "{route} {case}");
            end = unit.offset + unit.len;
            let raw = &input[unit.offset as usize..end as usize];
            st.units += 1;
            let (enc, peak) = peak_of(|| guarded(route, || encode(unit, raw, Effort::Full, false)));
            assert!(
                peak + raw.len() as u64 <= unit.enc_mem + FUZZ_SLACK,
                "{route} {case}: encode allocated {peak} for an estimate of {}",
                unit.enc_mem
            );
            match enc {
                None => {
                    st.encode_panics += 1;
                    st.panicked();
                }
                Some(None) => {}
                Some(Some(enc)) => {
                    st.accepted += 1;
                    let mut out = Vec::new();
                    let res = guarded(route, || {
                        decode(unit.transform, &enc.blob, unit.len, enc.dec_mem, &mut out)
                    });
                    assert!(
                        matches!(res, Some(Ok(()))) && out == raw,
                        "{route} {case}: an accepted blob does not round-trip: {res:?}, {} of {} bytes",
                        out.len(),
                        raw.len()
                    );
                }
            }
        }
    }
    for case in 0..FUZZ_CASES {
        let (transform, raw_len, enc) = &blobs[case % blobs.len()];
        let blob = mutate(&mut rng, &enc.blob);
        let mut out = Vec::new();
        let (res, peak) = peak_of(|| {
            guarded(route, || decode(*transform, &blob, *raw_len, enc.dec_mem, &mut out))
        });
        assert!(
            peak + blob.len() as u64 <= enc.dec_mem + FUZZ_SLACK,
            "{route} {case}: decode allocated {peak} under a limit of {}",
            enc.dec_mem
        );
        st.blobs += 1;
        match res {
            None => {
                st.decode_panics += 1;
                st.panicked();
            }
            Some(Ok(())) => st.blobs_decoded += 1,
            Some(Err(_)) => {}
        }
    }
    println!("mutation test {route}: {st:?}");
    st
}

#[test]
fn mutated_jpeg() {
    let seeds = ["jpeg_baseline.jpg", "jpeg_progressive.jpg", "jpeg_restart.jpg", "jpeg_gray.jpg"];
    fuzz_route("jpeg", FileClass::Jpeg, &seeds, 0x1234_5678_9ABC_DEF1);
}

#[cfg(feature = "deflate")]
#[test]
fn mutated_zip() {
    let seeds = ["zip_mixed.zip", "zip_descriptor.zip", "zip_zip64.zip", "office.docx"];
    fuzz_route("zip", FileClass::Zip, &seeds, 0x2345_6789_ABCD_EF12);
}

#[cfg(feature = "deflate")]
#[test]
fn mutated_png() {
    let seeds = ["png_idat_split.png", "png_interlaced.png", "png_gray_level9.png"];
    fuzz_route("png", FileClass::Png, &seeds, 0x3456_789A_BCDE_F123);
}

#[cfg(feature = "deflate")]
#[test]
fn mutated_gzip() {
    let seeds = ["gz_named.gz", "gz_multi.gz", "gz_fields.gz"];
    fuzz_route("gzip", FileClass::Gzip, &seeds, 0x4567_89AB_CDEF_1234);
}

#[cfg(feature = "deflate")]
#[test]
fn mutated_pdf() {
    fuzz_route("pdf", FileClass::Pdf, &["pdf_flate.pdf"], 0x5678_9ABC_DEF1_2345);
}

#[test]
fn mutated_wav() {
    let seeds =
        ["wav_s16_stereo.wav", "wav_u8_mono.wav", "wav_s24_stereo.wav", "wav_extra_chunks.wav"];
    fuzz_route("pcm", FileClass::Wav, &seeds, 0x6789_ABCD_EF12_3456);
}

#[test]
fn mutated_raster() {
    let seeds = ["bmp_24.bmp", "bmp_32_topdown.bmp", "ppm_p6.ppm", "pgm_p5.pgm"];
    fuzz_route("pixels", FileClass::Raster, &seeds, 0x789A_BCDE_F123_4567);
}
