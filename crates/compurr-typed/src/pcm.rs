//! PCM_FLAC (docs/plan/CONTRACTS.md 4.3): the sample frames of a RIFF/WAVE `data` chunk (integer
//! PCM, 8, 16 or 24 bit, 1 to 8 channels) as FLAC, in units of at most 32 MiB. The WAV header and
//! every other chunk stay in the generic lane.

use std::io::Cursor;

use compurr_format::varint;
use flac_codec::decode::FlacSampleReader;
use flac_codec::encode::{FlacSampleWriter, Options};

use crate::body::{Bounded, pay_cap};
use crate::sniff::{u16le, u32le};
use crate::{Encoded, ReadAt, Transform, TypedError, Unit};

const VERSION: u8 = 1;
/// Largest unit, in PCM bytes.
const PCM_UNIT_MAX: u64 = 32 << 20;
/// Runs shorter than this are not worth a FLAC stream.
const MIN_LEN: u64 = 1024;
/// Highest sample rate the blob format allows.
const RATE_MAX: u32 = 655_350;
/// Samples converted per call into the FLAC writer or out of the reader.
const CHUNK_SAMPLES: usize = 1 << 16;
const FLAG_BIG_ENDIAN: u8 = 1;
const FLAG_UNSIGNED: u8 = 2;

// Memory model, in bytes. Both directions hold the raw bytes and the FLAC stream (in `encode`, a
// buffer the size of the largest blob that pays, so it never reallocates), a 64 Ki-sample
// conversion buffer and the codec's frame buffers (one block of up to 65,535 samples per channel
// as i32 and its residuals); the fixed part sits above the largest peak measured in `tests.rs`.
const ENC_FIXED: u64 = 4 << 20;
const DEC_FIXED: u64 = 6 << 20;

/// The sample layout of a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    channels: u8,
    bits: u8,
    rate: u32,
    unsigned: bool,
}

impl Format {
    fn frame_len(self) -> u64 {
        u64::from(self.channels) * u64::from(self.bits / 8)
    }
}

fn enc_mem(raw: u64) -> u64 {
    2 * raw + ENC_FIXED
}

fn dec_mem(blob: u64, raw: u64) -> u64 {
    blob + raw + DEC_FIXED
}

/// The format and the `data` chunk (offset, length cut to whole frames) of a PCM WAV.
fn read_wav(src: &dyn ReadAt) -> Option<(Format, u64, u64)> {
    let len = src.len();
    let mut riff = [0u8; 12];
    src.read_exact_at(0, &mut riff).ok()?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return None;
    }
    let mut fmt = None;
    let mut pos = 12u64;
    for _ in 0..10_000 {
        let mut h = [0u8; 8];
        src.read_exact_at(pos, &mut h).ok()?;
        let size = u64::from(u32le(&h, 4)?);
        let body = pos + 8;
        match &h[..4] {
            b"fmt " => {
                if size < 16 {
                    return None;
                }
                let mut f = [0u8; 40];
                let n = size.min(40) as usize;
                src.read_exact_at(body, &mut f[..n]).ok()?;
                fmt = Some(parse_fmt(&f[..n])?);
            }
            b"data" => {
                let fmt = fmt?;
                let data_len = size.min(len.saturating_sub(body));
                return Some((fmt, body, data_len - data_len % fmt.frame_len()));
            }
            _ => {}
        }
        pos = body.checked_add(size)?.checked_add(size & 1)?;
    }
    None
}

fn parse_fmt(f: &[u8]) -> Option<Format> {
    let tag = u16le(f, 0)?;
    let pcm = tag == 1 || (tag == 0xFFFE && f.len() >= 26 && u16le(f, 24)? == 1);
    let channels = u16le(f, 2)?;
    let rate = u32le(f, 4)?;
    let align = u16le(f, 12)?;
    let bits = u16le(f, 14)?;
    if !pcm
        || !(1..=8).contains(&channels)
        || ![8, 16, 24].contains(&bits)
        || align != channels * bits / 8
        || !(1..=RATE_MAX).contains(&rate)
    {
        return None;
    }
    Some(Format { channels: channels as u8, bits: bits as u8, rate, unsigned: bits == 8 })
}

pub(crate) fn plan(src: &dyn ReadAt, max_unit_mem: u64) -> Vec<Unit> {
    let Some((fmt, start, len)) = read_wav(src) else {
        return Vec::new();
    };
    let step = PCM_UNIT_MAX - PCM_UNIT_MAX % fmt.frame_len();
    let mut units = Vec::new();
    let mut pos = start;
    while pos < start + len {
        let n = step.min(start + len - pos);
        let mem = enc_mem(n);
        if n >= MIN_LEN && mem <= max_unit_mem {
            units.push(Unit {
                offset: pos,
                len: n,
                transform: Transform::PcmFlac,
                enc_mem: mem,
                hint: crate::Hint { pcm: Some(fmt), ..Default::default() },
            });
        }
        pos += n;
    }
    units
}

/// One sample of `bytes` little-endian bytes as a signed value.
fn sample(b: &[u8], unsigned: bool) -> i32 {
    match *b {
        [x] if unsigned => i32::from(x) - 128,
        [x] => i32::from(x as i8),
        [a, c] => i32::from(i16::from_le_bytes([a, c])),
        [a, c, d] => i32::from_le_bytes([a, c, d, 0]) << 8 >> 8,
        _ => 0,
    }
}

pub(crate) fn encode(unit: &Unit, raw: &[u8]) -> Option<Encoded> {
    let fmt = unit.hint.pcm?;
    let bytes = usize::from(fmt.bits / 8);
    if raw.is_empty() || !(raw.len() as u64).is_multiple_of(fmt.frame_len()) {
        return None;
    }
    let mut blob =
        vec![VERSION, fmt.channels, fmt.bits, if fmt.unsigned { FLAG_UNSIGNED } else { 0 }];
    varint::put(&mut blob, u64::from(fmt.rate));
    let mut flac = Bounded::new(&blob, pay_cap(raw.len()));
    let mut w = FlacSampleWriter::new(
        &mut flac,
        Options::default().no_padding().no_seektable(),
        fmt.rate,
        u32::from(fmt.bits),
        fmt.channels,
        Some((raw.len() / bytes) as u64),
    )
    .ok()?;
    let mut buf = Vec::with_capacity(CHUNK_SAMPLES);
    for chunk in raw.chunks(CHUNK_SAMPLES * bytes) {
        buf.clear();
        buf.extend(chunk.chunks_exact(bytes).map(|s| sample(s, fmt.unsigned)));
        w.write(&buf).ok()?;
    }
    w.finalize().ok()?;
    let blob = flac.into_inner();
    Some(Encoded { dec_mem: dec_mem(blob.len() as u64, raw.len() as u64), blob })
}

/// The STREAMINFO of a stream that holds nothing else before its frames: rate, channels, bits,
/// total samples per channel.
fn stream_info(flac: &[u8]) -> Option<(u32, u8, u8, u64)> {
    // "fLaC", then one metadata block header: last flag set, type 0, length 34.
    if flac.get(..8)? != b"fLaC\x80\0\0\x22" {
        return None;
    }
    let s = flac.get(8..42)?;
    let rate = (u32::from(s[10]) << 12) | (u32::from(s[11]) << 4) | (u32::from(s[12]) >> 4);
    let channels = ((s[12] >> 1) & 7) + 1;
    let bits = (((s[12] & 1) << 4) | (s[13] >> 4)) + 1;
    let total =
        (u64::from(s[13] & 15) << 32) | u64::from(u32::from_be_bytes([s[14], s[15], s[16], s[17]]));
    Some((rate, channels, bits, total))
}

pub(crate) fn decode(
    blob: &[u8],
    raw_len: u64,
    mem_limit: u64,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    let [version, channels, bits, flags, ..] = *blob else {
        return Err(TypedError::Corrupt("PCM header runs short"));
    };
    let mut pos = 4;
    let rate = varint::get(blob, &mut pos).map_err(|_| TypedError::Corrupt("bad sample rate"))?;
    if version != VERSION
        || !(1..=8).contains(&channels)
        || ![8, 16, 24].contains(&bits)
        || flags > 3
        || !(1..=u64::from(RATE_MAX)).contains(&rate)
    {
        return Err(TypedError::Corrupt("bad PCM header"));
    }
    let bytes = usize::from(bits / 8);
    let frame = u64::from(channels) * bytes as u64;
    if !raw_len.is_multiple_of(frame) {
        return Err(TypedError::Corrupt("raw_len is not whole sample frames"));
    }
    let flac = &blob[pos..];
    let info = stream_info(flac).ok_or(TypedError::Corrupt("FLAC stream info"))?;
    if info != (rate as u32, channels, bits, raw_len / frame) {
        return Err(TypedError::Corrupt("FLAC stream info differs from the header"));
    }
    if dec_mem(blob.len() as u64, raw_len) > mem_limit {
        return Err(TypedError::Limit("PCM stream needs more than mem_limit"));
    }
    out.reserve_exact(raw_len as usize);
    let mut r =
        FlacSampleReader::new(Cursor::new(flac)).map_err(|_| TypedError::Corrupt("FLAC header"))?;
    let (big, unsigned) = (flags & FLAG_BIG_ENDIAN != 0, flags & FLAG_UNSIGNED != 0);
    loop {
        let samples =
            r.fill_buf().map_err(|_| TypedError::Corrupt("FLAC frame does not decode"))?;
        if samples.is_empty() {
            break;
        }
        if (out.len() + samples.len() * bytes) as u64 > raw_len {
            return Err(TypedError::Corrupt("FLAC stream holds more samples than raw_len"));
        }
        for &s in samples {
            let le = (if unsigned { s.wrapping_add(128) } else { s }).to_le_bytes();
            let b = &le[..bytes];
            if big {
                out.extend(b.iter().rev());
            } else {
                out.extend_from_slice(b);
            }
        }
        let n = samples.len();
        r.consume(n);
    }
    Ok(())
}
