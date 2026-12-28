//! Container bytes of a `.purr` archive, version 1.0 (docs/plan/CONTRACTS.md sections 3 and 5,
//! published as docs/FORMAT.md).
//!
//! No file system, no threads. Offsets are relative to `base`, so bytes before the header (a
//! prefix) do not disturb a reader.

#![forbid(unsafe_code)]

#[cfg(test)]
#[path = "tests.rs"]
mod archive_tests;
mod error;
mod frames;
mod index;
mod names;
pub mod varint;

pub use error::FormatError;
pub use frames::{FrameHeader, Reader, Writer, looks_like_archive};
pub use index::{ArchiveInfo, Chunk, Codec, Entry, EntryKind, Extent, Index, Transform};
pub use names::{is_valid_name, name_from_wide, name_to_wide};

pub const MAGIC: [u8; 8] = [0x89, b'P', b'U', b'R', b'R', 0x0D, 0x0A, 0x1A];
pub const END_MAGIC: [u8; 8] = *b"PURREND\x1a";
pub const VERSION: (u8, u8) = (1, 0);
pub const HEADER_FIXED_LEN: usize = 16;
pub const NOTE: &[u8] = b"Compurr archive. Open it with Compurr.\n";
/// Bytes this version writes before the first frame.
pub const HEADER_LEN: u16 = (HEADER_FIXED_LEN + NOTE.len()) as u16;
pub const FRAME_HEADER_LEN: usize = 24;
pub const TRAILER_LEN: usize = 64;
pub const FRAME_MAX: usize = 1 << 20;
pub const CHUNK_MAX: u64 = 64 << 20;
pub const INDEX_RAW_MAX: u64 = 1 << 28;
pub const PPMD_MEM_MAX: u32 = 1 << 26;
pub const MEM_KIB_MAX: u32 = 1 << 22;
/// Longest full path of an entry in UTF-16 units, its components joined by one separator each:
/// what Windows can hold in an extended-length path. A longer one is `BadIndex` (section 3.7).
pub const PATH_UNITS_MAX: u32 = 32_767;
pub const INDEX_CHUNK: u32 = u32::MAX;
/// `Extent::entry` of a discard extent in memory (on disk it is written as `entry_count`).
pub const DISCARD: u32 = u32::MAX;
pub const FRAME_DATA: u8 = 0x01;
pub const FRAME_INDEX: u8 = 0x02;
pub const FEATURE_JPEG_LEPTON: u32 = 1 << 0;
pub const FEATURE_DEFLATE_PACK: u32 = 1 << 1;
pub const FEATURE_PCM_FLAC: u32 = 1 << 2;
pub const FEATURE_PIXELS: u32 = 1 << 3;
pub const FEATURE_TEST: u32 = 1 << 31;

pub type Hash128 = [u8; 16];

/// First 16 bytes of BLAKE3(bytes).
pub fn hash128(bytes: &[u8]) -> Hash128 {
    let mut out = [0u8; 16];
    out.copy_from_slice(&blake3::hash(bytes).as_bytes()[..16]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_the_format() {
        assert_eq!(&MAGIC, b"\x89PURR\r\n\x1a");
        assert_eq!(NOTE.len(), 39);
        assert_eq!(HEADER_FIXED_LEN + NOTE.len(), 55);
        assert_eq!(FRAME_MAX, 1_048_576);
        assert_eq!(CHUNK_MAX, 67_108_864);
        assert_eq!(MEM_KIB_MAX, 4_194_304);
    }

    #[test]
    fn hash128_is_the_blake3_prefix() {
        // BLAKE3 of the empty input starts af1349b9f5f9a1a6a0404dea36dcc949.
        assert_eq!(
            hash128(b""),
            [
                0xaf, 0x13, 0x49, 0xb9, 0xf5, 0xf9, 0xa1, 0xa6, 0xa0, 0x40, 0x4d, 0xea, 0x36, 0xdc,
                0xc9, 0x49
            ]
        );
        assert_ne!(hash128(b"a"), hash128(b"b"));
    }
}
