//! Magic-byte sniffing and typed transforms (docs/plan/CONTRACTS.md sections 4 and 6).
//!
//! Pure functions over byte slices: no threads, no file handles, no globals. This crate does not
//! catch panics; `compurr-core` wraps every call to `plan`, `encode` and `decode` in `catch_unwind`.
//!
//! Routes: JPEG_LEPTON (`jpeg.rs`), DEFLATE_PACK (`deflate.rs`, feature `deflate`), PCM_FLAC
//! (`pcm.rs`) and PIXELS (`pixels.rs`). `routes.rs` holds the ship-gate switches; they only
//! affect `plan`. The fault-injection transform of section 6.3 lives in `fault.rs`.

mod body;
#[cfg(feature = "deflate")]
mod deflate;
#[cfg(feature = "fault-injection")]
mod fault;
mod jpeg;
mod pcm;
mod pixels;
mod routes;
mod sniff;

#[cfg(test)]
mod tests;

use std::fmt;

pub use compurr_format::Transform;

/// Declaration order defines the generic archive grouping order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Arch {
    X86,
    Arm64,
}

/// Declaration order defines the generic archive grouping order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum FileClass {
    Jpeg,
    Png,
    /// zip, docx, xlsx, pptx, jar, apk, epub, odt, nupkg, whl
    Zip,
    Gzip,
    Pdf,
    Wav,
    /// BMP (BI_RGB, 24 or 32 bpp), binary PGM/PPM with maxval 255
    Raster,
    /// PE or ELF for x86/x64 or ARM64
    Exec(Arch),
    /// Already-compressed media and archives: stored on sight
    Packed,
    Unknown,
    /// Only returned with the `fault-injection` feature
    Test,
}

/// Bytes of file head `sniff` wants (fewer is fine for short files).
pub const SNIFF_LEN: usize = 4096;
/// Largest typed unit, in original bytes.
pub const UNIT_MAX: u64 = 64 << 20;

/// Classifies by magic bytes only, never by extension. First match in the table of 6.2 wins.
pub fn sniff(head: &[u8], file_len: u64) -> FileClass {
    sniff::sniff(head, file_len)
}

/// For a RIFF/WAVE head: the frame size in bytes (channels x bytes per sample), 1..=256. Used for the DELTA trial.
pub fn wav_block_align(head: &[u8]) -> Option<u16> {
    sniff::wav_block_align(head)
}

/// Random access to one source file.
pub trait ReadAt: Sync {
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Fills `buf` from `offset` or fails.
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()>;
}

/// `ReadAt` over a slice, for tests.
pub struct SliceSource<'a>(pub &'a [u8]);

impl ReadAt for SliceSource<'_> {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        let src = usize::try_from(offset)
            .ok()
            .and_then(|start| self.0.get(start..)?.get(..buf.len()))
            .ok_or(std::io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(src);
        Ok(())
    }
}

/// Opaque result of stream discovery, produced by `plan`, consumed by `encode`.
#[derive(Clone, Debug, Default)]
pub struct Hint {
    #[cfg(feature = "deflate")]
    deflate: Option<deflate::Hint>,
    pcm: Option<pcm::Format>,
    pixels: Option<pixels::Raster>,
}

/// One contiguous range of one file that a typed transform will try to encode.
#[derive(Clone, Debug)]
pub struct Unit {
    pub offset: u64,
    /// 1..=UNIT_MAX
    pub len: u64,
    /// A typed transform
    pub transform: Transform,
    /// Bytes: upper estimate of peak memory inside `encode`, including `raw` and the blob
    pub enc_mem: u64,
    pub hint: Hint,
}

/// True when the class has a typed route and its ship-gate switch is on.
fn route_enabled(class: FileClass) -> bool {
    match class {
        FileClass::Jpeg => routes::JPEG,
        FileClass::Zip => routes::ZIP,
        FileClass::Png => routes::PNG,
        FileClass::Gzip => routes::GZIP,
        FileClass::Pdf => routes::PDF,
        FileClass::Wav => routes::PCM,
        FileClass::Raster => routes::PIXELS,
        FileClass::Test => true,
        FileClass::Exec(_) | FileClass::Packed | FileClass::Unknown => false,
    }
}

/// How much work to spend finding and compressing typed extents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effort {
    Fast,
    Full,
}

/// Finds the typed units of one file. Units are sorted by offset and do not overlap; bytes outside
/// every unit take the generic lane. Returns an empty Vec when the class has no typed route, the
/// file is malformed, a read fails, or a unit would need more than `max_unit_mem` bytes.
pub fn plan(class: FileClass, src: &dyn ReadAt, max_unit_mem: u64, effort: Effort) -> Vec<Unit> {
    if !route_enabled(class) {
        return Vec::new();
    }
    plan_at(class, src, max_unit_mem, effort)
}

/// Memory `plan` needs for a file of `len` bytes on top of a worker's own allowance. The caller
/// must hold it while `plan` runs.
pub fn plan_mem(class: FileClass, len: u64, max_unit_mem: u64, effort: Effort) -> u64 {
    #[cfg(feature = "deflate")]
    if effort == Effort::Full && route_enabled(class) {
        return deflate::plan_mem(class, len, max_unit_mem);
    }
    _ = (class, len, max_unit_mem, effort);
    0
}

/// `plan` without the ship-gate switches. Tests reach every route through it.
#[cfg(test)]
pub(crate) fn plan_any(class: FileClass, src: &dyn ReadAt, max_unit_mem: u64) -> Vec<Unit> {
    plan_at(class, src, max_unit_mem, Effort::Full)
}

fn plan_at(class: FileClass, src: &dyn ReadAt, max_unit_mem: u64, effort: Effort) -> Vec<Unit> {
    match class {
        FileClass::Jpeg => jpeg::plan(src, max_unit_mem, effort),
        FileClass::Pdf if effort == Effort::Fast => Vec::new(),
        #[cfg(feature = "deflate")]
        FileClass::Png | FileClass::Zip | FileClass::Gzip | FileClass::Pdf => {
            deflate::plan(class, src, max_unit_mem, effort)
        }
        FileClass::Wav => pcm::plan(src, max_unit_mem),
        FileClass::Raster => pixels::plan(src, max_unit_mem),
        #[cfg(feature = "fault-injection")]
        FileClass::Test => fault::plan(src, max_unit_mem),
        _ => Vec::new(),
    }
}

#[derive(Debug)]
pub struct Encoded {
    /// Shorter than `raw`
    pub blob: Vec<u8>,
    /// Bytes: upper estimate of peak memory inside `decode`, including the blob and the output
    pub dec_mem: u64,
}

/// Encodes `raw` (exactly the unit's bytes). None when the transform does not apply, fails, or does
/// not pay by the route's own rule; the caller then sends the range through the generic lane.
///
/// Set `verified_later` only when the caller decodes and hashes the stored blob before
/// publication. In that case the encoder may omit its own reconstruction check.
pub fn encode(unit: &Unit, raw: &[u8], effort: Effort, verified_later: bool) -> Option<Encoded> {
    if raw.len() as u64 != unit.len {
        return None;
    }
    #[cfg(not(feature = "deflate"))]
    let _ = (effort, verified_later);
    let enc = match unit.transform {
        #[cfg(feature = "fault-injection")]
        Transform::Test => return fault::encode(raw),
        Transform::JpegLepton => jpeg::encode(raw)?,
        #[cfg(feature = "deflate")]
        Transform::DeflatePack => deflate::encode(unit, raw, effort, verified_later)?,
        Transform::PcmFlac => pcm::encode(unit, raw)?,
        Transform::Pixels => pixels::encode(unit, raw)?,
        _ => return None,
    };
    // Every real route must save at least 1% of the raw bytes.
    pays(enc.blob.len(), raw.len()).then_some(enc)
}

/// The blob is at least 1% smaller than the raw bytes.
fn pays(blob: usize, raw: usize) -> bool {
    (blob as u64) * 100 <= (raw as u64) * 99
}

/// Rebuilds the original bytes of a typed extent. `out` is cleared first and holds exactly
/// `raw_len` bytes on Ok. `mem_limit` is the most memory, in bytes, the call may use including
/// `blob` and `out` (the engine passes the extent's `mem_kib x 1024`); a blob that would need
/// more is refused with `TypedError::Limit` before allocating (section 4).
pub fn decode(
    transform: Transform,
    blob: &[u8],
    raw_len: u64,
    mem_limit: u64,
    out: &mut Vec<u8>,
) -> Result<(), TypedError> {
    out.clear();
    if raw_len > UNIT_MAX && transform != Transform::Test {
        return Err(TypedError::Corrupt("raw_len is larger than a typed unit"));
    }
    let result = match transform {
        #[cfg(feature = "fault-injection")]
        Transform::Test => fault::decode(blob, raw_len, mem_limit, out),
        Transform::JpegLepton => jpeg::decode(blob, raw_len, mem_limit, out),
        #[cfg(feature = "deflate")]
        Transform::DeflatePack => deflate::decode(blob, raw_len, mem_limit, out),
        Transform::PcmFlac => pcm::decode(blob, raw_len, mem_limit, out),
        Transform::Pixels => pixels::decode(blob, raw_len, mem_limit, out),
        _ => Err(TypedError::Unsupported(transform)),
    };
    if result.is_ok() && out.len() as u64 != raw_len {
        out.clear();
        return Err(TypedError::Corrupt("decoded length differs from raw_len"));
    }
    if result.is_err() {
        out.clear();
    }
    result
}

/// FEATURE_* bits this build can decode.
pub fn supported_features() -> u32 {
    let mut bits = compurr_format::FEATURE_JPEG_LEPTON
        | compurr_format::FEATURE_PCM_FLAC
        | compurr_format::FEATURE_PIXELS;
    if cfg!(feature = "deflate") {
        bits |= compurr_format::FEATURE_DEFLATE_PACK;
    }
    if cfg!(feature = "fault-injection") {
        bits |= compurr_format::FEATURE_TEST;
    }
    bits
}

#[derive(Debug)]
pub enum TypedError {
    Corrupt(&'static str),
    /// Built without the feature
    Unsupported(Transform),
    Limit(&'static str),
}

impl fmt::Display for TypedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypedError::Corrupt(why) => write!(f, "corrupt typed blob: {why}"),
            TypedError::Unsupported(t) => {
                write!(f, "this build cannot decode transform {}", t.id())
            }
            TypedError::Limit(why) => write!(f, "typed blob over its memory limit: {why}"),
        }
    }
}

impl std::error::Error for TypedError {}
