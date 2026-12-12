//! The generic codecs of docs/plan/CONTRACTS.md 3.5: chunk encoders, per-extent byte filters,
//! chunk decoders, and the small trials that pick a codec.

use std::io::{self, Read, Write};

use compurr_format::{Codec, Transform};
use lzma_rust2::filter::bcj::{BcjReader, BcjWriter};
use lzma_rust2::filter::delta::{DeltaReader, DeltaWriter};
use lzma_rust2::{Lzma2Options, Lzma2Reader, Lzma2Writer};
use ppmd_rust::{Ppmd7Decoder, Ppmd7Encoder};

/// zstd runs on levels 1 (`zstd1_size`) and 3 only: libzstd is built without the greedy, lazy and
/// optimal block compressors (`CFLAGS` in `.cargo/config.toml`), so a higher level would fall back
/// to the double-fast compressor without saying so, or fail.
pub(crate) const ZSTD_LEVEL: i32 = 3;
pub(crate) const ZSTD_WINDOW_LOG: u8 = 21;
pub(crate) const LZMA2_DICT_MAX: u32 = 4 << 20;
pub(crate) const LZMA2_DICT_MIN: u32 = 64 << 10;
pub(crate) const PPMD_ORDER: u8 = 6;
pub(crate) const PPMD_MEM_MIN: u32 = 1 << 20;
pub(crate) const MIB: u64 = 1 << 20;

pub(crate) fn lzma2_options(dict_size: u32) -> Lzma2Options {
    let mut options = Lzma2Options::with_preset(6);
    options.lzma_options.dict_size = dict_size;
    options
}

/// Peak memory of one chunk encoder, in bytes, without the frame and read buffers.
pub(crate) fn enc_estimate(codec: Codec) -> u64 {
    match codec {
        Codec::Store => 0,
        // Measured about 5 MiB for level 3 with a 2 MiB window.
        Codec::Zstd { .. } => 8 * MIB,
        Codec::Lzma2 { dict_size } => {
            u64::from(lzma2_options(dict_size).lzma_options.get_memory_usage()) * 1024 + 3 * MIB
        }
        Codec::Ppmd7 { mem_size, .. } => u64::from(mem_size) + 3 * MIB,
    }
}

/// One chunk's codec run, writing the coded stream into `W`.
pub(crate) enum Encoder<W: Write> {
    Store(W),
    Zstd(Box<zstd::stream::write::Encoder<'static, W>>),
    Lzma2(Box<Lzma2Writer<W>>),
    Ppmd7(Box<Ppmd7Encoder<W>>),
}

impl<W: Write> Encoder<W> {
    /// `len` is the exact number of bytes that will be written (zstd records it in the frame).
    pub(crate) fn new(codec: Codec, out: W, len: u64, repetitive: bool) -> io::Result<Self> {
        Ok(match codec {
            Codec::Store => Encoder::Store(out),
            Codec::Zstd { window_log } => {
                let mut enc = zstd::stream::write::Encoder::new(out, ZSTD_LEVEL)?;
                enc.set_pledged_src_size(Some(len))?;
                enc.include_checksum(false)?;
                enc.include_contentsize(true)?;
                enc.window_log(u32::from(window_log))?;
                Encoder::Zstd(Box::new(enc))
            }
            Codec::Lzma2 { dict_size } => {
                let mut options = lzma2_options(dict_size);
                if repetitive {
                    // A short hash chain finds a full-length match almost immediately on runs.
                    options.lzma_options.mode = lzma_rust2::EncodeMode::Fast;
                    options.lzma_options.mf = lzma_rust2::MfType::Hc4;
                }
                Encoder::Lzma2(Box::new(Lzma2Writer::new(out, options)))
            }
            Codec::Ppmd7 { order, mem_size } => Encoder::Ppmd7(Box::new(
                Ppmd7Encoder::new(out, u32::from(order), mem_size).map_err(io::Error::other)?,
            )),
        })
    }

    pub(crate) fn finish(self) -> io::Result<W> {
        match self {
            Encoder::Store(w) => Ok(w),
            Encoder::Zstd(e) => e.finish(),
            Encoder::Lzma2(e) => e.finish(),
            Encoder::Ppmd7(e) => e.finish(false),
        }
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Encoder::Store(w) => w.write(buf),
            Encoder::Zstd(e) => e.write(buf),
            Encoder::Lzma2(e) => e.write(buf),
            Encoder::Ppmd7(e) => e.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // Flushing would end an LZMA2 chunk early and cost ratio; the stream ends with `finish`.
        Ok(())
    }
}

/// A writer whose `flush` does nothing and whose `write` always takes everything.
pub(crate) struct NoFlush<'a>(pub &'a mut dyn Write);

impl Write for NoFlush<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The byte filter of one extent on its way into the chunk's codec. Start position 0 per extent.
pub(crate) enum Filter<'a> {
    Plain(NoFlush<'a>),
    Bcj(BcjWriter<NoFlush<'a>>),
    Delta(Box<DeltaWriter<NoFlush<'a>>>),
}

impl<'a> Filter<'a> {
    pub(crate) fn new(transform: Transform, inner: &'a mut dyn Write) -> Filter<'a> {
        let inner = NoFlush(inner);
        match transform {
            Transform::BcjX86 => Filter::Bcj(BcjWriter::new_x86(inner, 0)),
            Transform::BcjArm64 => Filter::Bcj(BcjWriter::new_arm64(inner, 0)),
            Transform::Delta { distance } => {
                Filter::Delta(Box::new(DeltaWriter::new(inner, usize::from(distance))))
            }
            _ => Filter::Plain(inner),
        }
    }

    /// Writes the bytes a filter still holds back (BCJ keeps up to 4).
    pub(crate) fn finish(self) -> io::Result<()> {
        match self {
            Filter::Bcj(w) => w.finish().map(|_| ()),
            Filter::Plain(_) | Filter::Delta(_) => Ok(()),
        }
    }
}

impl Write for Filter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Filter::Plain(w) => w.write(buf),
            Filter::Bcj(w) => w.write(buf),
            Filter::Delta(w) => {
                // DeltaWriter codes every byte it is given; hand it everything in one call.
                w.write_all(buf)?;
                Ok(buf.len())
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A reader of the decoded chunk stream over the chunk's coded bytes.
pub(crate) fn decoder<'a>(codec: Codec, src: Box<dyn Read + 'a>) -> io::Result<Box<dyn Read + 'a>> {
    Ok(match codec {
        Codec::Store => src,
        Codec::Zstd { window_log } => {
            let mut d = zstd::stream::read::Decoder::new(src)?.single_frame();
            d.window_log_max(u32::from(window_log))?;
            Box::new(d)
        }
        Codec::Lzma2 { dict_size } => Box::new(Lzma2Reader::new(src, dict_size, None)),
        Codec::Ppmd7 { order, mem_size } => {
            // PPMd asks for one byte at a time. Batch the virtual reads from the frame stream.
            Box::new(
                Ppmd7Decoder::new(io::BufReader::new(src), u32::from(order), mem_size)
                    .map_err(io::Error::other)?,
            )
        }
    })
}

/// Undoes a byte filter over exactly one extent's bytes.
pub(crate) fn unfilter<'a>(transform: Transform, src: Box<dyn Read + 'a>) -> Box<dyn Read + 'a> {
    match transform {
        Transform::BcjX86 => Box::new(BcjReader::new_x86(src, 0)),
        Transform::BcjArm64 => Box::new(BcjReader::new_arm64(src, 0)),
        Transform::Delta { distance } => Box::new(DeltaReader::new(src, usize::from(distance))),
        _ => src,
    }
}

/// Counts what is written to it.
#[derive(Default)]
pub(crate) struct Count(pub u64);

impl Write for Count {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Trials feed their encoder in steps of this size and ask `stop` before each one.
const TRIAL_STEP: usize = 64 << 10;

/// Coded size of `data` with LZMA2 preset 6 and the given dictionary. None when the encoder
/// failed or `stop` returned true.
pub(crate) fn lzma2_size(data: &[u8], dict_size: u32, stop: &dyn Fn() -> bool) -> Option<u64> {
    let mut enc = Lzma2Writer::new(Count::default(), lzma2_options(dict_size));
    for step in data.chunks(TRIAL_STEP) {
        if stop() {
            return None;
        }
        enc.write_all(step).ok()?;
    }
    enc.finish().ok().map(|count| count.0)
}

/// Coded size of `data` with PPMd7. None when the encoder failed or `stop` returned true.
pub(crate) fn ppmd_size(
    data: &[u8],
    order: u8,
    mem_size: u32,
    stop: &dyn Fn() -> bool,
) -> Option<u64> {
    let mut enc = Ppmd7Encoder::new(Count::default(), u32::from(order), mem_size).ok()?;
    for step in data.chunks(TRIAL_STEP) {
        if stop() {
            return None;
        }
        enc.write_all(step).ok()?;
    }
    enc.finish(false).ok().map(|count| count.0)
}

/// Coded size of `data` with zstd level 1 (besides `ZSTD_LEVEL` the only level this build of
/// libzstd has the block compressor for).
pub(crate) fn zstd1_size(data: &[u8]) -> u64 {
    let run = || -> io::Result<u64> {
        let mut enc = zstd::stream::write::Encoder::new(Count::default(), 1)?;
        enc.write_all(data)?;
        Ok(enc.finish()?.0)
    };
    run().unwrap_or(u64::MAX)
}

/// `data` through the DELTA byte filter.
pub(crate) fn delta(data: &[u8], distance: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    {
        let mut w = Filter::new(Transform::Delta { distance }, &mut out);
        let _ = w.write_all(data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut data = Vec::new();
        let mut x = 1u32;
        for i in 0..200_000u32 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            data.push(if i % 3 == 0 { (x >> 24) as u8 } else { b'a' + (i % 7) as u8 });
            if i % 50 == 0 {
                // x86 CALL rel32
                data.extend_from_slice(&[0xE8, 0x10, 0x20, 0, 0]);
            }
        }
        data
    }

    fn round_trip(codec: Codec, transform: Transform) {
        let data = sample();
        let mut enc = Encoder::new(codec, Vec::new(), data.len() as u64, false).unwrap();
        // Two extents, each filtered from position 0.
        let (a, b) = data.split_at(70_001);
        for part in [a, b] {
            let mut f = Filter::new(transform, &mut enc);
            for piece in part.chunks(4_093) {
                f.write_all(piece).unwrap();
            }
            f.finish().unwrap();
        }
        let coded = enc.finish().unwrap();
        let mut dec = decoder(codec, Box::new(&coded[..])).unwrap();
        let mut back = Vec::new();
        for part in [a, b] {
            let take = Box::new((&mut dec).take(part.len() as u64));
            let mut r = unfilter(transform, take);
            let mut out = Vec::new();
            r.read_to_end(&mut out).unwrap();
            assert_eq!(out.len(), part.len());
            back.extend(out);
        }
        assert_eq!(back, data, "{codec:?} {transform:?}");
    }

    #[test]
    fn every_codec_and_filter_round_trips_per_extent() {
        let codecs = [
            Codec::Store,
            Codec::Zstd { window_log: 21 },
            Codec::Lzma2 { dict_size: 1 << 20 },
            Codec::Ppmd7 { order: 6, mem_size: 16 << 20 },
        ];
        let filters = [
            Transform::None,
            Transform::BcjX86,
            Transform::BcjArm64,
            Transform::Delta { distance: 4 },
            Transform::Delta { distance: 256 },
        ];
        for codec in codecs {
            for transform in filters {
                round_trip(codec, transform);
            }
        }
    }

    #[test]
    fn trials_measure_something() {
        let data = sample();
        let go = || false;
        assert!(lzma2_size(&data, 1 << 20, &go).unwrap() < data.len() as u64);
        assert!(ppmd_size(&data, 6, 16 << 20, &go).unwrap() < data.len() as u64);
        assert!(zstd1_size(&data) < data.len() as u64);
        assert_eq!(delta(&[1, 2, 3, 4], 1), [1, 1, 1, 1]);
        // The LZMA2 estimate for a 4 MiB dictionary is in the tens of MiB.
        let est = enc_estimate(Codec::Lzma2 { dict_size: 4 << 20 });
        assert!((30 * MIB..80 * MIB).contains(&est), "{est}");
    }

    #[test]
    fn a_trial_stops_at_the_first_step_after_stop() {
        let data = vec![7u8; 1 << 20];
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() > 2
        };
        assert_eq!(lzma2_size(&data, 1 << 20, &stop), None);
        assert_eq!(asked.get(), 3);
        asked.set(0);
        assert_eq!(ppmd_size(&data, 6, 16 << 20, &stop), None);
        assert_eq!(asked.get(), 3);
    }
}
