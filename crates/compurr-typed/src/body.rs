//! The generic coders used inside typed blobs: LZMA2 (the caller's settings; `preset6` is what
//! the trial encodes use) and PPMd7 (7z variant H, `finish(false)`; the decoded length ends the
//! stream). Every decoder checks its dictionary or model size against the caller's limit before
//! it allocates.

use std::io::{self, Cursor, Seek, SeekFrom, Write};

use lzma_rust2::{Lzma2Options, Lzma2Writer, LzmaOptions};

// The decoders and PPMd serve only the Deflate route.
#[cfg(feature = "deflate")]
use {
    crate::TypedError,
    lzma_rust2::Lzma2Reader,
    ppmd_rust::{Ppmd7Decoder, Ppmd7Encoder},
    std::io::Read,
};

/// An output buffer that never grows past the capacity it starts with: a write beyond it fails.
/// Encoders write into one sized to the largest blob that still pays, so an output that would
/// not pay stops early and no reallocation ever doubles the buffer past the memory estimate.
pub(crate) struct Bounded(Cursor<Vec<u8>>);

impl Bounded {
    /// Starts with `prefix` written and room for `cap` bytes in all.
    pub(crate) fn new(prefix: &[u8], cap: usize) -> Self {
        let mut v = Vec::with_capacity(cap.max(prefix.len()));
        v.extend_from_slice(prefix);
        let mut c = Cursor::new(v);
        c.set_position(prefix.len() as u64);
        Bounded(c)
    }

    pub(crate) fn into_inner(self) -> Vec<u8> {
        self.0.into_inner()
    }
}

impl Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let end = (self.0.position() as usize).saturating_add(buf.len());
        if end > self.0.get_ref().capacity() {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "output would not pay"));
        }
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Bounded {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

/// The most blob bytes a unit of `raw_len` bytes may produce and still save 1%.
pub(crate) fn pay_cap(raw_len: usize) -> usize {
    raw_len / 100 * 99 + raw_len % 100 * 99 / 100
}

/// Encoder memory of LZMA2 with these settings, in bytes, as `lzma-rust2` states it plus the
/// 64 KiB range-coder buffer and 1 MiB of slack.
pub(crate) fn lzma2_enc_mem(opts: &LzmaOptions) -> u64 {
    u64::from(opts.get_memory_usage()) * 1024 + (1 << 20) + (64 << 10)
}

#[cfg(feature = "deflate")]
/// Decoder memory at `2^dict_log2`, in bytes (dictionary, range-coder buffer, 64 KiB slack).
pub(crate) fn lzma2_dec_mem(dict_log2: u8) -> u64 {
    u64::from(lzma_rust2::lzma2_get_memory_usage(1 << dict_log2)) * 1024 + (64 << 10)
}

/// PPMd7 model memory plus slack, in bytes, for either direction.
pub(crate) fn ppmd_mem(mem_log2: u8) -> u64 {
    (1u64 << mem_log2) + (64 << 10)
}

/// LZMA2 preset 6 (binary-tree match finder) with a `2^dict_log2` dictionary: the stand-in for
/// the generic lane wherever a route checks that its blob beats plain LZMA2.
pub(crate) fn preset6(dict_log2: u8) -> LzmaOptions {
    let mut o = LzmaOptions::with_preset(6);
    o.dict_size = 1 << dict_log2;
    o
}

/// Smallest power-of-two exponent in `lo..=hi` that holds `len` bytes.
pub(crate) fn log2_for(len: u64, lo: u8, hi: u8) -> u8 {
    let need = 64 - len.saturating_sub(1).leading_zeros() as u8;
    need.clamp(lo, hi)
}

/// `prefix`, then LZMA2 of the concatenation of `parts` (so callers never copy their pieces
/// together); None if the whole would pass `cap` bytes.
pub(crate) fn lzma2_encode(
    parts: &[&[u8]],
    opts: LzmaOptions,
    prefix: &[u8],
    cap: usize,
) -> Option<Vec<u8>> {
    let opts = Lzma2Options { lzma_options: opts, chunk_size: None };
    let mut w = Lzma2Writer::new(Bounded::new(prefix, cap), opts);
    for p in parts {
        w.write_all(p).ok()?;
    }
    Some(w.finish().ok()?.into_inner())
}

#[cfg(feature = "deflate")]
/// `prefix`, then PPMd7 of the concatenation of `parts`; None if the whole would pass `cap`
/// bytes.
pub(crate) fn ppmd_encode(
    parts: &[&[u8]],
    order: u32,
    mem_log2: u8,
    prefix: &[u8],
    cap: usize,
) -> Option<Vec<u8>> {
    let mut w = Ppmd7Encoder::new(Bounded::new(prefix, cap), order, 1 << mem_log2).ok()?;
    for p in parts {
        w.write_all(p).ok()?;
    }
    Some(w.finish(false).ok()?.into_inner())
}

#[cfg(feature = "deflate")]
/// Decodes exactly `len` bytes onto the end of `out`; `out` must have room reserved by the
/// caller. A stream that ends early or carries more is corrupt.
fn read_exact_into(mut r: impl Read, len: usize, out: &mut Vec<u8>) -> Result<(), TypedError> {
    let start = out.len();
    out.resize(start + len, 0);
    r.read_exact(&mut out[start..]).map_err(|_| TypedError::Corrupt("body stream ends early"))?;
    let mut extra = [0u8; 1];
    if matches!(r.read(&mut extra), Ok(n) if n > 0) {
        return Err(TypedError::Corrupt("body stream is longer than stated"));
    }
    Ok(())
}

#[cfg(feature = "deflate")]
pub(crate) fn lzma2_decode(
    blob: &[u8],
    dict_log2: u8,
    len: usize,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    read_exact_into(Lzma2Reader::new(Cursor::new(blob), 1 << dict_log2, None), len, out)
}

#[cfg(feature = "deflate")]
/// PPMd streams carry no end marker, so the extra-byte probe is skipped.
pub(crate) fn ppmd_decode(
    blob: &[u8],
    order: u32,
    mem_log2: u8,
    len: usize,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    let mut r = Ppmd7Decoder::new(Cursor::new(blob), order, 1 << mem_log2)
        .map_err(|_| TypedError::Corrupt("PPMd stream does not start"))?;
    let start = out.len();
    out.resize(start + len, 0);
    r.read_exact(&mut out[start..]).map_err(|_| TypedError::Corrupt("PPMd stream ends early"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "deflate")]
    #[test]
    fn both_coders_round_trip() {
        let data: Vec<u8> = (0..50_000u32).map(|i| (i * i / 7 % 251) as u8).collect();
        let z = lzma2_encode(&[&data[..100], &data[100..]], preset6(16), &[], data.len()).unwrap();
        assert!(lzma2_encode(&[&data], preset6(16), &[], z.len() - 1).is_none());
        let with_prefix = lzma2_encode(&[&data], preset6(16), b"ab", z.len() + 2).unwrap();
        assert_eq!((&with_prefix[..2], &with_prefix[2..]), (&b"ab"[..], &z[..]));
        let mut out = Vec::new();
        lzma2_decode(&z, 16, data.len(), &mut out).unwrap();
        assert_eq!(out, data);
        assert!(lzma2_decode(&z, 16, data.len() + 1, &mut Vec::new()).is_err());
        assert!(lzma2_decode(&z, 16, data.len() - 1, &mut Vec::new()).is_err());

        let p = ppmd_encode(&[&data], 6, 20, &[], data.len()).unwrap();
        assert!(ppmd_encode(&[&data], 6, 20, &[], p.len() - 1).is_none());
        let mut out = Vec::new();
        ppmd_decode(&p, 6, 20, data.len(), &mut out).unwrap();
        assert_eq!(out, data);
        assert!(ppmd_decode(&p[..p.len() / 2], 6, 20, data.len(), &mut Vec::new()).is_err());
    }

    #[test]
    fn log2_rounds_up_and_clamps() {
        assert_eq!(log2_for(0, 12, 22), 12);
        assert_eq!(log2_for(4096, 12, 22), 12);
        assert_eq!(log2_for(4097, 12, 22), 13);
        assert_eq!(log2_for(1 << 30, 12, 22), 22);
    }
}
