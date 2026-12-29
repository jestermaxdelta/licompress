//! Frames, header and trailer (docs/plan/CONTRACTS.md 3.1 to 3.3, 3.7 rules 1 and 2).

use std::io::{Read, SeekFrom, Write};

use crate::{
    END_MAGIC, FRAME_DATA, FRAME_HEADER_LEN, FRAME_INDEX, FRAME_MAX, FormatError, HEADER_FIXED_LEN,
    INDEX_CHUNK, INDEX_RAW_MAX, Index, MAGIC, NOTE, TRAILER_LEN, VERSION, hash128,
};

const FLAG_LAST: u8 = 1;
const INDEX_STORE: u8 = 0;
const INDEX_LZMA2: u8 = 2;
/// Writers keep the index raw when it is shorter than this.
const INDEX_STORE_BELOW: usize = 256;
/// Largest dictionary a writer uses for the index (readers accept up to 2^24).
const INDEX_DICT_LOG2_WRITE_MAX: u32 = 22;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameHeader {
    pub kind: u8,
    pub last: bool,
    pub chunk: u32,
    pub seq: u32,
    pub len: u32,
}

/// First 8 bytes of BLAKE3(header bytes 0..16 ‖ payload).
pub(crate) fn frame_tag(head: &[u8], payload: &[u8]) -> [u8; 8] {
    let mut h = blake3::Hasher::new();
    h.update(&head[..16]);
    h.update(payload);
    let mut tag = [0u8; 8];
    tag.copy_from_slice(&h.finalize().as_bytes()[..8]);
    tag
}

pub(crate) fn frame_bytes(kind: u8, last: bool, chunk: u32, seq: u32, payload: &[u8]) -> [u8; 24] {
    let mut head = [0u8; FRAME_HEADER_LEN];
    head[0] = kind;
    head[1] = if last { FLAG_LAST } else { 0 };
    head[4..8].copy_from_slice(&chunk.to_le_bytes());
    head[8..12].copy_from_slice(&seq.to_le_bytes());
    head[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    let tag = frame_tag(&head, payload);
    head[16..24].copy_from_slice(&tag);
    head
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let mut v = [0u8; 4];
    v.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(v)
}

/// Per-chunk bookkeeping of the writer.
#[derive(Clone, Copy)]
struct Span {
    first: u64,
    last: u64,
    first_offset: u64,
    next_seq: u32,
    closed: bool,
}

pub struct Writer<W: std::io::Write> {
    out: W,
    pos: u64,
    frames: u64,
    spans: Vec<Option<Span>>,
}

impl<W: std::io::Write> Writer<W> {
    /// Writes the header and note.
    pub fn new(mut out: W) -> Result<Self, FormatError> {
        let mut head = [0u8; HEADER_FIXED_LEN];
        head[..8].copy_from_slice(&MAGIC);
        head[8] = VERSION.0;
        head[9] = VERSION.1;
        head[10..12].copy_from_slice(&((HEADER_FIXED_LEN + NOTE.len()) as u16).to_le_bytes());
        out.write_all(&head)?;
        out.write_all(NOTE)?;
        Ok(Writer {
            out,
            pos: (HEADER_FIXED_LEN + NOTE.len()) as u64,
            frames: 0,
            spans: Vec::new(),
        })
    }

    /// Hands everything written so far to the sink.
    pub fn flush(&mut self) -> Result<(), FormatError> {
        Ok(self.out.flush()?)
    }

    /// Bytes written so far (an offset relative to `base`).
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Appends one DATA frame. Returns the offset of its header. The writer remembers, per chunk,
    /// the ordinal of its first and last frame.
    pub fn data_frame(
        &mut self,
        chunk: u32,
        seq: u32,
        last: bool,
        payload: &[u8],
    ) -> Result<u64, FormatError> {
        let offset = self.pos;
        let bad = |why| FormatError::BadFrame { offset, why };
        if payload.is_empty() || payload.len() > FRAME_MAX {
            return Err(FormatError::Limit("frame payload length out of range"));
        }
        if chunk == INDEX_CHUNK {
            return Err(bad("DATA frame with the INDEX chunk id"));
        }
        let slot = chunk as usize;
        if slot >= self.spans.len() {
            self.spans.resize(slot + 1, None);
        }
        let ordinal = self.frames;
        match &mut self.spans[slot] {
            None if seq == 0 => {
                self.spans[slot] = Some(Span {
                    first: ordinal,
                    last: ordinal,
                    first_offset: offset,
                    next_seq: 1,
                    closed: last,
                })
            }
            None => return Err(bad("first frame of a chunk has seq > 0")),
            Some(span) => {
                if span.closed {
                    return Err(bad("frame after the LAST frame of its chunk"));
                }
                if span.next_seq != seq {
                    return Err(bad("seq gap or repeat"));
                }
                span.last = ordinal;
                span.next_seq += 1;
                span.closed = last;
            }
        }
        let head = frame_bytes(FRAME_DATA, last, chunk, seq, payload);
        self.out.write_all(&head)?;
        self.out.write_all(payload)?;
        self.pos += (FRAME_HEADER_LEN + payload.len()) as u64;
        self.frames += 1;
        Ok(offset)
    }

    /// Fills `info.max_unit_mem_kib` (largest `Chunk::mem_kib`) and `info.max_open_mem_kib` (a sweep
    /// over the remembered frame ordinals), validates `index`, writes the INDEX frames and the
    /// trailer. Returns the sink and `archive_len`.
    pub fn finish(mut self, index: &mut Index) -> Result<(W, u64), FormatError> {
        let header_len = (HEADER_FIXED_LEN + NOTE.len()) as u64;
        if self.spans.len() > index.chunks.len() {
            return Err(FormatError::BadIndex("frames were written for a chunk the table lacks"));
        }
        let mut events: Vec<(u64, i64)> = Vec::with_capacity(index.chunks.len() * 2);
        for (i, c) in index.chunks.iter().enumerate() {
            let Some(span) = self.spans.get(i).copied().flatten() else {
                return Err(FormatError::BadIndex("a chunk has no frames"));
            };
            if !span.closed {
                return Err(FormatError::BadIndex("a chunk has no LAST frame"));
            }
            if c.first_frame != span.first_offset {
                return Err(FormatError::BadIndex("first_frame does not match the frames written"));
            }
            if !(header_len..self.pos).contains(&c.first_frame) {
                return Err(FormatError::BadIndex("first_frame out of range"));
            }
            let m = i64::from(c.mem_kib());
            events.push((span.first, m));
            events.push((span.last + 1, -m));
        }
        // A chunk is open from its first through its last frame; at equal ordinals closes go first.
        events.sort_unstable();
        let (mut open, mut max_open) = (0i64, 0i64);
        for (_, delta) in events {
            open += delta;
            max_open = max_open.max(open);
        }
        index.info.max_unit_mem_kib = index.chunks.iter().map(|c| c.mem_kib()).max().unwrap_or(0);
        index.info.max_open_mem_kib = u32::try_from(max_open).unwrap_or(u32::MAX);
        index.validate()?;

        let raw = index.encode();
        if raw.len() as u64 > INDEX_RAW_MAX {
            return Err(FormatError::Limit("index larger than 2^28 bytes"));
        }
        let raw_len = raw.len() as u64;
        let raw_hash = hash128(&raw);
        let (codec, dict_log2, coded) = if raw.len() < INDEX_STORE_BELOW {
            (INDEX_STORE, 0u8, raw)
        } else {
            let log2 = (usize::BITS - (raw.len() - 1).leading_zeros())
                .clamp(12, INDEX_DICT_LOG2_WRITE_MAX);
            let mut options = lzma_rust2::Lzma2Options::with_preset(6);
            options.lzma_options.dict_size = 1 << log2;
            let mut enc = lzma_rust2::Lzma2Writer::new(Vec::new(), options);
            enc.write_all(&raw)?;
            (INDEX_LZMA2, log2 as u8, enc.finish()?)
        };

        let index_offset = self.pos;
        for (seq, piece) in coded.chunks(FRAME_MAX).enumerate() {
            let last = seq + 1 == coded.len().div_ceil(FRAME_MAX);
            let head = frame_bytes(FRAME_INDEX, last, INDEX_CHUNK, seq as u32, piece);
            self.out.write_all(&head)?;
            self.out.write_all(piece)?;
            self.pos += (FRAME_HEADER_LEN + piece.len()) as u64;
        }

        let archive_len = self.pos + TRAILER_LEN as u64;
        let mut t = [0u8; TRAILER_LEN];
        t[0..8].copy_from_slice(&index_offset.to_le_bytes());
        t[8..16].copy_from_slice(&raw_len.to_le_bytes());
        t[16..24].copy_from_slice(&archive_len.to_le_bytes());
        t[24..40].copy_from_slice(&raw_hash);
        t[40..44].copy_from_slice(&index.required_features().to_le_bytes());
        t[44] = codec;
        t[45] = dict_log2;
        let tag = blake3::hash(&t[..48]);
        t[48..56].copy_from_slice(&tag.as_bytes()[..8]);
        t[56..64].copy_from_slice(&END_MAGIC);
        self.out.write_all(&t)?;
        self.out.flush()?;
        self.pos = archive_len;
        Ok((self.out, archive_len))
    }
}

pub struct Reader<R> {
    src: R,
    base: u64,
    header_len: u16,
    index_offset: u64,
    chunk_count: u32,
    /// Offset of the next frame header (relative to `base`).
    pos: u64,
    /// The header returned by `next_header` whose payload has not been read or skipped.
    pending: Option<([u8; FRAME_HEADER_LEN], u64)>,
}

impl<R: std::io::Read + std::io::Seek> Reader<R> {
    /// Section 3.7 rules 1 to 9, in that order: the trailer and header first, then
    /// `required_features & !supported_features` (non-zero is `UnknownFeature`), and only then the
    /// index. Leaves the reader positioned at the first frame.
    pub fn open(src: R, supported_features: u32) -> Result<(Self, Index), FormatError> {
        Self::open_with_size(src, supported_features).map(|(reader, index, _)| (reader, index))
    }

    /// As `open`, returning the authenticated uncompressed index length for memory accounting.
    /// Includes optional sections even when the decoder skips them.
    pub fn open_with_size(
        mut src: R,
        supported_features: u32,
    ) -> Result<(Self, Index, u64), FormatError> {
        let file_len = src.seek(SeekFrom::End(0))?;
        // No valid trailer: Truncated when the file starts with the magic, NotAnArchive otherwise.
        let no_trailer = |src: &mut R| -> Result<FormatError, FormatError> {
            let mut first = [0u8; 8];
            src.seek(SeekFrom::Start(0))?;
            let n = read_up_to(src, &mut first)?;
            Ok(if n == 8 && first == MAGIC {
                FormatError::Truncated
            } else {
                FormatError::NotAnArchive
            })
        };
        if file_len < (HEADER_FIXED_LEN + TRAILER_LEN) as u64 {
            return Err(no_trailer(&mut src)?);
        }
        let mut t = [0u8; TRAILER_LEN];
        src.seek(SeekFrom::Start(file_len - TRAILER_LEN as u64))?;
        src.read_exact(&mut t)?;
        if t[56..64] != END_MAGIC || t[48..56] != blake3::hash(&t[..48]).as_bytes()[..8] {
            return Err(no_trailer(&mut src)?);
        }
        let index_offset = u64_at(&t, 0);
        let index_raw_len = u64_at(&t, 8);
        let archive_len = u64_at(&t, 16);
        let index_hash = &t[24..40];
        let required = u32_at(&t, 40);
        let index_codec = t[44];
        let dict_log2 = t[45];

        // Rule 1.
        let bad = FormatError::BadIndex;
        if archive_len > file_len || archive_len < (HEADER_FIXED_LEN + TRAILER_LEN) as u64 {
            return Err(bad("archive_len does not fit the file"));
        }
        let base = file_len - archive_len;
        let mut head = [0u8; HEADER_FIXED_LEN];
        src.seek(SeekFrom::Start(base))?;
        src.read_exact(&mut head)?;
        if head[..8] != MAGIC {
            return Err(bad("no header magic at the archive start"));
        }
        if head[8] > VERSION.0 {
            return Err(FormatError::NewerVersion { major: head[8] });
        }
        if head[8] != VERSION.0 {
            return Err(bad("unknown major version"));
        }
        let header_len = u16::from_le_bytes([head[10], head[11]]);
        if !(HEADER_FIXED_LEN as u16..=4096).contains(&header_len)
            || u64::from(header_len) > archive_len - TRAILER_LEN as u64
        {
            return Err(bad("header_len out of range"));
        }
        if !(u64::from(header_len)..archive_len - TRAILER_LEN as u64).contains(&index_offset) {
            return Err(bad("index_offset out of range"));
        }
        if index_raw_len > INDEX_RAW_MAX {
            return Err(FormatError::Limit("index_raw_len above 2^28"));
        }
        let missing = required & !supported_features;
        if missing != 0 {
            return Err(FormatError::UnknownFeature { bits: missing });
        }
        let dict_size = match (index_codec, dict_log2) {
            (INDEX_STORE, 0) => 0,
            (INDEX_LZMA2, 12..=24) => 1u32 << dict_log2,
            _ => return Err(bad("unknown index codec or dictionary size")),
        };

        // Rule 2: the INDEX frames decode to exactly index_raw_len bytes with the right hash.
        src.seek(SeekFrom::Start(base + index_offset))?;
        let mut frames = IndexFrames {
            src: &mut src,
            pos: index_offset,
            end: archive_len - TRAILER_LEN as u64,
            seq: 0,
            buf: Vec::new(),
            at: 0,
            done: false,
            error: None,
        };
        let raw = if dict_size == 0 {
            read_capped(&mut frames, index_raw_len)
        } else {
            let mut dec = lzma_rust2::Lzma2Reader::new(&mut frames, dict_size, None);
            read_capped(&mut dec, index_raw_len)
        };
        if let Some(e) = frames.error.take() {
            return Err(e);
        }
        let raw = raw?;
        // The stream must end exactly with the LAST frame.
        if !frames.done || frames.at < frames.buf.len() {
            return Err(bad("bytes after the end of the index stream"));
        }
        if raw.len() as u64 != index_raw_len || hash128(&raw) != index_hash {
            return Err(bad("index length or hash does not match the trailer"));
        }

        // Rules 3 to 9.
        let index = Index::decode(&raw)?;
        drop(raw);
        if index.required_features() != required {
            return Err(bad("required_features does not match the transforms present"));
        }
        if index
            .chunks
            .iter()
            .any(|c| !(u64::from(header_len)..index_offset).contains(&c.first_frame))
        {
            return Err(bad("first_frame out of range"));
        }
        let mut reader = Reader {
            src,
            base,
            header_len,
            index_offset,
            chunk_count: index.chunks.len() as u32,
            pos: 0,
            pending: None,
        };
        reader.seek_frame(u64::from(header_len))?;
        Ok((reader, index, index_raw_len))
    }

    /// A further handle on an archive that `open` already validated (parallel or per-chunk decoding).
    /// Performs no I/O and no checks. The four values come from the first reader.
    pub fn attach(src: R, base: u64, header_len: u16, index_offset: u64, chunk_count: u32) -> Self {
        Reader {
            src,
            base,
            header_len,
            index_offset,
            chunk_count,
            pos: u64::from(header_len),
            pending: None,
        }
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn header_len(&self) -> u16 {
        self.header_len
    }

    pub fn index_offset(&self) -> u64 {
        self.index_offset
    }

    pub fn chunk_count(&self) -> u32 {
        self.chunk_count
    }

    /// Positions the reader at a frame header (an offset relative to `base`).
    pub fn seek_frame(&mut self, offset: u64) -> Result<(), FormatError> {
        if !(u64::from(self.header_len)..=self.index_offset).contains(&offset) {
            return Err(FormatError::BadFrame {
                offset,
                why: "frame offset outside the data frames",
            });
        }
        self.src.seek(SeekFrom::Start(self.base + offset))?;
        self.pos = offset;
        self.pending = None;
        Ok(())
    }

    /// Reads the next DATA frame header and returns it with its offset. Skippable frames are read,
    /// tag-checked and passed over. Returns None at `index_offset`. Must be followed by exactly one
    /// `read_payload` or `skip_payload`.
    pub fn next_header(&mut self) -> Result<Option<(FrameHeader, u64)>, FormatError> {
        if self.pending.is_some() {
            self.skip_payload()?;
        }
        loop {
            let offset = self.pos;
            if offset == self.index_offset {
                return Ok(None);
            }
            let bad = |why| FormatError::BadFrame { offset, why };
            if offset + FRAME_HEADER_LEN as u64 > self.index_offset {
                return Err(bad("frame header runs into the index"));
            }
            let mut head = [0u8; FRAME_HEADER_LEN];
            self.src.read_exact(&mut head)?;
            let len = u32_at(&head, 12);
            if len == 0 || len as usize > FRAME_MAX {
                return Err(bad("payload_len out of range"));
            }
            if offset + (FRAME_HEADER_LEN as u64) + u64::from(len) > self.index_offset {
                return Err(bad("frame runs into the index"));
            }
            let header = FrameHeader {
                kind: head[0],
                last: head[1] & FLAG_LAST != 0,
                chunk: u32_at(&head, 4),
                seq: u32_at(&head, 8),
                len,
            };
            match head[0] {
                FRAME_DATA => {
                    if header.chunk >= self.chunk_count {
                        return Err(bad("DATA frame names a chunk the table lacks"));
                    }
                    self.pending = Some((head, offset));
                    return Ok(Some((header, offset)));
                }
                0x80..=0xFF => {
                    // Skippable: checked like any frame, then passed over.
                    self.pending = Some((head, offset));
                    let mut payload = Vec::new();
                    self.read_payload(&mut payload)?;
                }
                _ => return Err(bad("unknown frame type")),
            }
        }
    }

    /// Reads the payload of the header just returned into `payload` (cleared first) and checks its tag.
    pub fn read_payload(&mut self, payload: &mut Vec<u8>) -> Result<(), FormatError> {
        payload.clear();
        let Some((head, offset)) = self.pending.take() else {
            return Err(FormatError::BadFrame {
                offset: self.pos,
                why: "no frame header to read a payload for",
            });
        };
        let len = u32_at(&head, 12) as usize;
        payload.resize(len, 0);
        self.src.read_exact(payload)?;
        self.pos = offset + (FRAME_HEADER_LEN + len) as u64;
        if frame_tag(&head, payload) != head[16..24] {
            return Err(FormatError::BadTag { offset });
        }
        Ok(())
    }

    /// Seeks past the payload of the header just returned without reading or checking it.
    pub fn skip_payload(&mut self) -> Result<(), FormatError> {
        let Some((head, offset)) = self.pending.take() else {
            return Err(FormatError::BadFrame {
                offset: self.pos,
                why: "no frame header to skip a payload for",
            });
        };
        let len = u64::from(u32_at(&head, 12));
        self.src.seek(SeekFrom::Current(len as i64))?;
        self.pos = offset + FRAME_HEADER_LEN as u64 + len;
        Ok(())
    }

    /// `next_header` followed by `read_payload`.
    pub fn next_frame(
        &mut self,
        payload: &mut Vec<u8>,
    ) -> Result<Option<FrameHeader>, FormatError> {
        match self.next_header()? {
            Some((header, _)) => {
                self.read_payload(payload)?;
                Ok(Some(header))
            }
            None => Ok(None),
        }
    }

    pub fn into_inner(self) -> R {
        self.src
    }
}

/// Reads at most `cap` bytes, growing the buffer only as bytes arrive. One byte more is `Limit`.
/// Every read error is `BadIndex`: `IndexFrames` keeps real I/O and frame errors for the caller,
/// so what reaches this point is the LZMA2 decoder rejecting damaged bytes, whatever its kind.
fn read_capped(src: &mut dyn Read, cap: u64) -> Result<Vec<u8>, FormatError> {
    let mut out = Vec::new();
    src.take(cap + 1)
        .read_to_end(&mut out)
        .map_err(|_| FormatError::BadIndex("the index stream is damaged"))?;
    if out.len() as u64 > cap {
        return Err(FormatError::Limit("index decodes to more than index_raw_len"));
    }
    Ok(out)
}

fn read_up_to<R: Read>(src: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match src.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// The concatenated INDEX frame payloads as one stream. Frame errors are kept in `error` and
/// surface as an I/O error to the codec.
struct IndexFrames<'a, R> {
    src: &'a mut R,
    pos: u64,
    end: u64,
    seq: u32,
    buf: Vec<u8>,
    at: usize,
    done: bool,
    error: Option<FormatError>,
}

impl<R: Read> IndexFrames<'_, R> {
    fn next_frame(&mut self) -> Result<bool, FormatError> {
        loop {
            if self.done {
                return Ok(false);
            }
            let offset = self.pos;
            let bad = |why| FormatError::BadFrame { offset, why };
            if offset + FRAME_HEADER_LEN as u64 > self.end {
                return Err(bad("index frames end before their LAST frame"));
            }
            let mut head = [0u8; FRAME_HEADER_LEN];
            self.src.read_exact(&mut head)?;
            let len = u32_at(&head, 12);
            if len == 0 || len as usize > FRAME_MAX {
                return Err(bad("payload_len out of range"));
            }
            if offset + FRAME_HEADER_LEN as u64 + u64::from(len) > self.end {
                return Err(bad("index frame runs into the trailer"));
            }
            self.buf.resize(len as usize, 0);
            self.src.read_exact(&mut self.buf)?;
            self.pos += FRAME_HEADER_LEN as u64 + u64::from(len);
            if frame_tag(&head, &self.buf) != head[16..24] {
                return Err(FormatError::BadTag { offset });
            }
            self.at = 0;
            match head[0] {
                FRAME_INDEX => {
                    if u32_at(&head, 4) != INDEX_CHUNK {
                        return Err(bad("INDEX frame without the INDEX chunk id"));
                    }
                    if u32_at(&head, 8) != self.seq {
                        return Err(bad("INDEX frame seq gap or repeat"));
                    }
                    self.seq += 1;
                    if head[1] & FLAG_LAST != 0 {
                        self.done = true;
                        if self.pos != self.end {
                            return Err(bad("bytes between the index and the trailer"));
                        }
                    }
                    return Ok(true);
                }
                0x80..=0xFF => {
                    self.buf.clear();
                    continue;
                }
                _ => return Err(bad("unexpected frame type among the INDEX frames")),
            }
        }
    }
}

impl<R: Read> Read for IndexFrames<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.buf.len() {
            match self.next_frame() {
                Ok(true) => {}
                Ok(false) => return Ok(0),
                Err(e) => {
                    self.error = Some(e);
                    return Err(std::io::Error::other("index frame error"));
                }
            }
        }
        let n = out.len().min(self.buf.len() - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// True when `first8` equals `MAGIC`.
pub fn looks_like_archive(first8: &[u8]) -> bool {
    first8 == MAGIC
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn magic_check() {
        assert!(looks_like_archive(&MAGIC));
        assert!(!looks_like_archive(&MAGIC[..7]));
        assert!(!looks_like_archive(b"PK\x03\x04\0\0\0\0"));
    }

    #[test]
    fn attach_keeps_the_four_values() {
        let reader = Reader::attach(Cursor::new(vec![1u8, 2, 3]), 7, 55, 900, 4);
        assert_eq!(
            (reader.base(), reader.header_len(), reader.index_offset(), reader.chunk_count()),
            (7, 55, 900, 4)
        );
        assert_eq!(reader.into_inner().into_inner(), [1, 2, 3]);
    }
}
