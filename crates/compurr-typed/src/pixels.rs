//! PIXELS (docs/plan/CONTRACTS.md 4.4): BMP (BI_RGB, 24 or 32 bpp) and binary PGM/PPM with
//! maxval 255.

use std::io::{Cursor, Read, Write};

use compurr_format::varint;
use ppmd_rust::{Ppmd7Decoder, Ppmd7Encoder};

use crate::body::{Bounded, log2_for, lzma2_enc_mem, lzma2_encode, pay_cap, ppmd_mem, preset6};
use crate::sniff::{u16le, u32le};
use crate::{Encoded, ReadAt, Transform, TypedError, UNIT_MAX, Unit};

/// Where the pixel rows of a raster file are and how they are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Raster {
    /// File offset of the first pixel row.
    pub offset: u64,
    pub channels: u8,
    pub width: u64,
    pub rows: u64,
    /// Zero bytes after each row (BMP rows are padded to 4 bytes).
    pub row_pad: u8,
}

impl Raster {
    pub fn row_len(&self) -> u64 {
        self.width * u64::from(self.channels) + u64::from(self.row_pad)
    }
}

/// Parses a raster header in `head`; None unless the rows it describes fit in `file_len`.
pub(crate) fn raster_header(head: &[u8], file_len: u64) -> Option<Raster> {
    let r = if head.starts_with(b"BM") {
        bmp_header(head)?
    } else if head.starts_with(b"P5") || head.starts_with(b"P6") {
        pnm_header(head)?
    } else {
        return None;
    };
    let size = r.row_len().checked_mul(r.rows)?;
    (size > 0 && r.offset.checked_add(size)? <= file_len).then_some(r)
}

fn bmp_header(head: &[u8]) -> Option<Raster> {
    let offset = u32le(head, 10)?;
    let info_len = u32le(head, 14)?;
    let width = i32::from_le_bytes(head.get(18..22)?.try_into().ok()?);
    let height = i32::from_le_bytes(head.get(22..26)?.try_into().ok()?);
    let planes = u16le(head, 26)?;
    let bpp = u16le(head, 28)?;
    let compression = u32le(head, 30)?;
    if ![40, 52, 56, 108, 124].contains(&info_len)
        || planes != 1
        || compression != 0
        || width <= 0
        || height == 0
        || u64::from(offset) < 14 + u64::from(info_len)
    {
        return None;
    }
    let channels: u8 = match bpp {
        24 => 3,
        32 => 4,
        _ => return None,
    };
    let width = width as u64;
    let row = width * u64::from(channels);
    Some(Raster {
        offset: u64::from(offset),
        channels,
        width,
        rows: u64::from(height.unsigned_abs()),
        row_pad: ((4 - row % 4) % 4) as u8,
    })
}

/// `P5`/`P6`, whitespace and `#` comments between the fields, maxval 255, then exactly one
/// whitespace byte before the pixels.
fn pnm_header(head: &[u8]) -> Option<Raster> {
    let channels = if head[1] == b'5' { 1 } else { 3 };
    let mut pos = 2usize;
    let mut fields = [0u64; 3];
    for field in &mut fields {
        let mut saw_space = false;
        loop {
            match *head.get(pos)? {
                b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C => pos += 1,
                b'#' => {
                    while !matches!(*head.get(pos)?, b'\n' | b'\r') {
                        pos += 1;
                    }
                }
                _ => break,
            }
            saw_space = true;
        }
        if !saw_space {
            return None;
        }
        let start = pos;
        while head.get(pos)?.is_ascii_digit() {
            *field = field.checked_mul(10)?.checked_add(u64::from(head[pos] - b'0'))?;
            pos += 1;
            if pos - start > 12 {
                return None;
            }
        }
        if pos == start {
            return None;
        }
    }
    let [width, rows, maxval] = fields;
    if maxval != 255 || width == 0 || rows == 0 || !head.get(pos)?.is_ascii_whitespace() {
        return None;
    }
    Some(Raster { offset: pos as u64 + 1, channels, width, rows, row_pad: 0 })
}

const VERSION: u8 = 1;
const PPMD_ORDER: u32 = 2;
/// Residuals are written in strips of this many rows, plane by plane.
const STRIP: u64 = 64;
/// Smaller rasters are left to the generic lane.
const MIN_LEN: u64 = 256;
/// A blob under `raw / FLAT_DIV` marks a flat image (screenshot, diagram); LZMA2 of the raw rows
/// often beats it there, so `encode` tries that too. With a sixteenth, 19 files of the bench BMP
/// set still lost to LZMA2; 16 of them had a blob under a quarter.
const FLAT_DIV: usize = 4;
// Memory model, in bytes: the raw rows, the blob, one strip of residuals, then the PPMd model or
// the flat check's LZMA2 encoder and its output, and a fixed slack above the peaks measured in
// `tests.rs`.
const SLACK: u64 = 1 << 20;

fn mem_log2(residual_len: u64) -> u8 {
    log2_for(residual_len.saturating_mul(2), 20, 24)
}

fn strip_len(width: u64, channels: u8, rows: u64) -> u64 {
    STRIP.min(rows) * width * u64::from(channels)
}

fn flat_log2(raw: u64) -> u8 {
    log2_for(raw, 16, 22)
}

fn enc_mem(raw: u64, strip: u64, log2: u8) -> u64 {
    let flat = lzma2_enc_mem(&preset6(flat_log2(raw))) + raw / FLAT_DIV as u64;
    2 * raw + strip + ppmd_mem(log2).max(flat) + SLACK
}

/// Plus 1/16: the model and the output are allocated at exactly their size, so the measured
/// peak sits within 3% of the bare sum.
fn dec_mem(blob: u64, raw: u64, strip: u64, log2: u8) -> u64 {
    let m = blob + raw + strip + ppmd_mem(log2) + SLACK;
    m + m / 16
}

pub(crate) fn plan(src: &dyn ReadAt, max_unit_mem: u64) -> Vec<Unit> {
    let len = src.len();
    let mut head = vec![0u8; len.min(crate::SNIFF_LEN as u64) as usize];
    if src.read_exact_at(0, &mut head).is_err() {
        return Vec::new();
    }
    let Some(r) = raster_header(&head, len) else {
        return Vec::new();
    };
    let row_len = r.row_len();
    let rows_per_unit = UNIT_MAX / row_len;
    let mut units = Vec::new();
    let mut row = 0;
    while row < r.rows && rows_per_unit > 0 {
        let rows = rows_per_unit.min(r.rows - row);
        let n = rows * row_len;
        let raster = Raster { offset: r.offset + row * row_len, rows, ..r };
        let residuals = rows * r.width * u64::from(r.channels);
        let mem = enc_mem(n, strip_len(r.width, r.channels, rows), mem_log2(residuals));
        if n >= MIN_LEN && mem <= max_unit_mem {
            units.push(Unit {
                offset: raster.offset,
                len: n,
                transform: Transform::Pixels,
                enc_mem: mem,
                hint: crate::Hint { pixels: Some(raster), ..Default::default() },
            });
        }
        row += rows;
    }
    units
}

/// Plane `p` of a pixel in stored channel order: `c1`, `c0 - c1`, `c2 - c1`, `c3`.
fn plane(px: &[u8], p: usize) -> u8 {
    match (px.len(), p) {
        (1, _) => px[0],
        (_, 0) => px[1],
        (_, 1) => px[0].wrapping_sub(px[1]),
        (_, 2) => px[2].wrapping_sub(px[1]),
        _ => px[3],
    }
}

/// Stores plane value `v` of plane `p` into `px` (plane 0 of the pixel must already be there).
fn set_plane(px: &mut [u8], p: usize, v: u8) {
    match (px.len(), p) {
        (1, _) => px[0] = v,
        (_, 0) => px[1] = v,
        (_, 1) => px[0] = v.wrapping_add(px[1]),
        (_, 2) => px[2] = v.wrapping_add(px[1]),
        _ => px[3] = v,
    }
}

/// `med(W, N, W + N - NW)` with the sum wrapping modulo 256, as CONTRACTS.md 4.4 says all
/// arithmetic does.
fn predict(w: u8, n: u8, nw: u8) -> u8 {
    let g = w.wrapping_add(n).wrapping_sub(nw);
    g.clamp(w.min(n), w.max(n))
}

/// The neighbours of `(row, x)` in plane `p`, from `img` (rows of `stride` bytes, `ch` bytes per
/// pixel); outside the image they are 0.
fn neighbours(img: &[u8], stride: usize, ch: usize, row: usize, x: usize, p: usize) -> u8 {
    let at = |r: usize, c: usize| plane(&img[r * stride + c * ch..][..ch], p);
    let w = if x > 0 { at(row, x - 1) } else { 0 };
    let n = if row > 0 { at(row - 1, x) } else { 0 };
    let nw = if x > 0 && row > 0 { at(row - 1, x - 1) } else { 0 };
    predict(w, n, nw)
}

pub(crate) fn encode(unit: &Unit, raw: &[u8]) -> Option<Encoded> {
    let r = unit.hint.pixels?;
    let (ch, width, rows) = (usize::from(r.channels), r.width as usize, r.rows as usize);
    let stride = r.row_len() as usize;
    if raw.len() != stride * rows {
        return None;
    }
    let px_len = width * ch;
    if raw.chunks_exact(stride).any(|row| row[px_len..].iter().any(|&b| b != 0)) {
        return None;
    }
    let residuals = (rows * px_len) as u64;
    let log2 = mem_log2(residuals);
    let mut blob = vec![VERSION, r.channels];
    varint::put(&mut blob, r.width);
    varint::put(&mut blob, r.rows);
    blob.extend_from_slice(&[r.row_pad, log2]);
    let mut w =
        Ppmd7Encoder::new(Bounded::new(&blob, pay_cap(raw.len())), PPMD_ORDER, 1 << log2).ok()?;
    let mut strip = Vec::with_capacity(strip_len(r.width, r.channels, r.rows) as usize);
    for top in (0..rows).step_by(STRIP as usize) {
        let bottom = (top + STRIP as usize).min(rows);
        strip.clear();
        for p in 0..ch {
            for row in top..bottom {
                for x in 0..width {
                    let v = plane(&raw[row * stride + x * ch..][..ch], p);
                    strip.push(v.wrapping_sub(neighbours(raw, stride, ch, row, x, p)));
                }
            }
        }
        w.write_all(&strip).ok()?;
    }
    let blob = w.finish(false).ok()?.into_inner();
    if blob.len() < raw.len() / FLAT_DIV
        && lzma2_encode(&[raw], preset6(flat_log2(raw.len() as u64)), &[], blob.len() - 1).is_some()
    {
        return None;
    }
    Some(Encoded {
        dec_mem: dec_mem(
            blob.len() as u64,
            raw.len() as u64,
            strip_len(r.width, r.channels, r.rows),
            log2,
        ),
        blob,
    })
}

pub(crate) fn decode(
    blob: &[u8],
    raw_len: u64,
    mem_limit: u64,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    let bad = |_| TypedError::Corrupt("bad PIXELS header");
    let [version, channels, ..] = *blob else {
        return Err(TypedError::Corrupt("PIXELS header runs short"));
    };
    let mut pos = 2;
    let width = varint::get(blob, &mut pos).map_err(bad)?;
    let rows = varint::get(blob, &mut pos).map_err(bad)?;
    let (&row_pad, &log2) = (
        blob.get(pos).ok_or(TypedError::Corrupt("PIXELS header runs short"))?,
        blob.get(pos + 1).ok_or(TypedError::Corrupt("PIXELS header runs short"))?,
    );
    pos += 2;
    if version != VERSION
        || ![1, 3, 4].contains(&channels)
        || width == 0
        || rows == 0
        || row_pad > 3
        || !(20..=24).contains(&log2)
    {
        return Err(TypedError::Corrupt("bad PIXELS header"));
    }
    let stride =
        width.checked_mul(u64::from(channels)).and_then(|v| v.checked_add(u64::from(row_pad)));
    if stride.and_then(|s| s.checked_mul(rows)) != Some(raw_len) {
        return Err(TypedError::Corrupt("PIXELS dimensions do not match raw_len"));
    }
    let strip = strip_len(width, channels, rows);
    if dec_mem(blob.len() as u64, raw_len, strip, log2) > mem_limit {
        return Err(TypedError::Limit("PIXELS needs more than mem_limit"));
    }
    let (ch, width, rows) = (usize::from(channels), width as usize, rows as usize);
    let stride = raw_len as usize / rows;
    let px_len = width * ch;
    let mut rd = Ppmd7Decoder::new(Cursor::new(&blob[pos..]), PPMD_ORDER, 1 << log2)
        .map_err(|_| TypedError::Corrupt("PPMd stream does not start"))?;
    out.resize(raw_len as usize, 0);
    let mut res = vec![0u8; strip as usize];
    for top in (0..rows).step_by(STRIP as usize) {
        let bottom = (top + STRIP as usize).min(rows);
        let n = (bottom - top) * px_len;
        rd.read_exact(&mut res[..n]).map_err(|_| TypedError::Corrupt("PPMd stream ends early"))?;
        let mut it = res[..n].iter();
        for p in 0..ch {
            for row in top..bottom {
                for x in 0..width {
                    let pred = neighbours(out, stride, ch, row, x, p);
                    let v = it.next().unwrap_or(&0).wrapping_add(pred);
                    set_plane(&mut out[row * stride + x * ch..][..ch], p, v);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pnm_fields_and_offset() {
        let r = raster_header(b"P6\n3 2\n255\n", 11 + 18).unwrap();
        assert_eq!((r.offset, r.channels, r.width, r.rows), (11, 3, 3, 2));
        assert!(raster_header(b"P6\n3 2\n255\n", 11 + 17).is_none());
        let r = raster_header(b"P5#c\n7 1 255\r", 100).unwrap();
        assert_eq!((r.offset, r.channels, r.width), (13, 1, 7));
        assert!(raster_header(b"P53 2 255\n", 100).is_none());
        assert!(raster_header(b"P5 3 2 255", 100).is_none());
        assert!(raster_header(b"P5 0 2 255\n", 100).is_none());
    }

    #[test]
    fn bmp_row_padding() {
        let mut h = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
        h.extend_from_slice(&5i32.to_le_bytes());
        h.extend_from_slice(&(-3i32).to_le_bytes());
        h.extend_from_slice(&[1, 0, 24, 0, 0, 0, 0, 0]);
        let r = raster_header(&h, 54 + 48).unwrap();
        assert_eq!((r.width, r.rows, r.row_pad, r.row_len()), (5, 3, 1, 16));
    }
}
