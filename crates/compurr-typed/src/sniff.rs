//! Magic-byte classification (docs/plan/CONTRACTS.md 6.2) and the small header readers the
//! routes share.

use crate::{Arch, FileClass};

/// First match in the table of CONTRACTS 6.2 wins. Only `head` is looked at; `file_len` lets the
/// raster test check that the pixel rows the header promises fit in the file.
pub(crate) fn sniff(head: &[u8], file_len: u64) -> FileClass {
    #[cfg(feature = "fault-injection")]
    if crate::fault::is_test(head) {
        return FileClass::Test;
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return FileClass::Jpeg;
    }
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return FileClass::Png;
    }
    if head.starts_with(b"PK\x03\x04") {
        return FileClass::Zip;
    }
    if head.starts_with(&[0x1F, 0x8B, 0x08]) {
        return FileClass::Gzip;
    }
    if head.starts_with(b"%PDF-") {
        return FileClass::Pdf;
    }
    if riff_form(head) == Some(*b"WAVE") {
        return FileClass::Wav;
    }
    if crate::pixels::raster_header(head, file_len).is_some() {
        return FileClass::Raster;
    }
    if let Some(arch) = exec_arch(head) {
        return FileClass::Exec(arch);
    }
    if is_packed(head) {
        return FileClass::Packed;
    }
    FileClass::Unknown
}

/// `RIFF` + 4 bytes + form type: the form type.
fn riff_form(head: &[u8]) -> Option<[u8; 4]> {
    if head.len() >= 12 && head.starts_with(b"RIFF") {
        Some(head[8..12].try_into().unwrap())
    } else {
        None
    }
}

pub(crate) fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(feature = "deflate")]
pub(crate) fn u32be(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// PE (`MZ`, `PE\0\0` at `e_lfanew`) or ELF, for the two architectures with a branch filter.
fn exec_arch(head: &[u8]) -> Option<Arch> {
    if head.starts_with(b"MZ") {
        let pe = u32le(head, 0x3C)? as usize;
        if head.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        return match u16le(head, pe + 4)? {
            0x8664 | 0x014C => Some(Arch::X86),
            0xAA64 => Some(Arch::Arm64),
            _ => None,
        };
    }
    if head.starts_with(b"\x7FELF") {
        let raw = head.get(18..20)?;
        let machine = match head.get(5)? {
            1 => u16::from_le_bytes([raw[0], raw[1]]),
            2 => u16::from_be_bytes([raw[0], raw[1]]),
            _ => return None,
        };
        return match machine {
            3 | 62 => Some(Arch::X86),
            183 => Some(Arch::Arm64),
            _ => None,
        };
    }
    None
}

/// Already-compressed media and archives (the `Packed` row of CONTRACTS 6.2).
fn is_packed(head: &[u8]) -> bool {
    const MAGICS: &[&[u8]] = &[
        &[0x1A, 0x45, 0xDF, 0xA3],
        b"OggS",
        b"fLaC",
        b"ID3",
        &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C],
        &[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00],
        &[0x28, 0xB5, 0x2F, 0xFD],
        b"Rar!",
        b"BZh",
        &compurr_format::MAGIC,
    ];
    head.get(4..8) == Some(b"ftyp")
        || MAGICS.iter().any(|m| head.starts_with(m))
        || matches!(riff_form(head), Some(f) if &f == b"WEBP" || &f == b"AVI ")
        || mpeg_audio_sync(head)
}

/// An MPEG audio frame header: 11 sync bits, and version, layer, bitrate and sample-rate fields
/// that are not the reserved or invalid values.
fn mpeg_audio_sync(head: &[u8]) -> bool {
    let [0xFF, b1, b2, ..] = *head else {
        return false;
    };
    b1 & 0xE0 == 0xE0
        && (b1 >> 3) & 3 != 1
        && (b1 >> 1) & 3 != 0
        && b2 >> 4 != 0xF
        && (b2 >> 2) & 3 != 3
}

/// The `fmt ` facts of a RIFF/WAVE head that the routes use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WavFormat {
    /// 1 PCM, 3 IEEE float, 0xFFFE extensible, others as found.
    pub format: u16,
    /// For extensible: the first two bytes of the sub-format GUID (1 = PCM).
    pub sub_format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub block_align: u16,
    pub bits: u16,
}

/// Parses the `fmt ` chunk if it lies inside `head`.
pub(crate) fn wav_format(head: &[u8]) -> Option<WavFormat> {
    if riff_form(head) != Some(*b"WAVE") {
        return None;
    }
    let mut pos = 12usize;
    while pos.checked_add(8)? <= head.len() {
        let id = &head[pos..pos + 4];
        let size = u32le(head, pos + 4)? as usize;
        let body = pos + 8;
        if id == b"fmt " {
            if size < 16 {
                return None;
            }
            let format = u16le(head, body)?;
            let sub_format =
                if format == 0xFFFE && size >= 40 { u16le(head, body + 24)? } else { 0 };
            return Some(WavFormat {
                format,
                sub_format,
                channels: u16le(head, body + 2)?,
                sample_rate: u32le(head, body + 4)?,
                block_align: u16le(head, body + 12)?,
                bits: u16le(head, body + 14)?,
            });
        }
        pos = body.checked_add(size)?.checked_add(size & 1)?;
    }
    None
}

/// CONTRACTS 6.1: the frame size of a RIFF/WAVE head, 1..=256.
pub(crate) fn wav_block_align(head: &[u8]) -> Option<u16> {
    let fmt = wav_format(head)?;
    (1..=256).contains(&fmt.block_align).then_some(fmt.block_align)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn padded(bytes: &[u8]) -> Vec<u8> {
        let mut v = bytes.to_vec();
        v.resize(64, 0);
        v
    }

    fn wav_head(format: u16, channels: u16, bits: u16) -> Vec<u8> {
        let align = channels * bits.div_ceil(8);
        let mut h = b"RIFF\0\0\0\0WAVE".to_vec();
        h.extend_from_slice(b"LIST\x04\0\0\0abcd");
        h.extend_from_slice(b"fmt \x10\0\0\0");
        h.extend_from_slice(&format.to_le_bytes());
        h.extend_from_slice(&channels.to_le_bytes());
        h.extend_from_slice(&44_100u32.to_le_bytes());
        h.extend_from_slice(&(44_100 * u32::from(align)).to_le_bytes());
        h.extend_from_slice(&align.to_le_bytes());
        h.extend_from_slice(&bits.to_le_bytes());
        h.extend_from_slice(b"data\0\0\0\0");
        h
    }

    fn bmp_head(bpp: u16, compression: u32) -> Vec<u8> {
        let mut h = b"BM".to_vec();
        h.extend_from_slice(&(54u32 + 4 * 4 * 4).to_le_bytes());
        h.extend_from_slice(&[0; 4]);
        h.extend_from_slice(&54u32.to_le_bytes());
        h.extend_from_slice(&40u32.to_le_bytes());
        h.extend_from_slice(&4i32.to_le_bytes());
        h.extend_from_slice(&4i32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&bpp.to_le_bytes());
        h.extend_from_slice(&compression.to_le_bytes());
        h.extend_from_slice(&[0; 20]);
        h
    }

    fn pe_head(machine: u16) -> Vec<u8> {
        let mut h = vec![0u8; 256];
        h[..2].copy_from_slice(b"MZ");
        h[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        h
    }

    fn elf_head(data: u8, machine: u16) -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[..4].copy_from_slice(b"\x7FELF");
        h[4] = 2;
        h[5] = data;
        let m = if data == 2 { machine.to_be_bytes() } else { machine.to_le_bytes() };
        h[18..20].copy_from_slice(&m);
        h
    }

    #[test]
    fn every_row_of_the_table() {
        let s = |h: &[u8]| sniff(h, 1 << 20);
        assert_eq!(s(&padded(&[0xFF, 0xD8, 0xFF, 0xE0])), FileClass::Jpeg);
        assert_eq!(s(&padded(b"\x89PNG\r\n\x1a\n")), FileClass::Png);
        assert_eq!(s(&padded(b"PK\x03\x04")), FileClass::Zip);
        assert_eq!(s(&padded(&[0x1F, 0x8B, 0x08])), FileClass::Gzip);
        assert_eq!(s(&padded(b"%PDF-1.7")), FileClass::Pdf);
        assert_eq!(s(&wav_head(1, 2, 16)), FileClass::Wav);
        assert_eq!(s(&padded(b"RIFF\0\0\0\0WAVE")), FileClass::Wav);
        assert_eq!(s(&bmp_head(24, 0)), FileClass::Raster);
        assert_eq!(s(&bmp_head(32, 0)), FileClass::Raster);
        assert_eq!(s(b"P6\n4 4\n255\n"), FileClass::Raster);
        assert_eq!(s(b"P5 # comment\n4\t4 255 "), FileClass::Raster);
        assert_eq!(s(&pe_head(0x8664)), FileClass::Exec(Arch::X86));
        assert_eq!(s(&pe_head(0x014C)), FileClass::Exec(Arch::X86));
        assert_eq!(s(&pe_head(0xAA64)), FileClass::Exec(Arch::Arm64));
        assert_eq!(s(&elf_head(1, 62)), FileClass::Exec(Arch::X86));
        assert_eq!(s(&elf_head(1, 3)), FileClass::Exec(Arch::X86));
        assert_eq!(s(&elf_head(2, 62)), FileClass::Exec(Arch::X86));
        assert_eq!(s(&elf_head(1, 183)), FileClass::Exec(Arch::Arm64));
        let packed: &[&[u8]] = &[
            b"\0\0\0\x18ftypisom",
            b"\0\0\0\x18ftypheic",
            &[0x1A, 0x45, 0xDF, 0xA3, 1],
            b"OggS\0",
            b"fLaC\0",
            b"ID3\x04",
            &[0xFF, 0xFB, 0x90, 0x64],
            b"RIFF\0\0\0\0WEBPVP8L",
            b"RIFF\0\0\0\0AVI LIST",
            &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4],
            &[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00, 0],
            &[0x28, 0xB5, 0x2F, 0xFD, 0],
            b"Rar!\x1a\x07",
            b"BZh91AY",
            &compurr_format::MAGIC,
        ];
        for head in packed {
            assert_eq!(s(&padded(head)), FileClass::Packed, "{head:02X?}");
        }
        assert_eq!(s(b""), FileClass::Unknown);
        assert_eq!(s(b"hello, world"), FileClass::Unknown);
    }

    #[test]
    fn near_misses_are_unknown() {
        let s = |h: &[u8]| sniff(h, 1 << 20);
        assert_eq!(s(&[0xFF, 0xD8]), FileClass::Unknown);
        assert_eq!(s(&padded(b"\x89PNG\r\n\x1a")), FileClass::Unknown);
        assert_eq!(s(&padded(b"PK\x05\x06")), FileClass::Unknown);
        assert_eq!(s(&padded(&[0x1F, 0x8B, 0x07])), FileClass::Unknown);
        assert_eq!(s(&padded(b"%PDF")), FileClass::Unknown);
        assert_eq!(s(&padded(b"RIFF\0\0\0\0WAVX")), FileClass::Unknown);
        // BMP with RLE, 8 bpp, or a header that promises more rows than the file holds
        assert_eq!(s(&bmp_head(24, 1)), FileClass::Unknown);
        assert_eq!(s(&bmp_head(8, 0)), FileClass::Unknown);
        assert_eq!(sniff(&bmp_head(24, 0), 60), FileClass::Unknown);
        // PNM with another maxval, or ASCII PNM
        assert_eq!(s(b"P6\n4 4\n65535\n"), FileClass::Unknown);
        assert_eq!(s(b"P3\n4 4\n255\n"), FileClass::Unknown);
        // PE for another machine, MZ without PE, ELF for another machine
        assert_eq!(s(&pe_head(0x01C4)), FileClass::Unknown);
        let mut mz = pe_head(0x8664);
        mz[0x80] = b'X';
        assert_eq!(s(&mz), FileClass::Unknown);
        assert_eq!(s(&elf_head(1, 40)), FileClass::Unknown);
        // MPEG sync with a reserved layer or a bad bitrate
        assert_eq!(s(&padded(&[0xFF, 0xF9, 0x90, 0x64])), FileClass::Unknown);
        assert_eq!(s(&padded(&[0xFF, 0xFB, 0xF0, 0x64])), FileClass::Unknown);
    }

    #[test]
    fn first_match_wins() {
        // A JPEG that also contains other magics later on is still a JPEG.
        let mut h = vec![0xFF, 0xD8, 0xFF, 0xE1];
        h.extend_from_slice(b"PK\x03\x04%PDF-");
        assert_eq!(sniff(&h, 100), FileClass::Jpeg);
        // RIFF/WAVE is Wav, RIFF/WEBP is Packed.
        assert_eq!(sniff(&padded(b"RIFF\0\0\0\0WAVE"), 64), FileClass::Wav);
    }

    #[test]
    fn block_align_from_the_fmt_chunk() {
        assert_eq!(wav_block_align(&wav_head(1, 2, 16)), Some(4));
        assert_eq!(wav_block_align(&wav_head(1, 1, 8)), Some(1));
        assert_eq!(wav_block_align(&wav_head(1, 2, 24)), Some(6));
        assert_eq!(wav_block_align(&wav_head(3, 2, 32)), Some(8));
        assert_eq!(wav_block_align(&wav_head(1, 0, 16)), None);
        assert_eq!(wav_block_align(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(wav_block_align(&bmp_head(24, 0)), None);
        // the fmt chunk cut off by the end of the head
        let h = wav_head(1, 2, 16);
        assert_eq!(wav_block_align(&h[..30]), None);
    }
}
