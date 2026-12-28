//! JPEG_LEPTON (docs/plan/CONTRACTS.md 4.1): the whole file is one unit, coded with
//! `lepton_jpeg` 0.5.9 on one thread and one partition.

use std::io::{self, Cursor, Write};

use lepton_jpeg::{EnabledFeatures, SingleThreadPool, decode_lepton, encode_lepton};

use crate::body::{Bounded, pay_cap};
use crate::{Effort, Encoded, Hint, ReadAt, SliceSource, Transform, TypedError, UNIT_MAX, Unit};

/// Smaller JPEGs are not worth a Lepton header.
const MIN_LEN: u64 = 512;

// Memory model, in bytes. Lepton's large buffers are the coefficient store (128 bytes per 8x8
// block, twice that for progressive files: `coef_bytes`), its probability model (the fixed part)
// and copies of the file's bytes. How many copies depends on where the bytes lie. Measured with
// the counting allocator in `tests.rs` (`measure_samples` with `COMPURR_UNITS`), 2026-12-04:
//
// - Scan data, on the 99 web JPEGs of the bench cache and 115 mosaics of them re-encoded at 0.3
//   to 48 megapixels (baseline and progressive, 4:2:0, 4:4:4 and grey, quality 60 to 97, up to
//   34.8 MB). Baseline files over 500 KB peak at
//     decode: coef_bytes + 1.5 MiB + blob + 2.4 to 3.1 x raw   (the blob and the output included)
//     encode: coef_bytes + 1.5 MiB + 4.4 to 5.1 x raw          (`encode` ends with a full decode
//             to check the blob, so it holds the decode peak next to `raw` and the blob buffer)
//   and progressive files stay under the same sums.
// - Bytes outside the image: everything after it (a second picture, a motion-photo video, any
//   appended data) and the header segments. Lepton keeps them as they are, in a buffer grown by
//   doubling, copies them into its header and deflates that, so a file that is nearly all
//   trailer costs up to 8.04 x raw to encode when the trailer does not compress (a 64x64 JPEG
//   with 4.2 to 33.6 MB of random bytes after it or in APP segments; the worst lengths are just
//   over a power of two, just under one it is 5.5) and 6.0 to 6.3 when it does; decoding takes
//   4.04 to 4.31 x raw plus the blob (text or zero trailers of 4.2 to 33.6 MB). Whether bytes
//   are trailer is only known once Lepton has read the scan, so every byte is counted as one.
//
// The estimates below are those worst cases plus a sixteenth: on the trailer files the peak is
// at most 0.93 of the encode estimate and 0.95 of the decode estimate, on the mosaics 0.90 and
// 0.92, on the web JPEGs 0.87 and 0.88. The low end is progressive files under 100 KB, whose
// fixed part is smaller. An estimate of 5.5 x raw to encode and 3.5 to decode, used for a day,
// was passed by every trailer-heavy file.
//
// encode estimate = FIXED + ENC_RAW_QUARTERS / 4 x raw + coef_mem(coef_bytes)
const FIXED: u64 = 2 << 20;
const ENC_RAW_QUARTERS: u64 = 34;
// decode estimate = FIXED + blob + DEC_RAW_QUARTERS / 4 x raw + coef_mem(coef_bytes)
const DEC_RAW_QUARTERS: u64 = 17;
/// Every 8x8 block costs at least 128 coefficient bytes, so a frame of `p` pixels needs at least
/// `2 x p` of them; `max_jpeg_pixels` is derived from the coefficient budget with this factor.
const COEF_BYTES_PER_PIXEL: u64 = 2;

/// What the frame header says about the coefficient buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub blocks: u64,
    pub progressive: bool,
}

impl Frame {
    /// Lepton's own estimate of its coefficient buffers (`check_coefficient_memory`).
    fn coef_bytes(self) -> u64 {
        self.blocks * 128 * if self.progressive { 2 } else { 1 }
    }
}

/// The coefficient store and the per-row state that grows with it: 17/16 of `coef`, rounded up.
fn coef_mem(coef: u64) -> u64 {
    coef + coef.div_ceil(16)
}

/// The largest coefficient store `budget` bytes hold: the inverse of `coef_mem`.
fn coef_for(budget: u64) -> u64 {
    budget - budget.div_ceil(17)
}

fn enc_mem(raw_len: u64, frame: Frame) -> u64 {
    FIXED + (ENC_RAW_QUARTERS * raw_len).div_ceil(4) + coef_mem(frame.coef_bytes())
}

/// What `decode` needs besides the coefficient store.
fn dec_fixed(blob_len: u64, raw_len: u64) -> u64 {
    FIXED + blob_len + (DEC_RAW_QUARTERS * raw_len).div_ceil(4)
}

fn dec_mem(blob_len: u64, raw_len: u64, frame: Frame) -> u64 {
    dec_fixed(blob_len, raw_len) + coef_mem(frame.coef_bytes())
}

/// Walks the marker segments up to the first frame header. None for anything Lepton cannot
/// code (arithmetic or lossless frames, more than 4 components) or a header that does not parse.
pub(crate) fn read_frame(src: &dyn ReadAt) -> Option<Frame> {
    let len = src.len();
    let mut pos = 2u64;
    for _ in 0..4096 {
        let mut m = [0u8; 4];
        src.read_exact_at(pos, &mut m).ok()?;
        if m[0] != 0xFF {
            return None;
        }
        if m[1] == 0xFF {
            pos += 1;
            continue;
        }
        let seg = u64::from(u16::from_be_bytes([m[2], m[3]]));
        match m[1] {
            0xC0..=0xC2 => {
                if seg < 8 || pos + 2 + seg > len {
                    return None;
                }
                let mut sof = vec![0u8; seg as usize - 2];
                src.read_exact_at(pos + 4, &mut sof).ok()?;
                return frame_from_sof(&sof, m[1] == 0xC2);
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xDA | 0xD8 | 0xD9 => return None,
            0xD0..=0xD7 | 0x01 => pos += 2,
            _ => {
                if seg < 2 {
                    return None;
                }
                pos += 2 + seg;
            }
        }
    }
    None
}

/// `sof` is the segment after its length: precision, height, width, components.
fn frame_from_sof(sof: &[u8], progressive: bool) -> Option<Frame> {
    let height = u64::from(u16::from_be_bytes([*sof.get(1)?, *sof.get(2)?]));
    let width = u64::from(u16::from_be_bytes([*sof.get(3)?, *sof.get(4)?]));
    let n = usize::from(*sof.get(5)?);
    if width == 0 || height == 0 || !(1..=4).contains(&n) {
        return None;
    }
    let comps = sof.get(6..6 + 3 * n)?;
    let factors: Vec<(u64, u64)> = comps
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| (u64::from(c[1] >> 4), u64::from(c[1] & 15)))
        .collect();
    if factors.iter().any(|&(h, v)| h == 0 || v == 0) {
        return None;
    }
    let hmax = factors.iter().map(|f| f.0).max()?;
    let vmax = factors.iter().map(|f| f.1).max()?;
    let mcu_cols = width.div_ceil(8 * hmax);
    let mcu_rows = height.div_ceil(8 * vmax);
    let blocks = factors.iter().map(|&(h, v)| mcu_cols * mcu_rows * h * v).sum();
    Some(Frame { blocks, progressive })
}

pub(crate) fn plan(src: &dyn ReadAt, max_unit_mem: u64, effort: Effort) -> Vec<Unit> {
    let len = src.len();
    if !(MIN_LEN..=UNIT_MAX).contains(&len) || (effort == Effort::Fast && len > 32 << 10) {
        return Vec::new();
    }
    let Some(frame) = read_frame(src) else {
        return Vec::new();
    };
    // A small file can still hold many coefficient blocks. Bound both costs in Fast.
    if effort == Effort::Fast && frame.coef_bytes() > 1 << 20 {
        return Vec::new();
    }
    let enc_mem = enc_mem(len, frame);
    // Lepton itself refuses a coefficient store over its 512 MiB default.
    if enc_mem > max_unit_mem || frame.coef_bytes() > features().max_jpeg_coefficient_bytes {
        return Vec::new();
    }
    vec![Unit { offset: 0, len, transform: Transform::JpegLepton, enc_mem, hint: Hint::default() }]
}

fn features() -> EnabledFeatures {
    let mut f = EnabledFeatures::compat_lepton_vector_write();
    f.max_processor_threads = 1;
    f.max_partitions = 1;
    f
}

pub(crate) fn encode(raw: &[u8]) -> Option<Encoded> {
    let frame = read_frame(&SliceSource(raw))?;
    // The blob buffer holds the largest blob that pays and never grows: a file whose trailer
    // Lepton cannot shrink (it stores bytes after the image as they are) stops at the first
    // write past it, instead of doubling the buffer to twice the file.
    let mut blob = Bounded::new(&[], pay_cap(raw.len()));
    encode_lepton(&mut Cursor::new(raw), &mut blob, &features(), &SingleThreadPool::default())
        .ok()?;
    let blob = blob.into_inner();
    let dec_mem = dec_mem(blob.len() as u64, raw.len() as u64, frame);
    // Lepton can code a damaged JPEG that it then rebuilds differently (the mutation tests found
    // one), so every blob goes through the real decoder once and must give back `raw`.
    let mut check = Vec::new();
    decode(&blob, raw.len() as u64, dec_mem, &mut check).ok()?;
    (check == raw).then_some(Encoded { blob, dec_mem })
}

/// Collects decoder output and fails instead of growing past `cap`.
struct Capped<'a> {
    out: &'a mut Vec<u8>,
    cap: usize,
}

impl Write for Capped<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.out.len() + buf.len() > self.cap {
            return Err(io::Error::other("Lepton output is longer than raw_len"));
        }
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn decode(
    blob: &[u8],
    raw_len: u64,
    mem_limit: u64,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    let Some(coef_budget) = mem_limit.checked_sub(dec_fixed(blob.len() as u64, raw_len)) else {
        return Err(TypedError::Limit("Lepton stream needs more than mem_limit"));
    };
    let max_coef = coef_for(coef_budget);
    let mut f = features();
    f.max_jpeg_file_size = raw_len as u32;
    f.max_jpeg_coefficient_bytes = max_coef;
    f.max_jpeg_pixels = max_coef / COEF_BYTES_PER_PIXEL;
    out.reserve_exact(raw_len as usize);
    let mut sink = Capped { out, cap: raw_len as usize };
    match decode_lepton(&mut Cursor::new(blob), &mut sink, &f, &SingleThreadPool::default()) {
        Ok(_) => Ok(()),
        Err(e) if over_limit(&e) => Err(TypedError::Limit("JPEG frame needs more than mem_limit")),
        Err(_) => Err(TypedError::Corrupt("Lepton stream does not decode")),
    }
}

/// True for the two refusals that come from the limits `decode` sets. Lepton reports both with
/// `UnsupportedJpeg`, a code it also uses for many unsupported features, so the message decides
/// (lepton_jpeg 0.5.9, jpeg_header.rs: `check_coefficient_memory` and the SOF pixel check).
fn over_limit(e: &lepton_jpeg::LeptonError) -> bool {
    e.exit_code() == lepton_jpeg::ExitCode::UnsupportedJpeg
        && (e.message().starts_with("JPEG coefficient buffers require")
            || e.message().starts_with("image has more than"))
}
