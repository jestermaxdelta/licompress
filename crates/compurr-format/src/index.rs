//! The in-memory index and its raw form (docs/plan/CONTRACTS.md 3.4 to 3.9).

use std::collections::HashSet;

use crate::{
    CHUNK_MAX, DISCARD, FEATURE_DEFLATE_PACK, FEATURE_JPEG_LEPTON, FEATURE_PCM_FLAC,
    FEATURE_PIXELS, FEATURE_TEST, FormatError, Hash128, MEM_KIB_MAX, PATH_UNITS_MAX, PPMD_MEM_MAX,
    is_valid_name, varint,
};

const SECTION_ARCHIVE: u8 = 0x01;
const SECTION_ENTRIES: u8 = 0x02;
const SECTION_CHUNKS: u8 = 0x03;
/// Sections with this bit set may be skipped by a reader that does not know them.
const SECTION_OPTIONAL: u8 = 0x80;

const FLAG_MTIME: u8 = 1 << 0;
const FLAG_ATTRS: u8 = 1 << 1;
const FLAG_DUP: u8 = 1 << 2;
const FLAG_WTF8: u8 = 1 << 3;
const FLAG_CHANGED: u8 = 1 << 4;
const FLAGS_KNOWN: u8 = 0x1F;
const ATTRS_KNOWN: u8 = 0x07;
const NAME_MAX: u64 = 765;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Codec {
    Store,
    Zstd { window_log: u8 },
    Lzma2 { dict_size: u32 },
    Ppmd7 { order: u8, mem_size: u32 },
}

impl Codec {
    pub fn id(self) -> u8 {
        match self {
            Codec::Store => 0,
            Codec::Zstd { .. } => 1,
            Codec::Lzma2 { .. } => 2,
            Codec::Ppmd7 { .. } => 3,
        }
    }

    /// Parameters inside the ranges of section 3.5.
    fn params_valid(self) -> bool {
        match self {
            Codec::Store => true,
            Codec::Zstd { window_log } => (10..=27).contains(&window_log),
            Codec::Lzma2 { dict_size } => (4_096..=CHUNK_MAX as u32).contains(&dict_size),
            Codec::Ppmd7 { order, mem_size } => {
                (2..=32).contains(&order) && (1 << 20..=PPMD_MEM_MAX).contains(&mem_size)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Transform {
    None,
    BcjX86,
    BcjArm64,
    Delta { distance: u16 },
    JpegLepton,
    DeflatePack,
    PcmFlac,
    Pixels,
    Test,
}

impl Transform {
    /// 0, 1, 2, 3, 16, 17, 18, 19, 126.
    pub fn id(self) -> u8 {
        match self {
            Transform::None => 0,
            Transform::BcjX86 => 1,
            Transform::BcjArm64 => 2,
            Transform::Delta { .. } => 3,
            Transform::JpegLepton => 16,
            Transform::DeflatePack => 17,
            Transform::PcmFlac => 18,
            Transform::Pixels => 19,
            Transform::Test => 126,
        }
    }

    /// True for id >= 16.
    pub fn is_typed(self) -> bool {
        self.id() >= 16
    }

    /// FEATURE_* bit of a typed transform, 0 for byte filters.
    pub fn feature(self) -> u32 {
        match self {
            Transform::JpegLepton => FEATURE_JPEG_LEPTON,
            Transform::DeflatePack => FEATURE_DEFLATE_PACK,
            Transform::PcmFlac => FEATURE_PCM_FLAC,
            Transform::Pixels => FEATURE_PIXELS,
            Transform::Test => FEATURE_TEST,
            Transform::None | Transform::BcjX86 | Transform::BcjArm64 | Transform::Delta { .. } => {
                0
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Entry {
    pub kind: EntryKind,
    /// None = archive root.
    pub parent: Option<u32>,
    /// UTF-8, or WTF-8 when `name_is_wtf8`.
    pub name: Box<[u8]>,
    pub name_is_wtf8: bool,
    /// 0 for directories.
    pub size: u64,
    /// FILETIME.
    pub mtime: Option<u64>,
    /// bit0 READONLY, bit1 HIDDEN, bit2 SYSTEM.
    pub attrs: Option<u8>,
    pub dup_of: Option<u32>,
    pub changed_while_read: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Extent {
    /// `DISCARD` for a discard extent (then `raw_off` = 0 and `hash` is all zero).
    pub entry: u32,
    pub raw_off: u64,
    pub raw_len: u64,
    pub transform: Transform,
    /// == `raw_len` unless `transform.is_typed()`.
    pub enc_len: u64,
    /// 0 unless `transform.is_typed()`.
    pub mem_kib: u32,
    pub hash: Hash128,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Chunk {
    pub codec: Codec,
    pub dec_len: u64,
    pub first_frame: u64,
    pub extents: Vec<Extent>,
}

impl Chunk {
    /// M(chunk) of section 3.9, in KiB.
    pub fn mem_kib(&self) -> u32 {
        const STREAM_BUFFERS: u64 = 2_048;
        const CODEC_FIXED: u64 = 1_024;
        let codec = match self.codec {
            Codec::Store => 0,
            Codec::Zstd { window_log } => {
                (1u64 << u32::from(window_log).min(63)) / 1_024 + CODEC_FIXED
            }
            Codec::Lzma2 { dict_size } => u64::from(dict_size) / 1_024 + CODEC_FIXED,
            Codec::Ppmd7 { mem_size, .. } => u64::from(mem_size) / 1_024 + CODEC_FIXED,
        };
        let typed = self
            .extents
            .iter()
            .filter(|e| e.transform.is_typed())
            .map(|e| e.mem_kib)
            .max()
            .unwrap_or(0);
        u32::try_from(STREAM_BUFFERS + codec + u64::from(typed)).unwrap_or(u32::MAX)
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ArchiveInfo {
    pub writer: (u32, u32, u32),
    pub profile: u8,
    /// `Writer::finish` overwrites it with the largest `Chunk::mem_kib`.
    pub max_unit_mem_kib: u32,
    /// `Writer::finish` overwrites it with what it tracked while writing frames.
    pub max_open_mem_kib: u32,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Index {
    pub info: ArchiveInfo,
    pub entries: Vec<Entry>,
    pub chunks: Vec<Chunk>,
}

impl Index {
    /// The raw form of section 3.4.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();

        let mut body = Vec::new();
        let (major, minor, patch) = self.info.writer;
        varint::put(&mut body, major.into());
        varint::put(&mut body, minor.into());
        varint::put(&mut body, patch.into());
        body.push(self.info.profile);
        varint::put(&mut body, self.info.max_unit_mem_kib.into());
        varint::put(&mut body, self.info.max_open_mem_kib.into());
        varint::put(&mut body, self.entries.len() as u64);
        varint::put(&mut body, self.chunks.len() as u64);
        put_section(&mut out, SECTION_ARCHIVE, &body);

        body.clear();
        for e in &self.entries {
            body.push(match e.kind {
                EntryKind::File => 0,
                EntryKind::Dir => 1,
            });
            body.push(
                (FLAG_MTIME * u8::from(e.mtime.is_some()))
                    | (FLAG_ATTRS * u8::from(e.attrs.is_some()))
                    | (FLAG_DUP * u8::from(e.dup_of.is_some()))
                    | (FLAG_WTF8 * u8::from(e.name_is_wtf8))
                    | (FLAG_CHANGED * u8::from(e.changed_while_read)),
            );
            varint::put(&mut body, e.parent.map_or(0, |p| u64::from(p) + 1));
            varint::put(&mut body, e.name.len() as u64);
            body.extend_from_slice(&e.name);
            if e.kind == EntryKind::File {
                varint::put(&mut body, e.size);
            }
            if let Some(mtime) = e.mtime {
                varint::put(&mut body, mtime);
            }
            if let Some(attrs) = e.attrs {
                body.push(attrs);
            }
            if let Some(dup) = e.dup_of {
                varint::put(&mut body, dup.into());
            }
        }
        put_section(&mut out, SECTION_ENTRIES, &body);

        body.clear();
        let entry_count = self.entries.len() as u64;
        for c in &self.chunks {
            body.push(c.codec.id());
            match c.codec {
                Codec::Store => {}
                Codec::Zstd { window_log } => body.push(window_log),
                Codec::Lzma2 { dict_size } => body.extend_from_slice(&dict_size.to_le_bytes()),
                Codec::Ppmd7 { order, mem_size } => {
                    body.push(order);
                    body.extend_from_slice(&mem_size.to_le_bytes());
                }
            }
            varint::put(&mut body, c.dec_len);
            varint::put(&mut body, c.first_frame);
            varint::put(&mut body, c.extents.len() as u64);
            for x in &c.extents {
                let discard = x.entry == DISCARD;
                varint::put(&mut body, if discard { entry_count } else { x.entry.into() });
                varint::put(&mut body, x.raw_off);
                varint::put(&mut body, x.raw_len);
                body.push(x.transform.id());
                if let Transform::Delta { distance } = x.transform {
                    body.push(distance.wrapping_sub(1) as u8);
                }
                if x.transform.is_typed() {
                    varint::put(&mut body, x.enc_len);
                    varint::put(&mut body, x.mem_kib.into());
                }
                if !discard {
                    body.extend_from_slice(&x.hash);
                }
            }
        }
        put_section(&mut out, SECTION_CHUNKS, &body);
        out
    }

    /// Parses and runs `validate`.
    pub fn decode(raw: &[u8]) -> Result<Index, FormatError> {
        let mut pos = 0;
        let mut last_tag: Option<u8> = None;
        let mut info = None;
        let mut entries = None;
        let mut chunks = None;
        while pos < raw.len() {
            let tag = raw[pos];
            pos += 1;
            let len = varint::get(raw, &mut pos)?;
            if len > (raw.len() - pos) as u64 {
                return Err(FormatError::Limit("index section runs past the end"));
            }
            let body = &raw[pos..pos + len as usize];
            pos += len as usize;
            if last_tag.is_some_and(|t| t >= tag) {
                return Err(FormatError::BadIndex("index sections out of order or repeated"));
            }
            last_tag = Some(tag);
            match tag {
                SECTION_ARCHIVE => info = Some(parse_archive(body)?),
                SECTION_ENTRIES => {
                    let (_, entry_count, _) =
                        info.as_ref().ok_or(FormatError::BadIndex("ENTRIES before ARCHIVE"))?;
                    entries = Some(parse_entries(body, *entry_count)?);
                }
                SECTION_CHUNKS => {
                    let (_, entry_count, chunk_count) =
                        info.as_ref().ok_or(FormatError::BadIndex("CHUNKS before ARCHIVE"))?;
                    if entries.is_none() {
                        return Err(FormatError::BadIndex("CHUNKS before ENTRIES"));
                    }
                    chunks = Some(parse_chunks(body, *entry_count, *chunk_count)?);
                }
                t if t & SECTION_OPTIONAL != 0 => {}
                _ => return Err(FormatError::BadIndex("unknown required index section")),
            }
        }
        let (Some((info, _, _)), Some(entries), Some(chunks)) = (info, entries, chunks) else {
            return Err(FormatError::BadIndex("a required index section is missing"));
        };
        let index = Index { info, entries, chunks };
        index.validate()?;
        Ok(index)
    }

    /// Rules 3 to 9 of section 3.7, except the `first_frame` range, which `Reader::open` checks.
    pub fn validate(&self) -> Result<(), FormatError> {
        let bad = FormatError::BadIndex;
        // Entry ids are u32 and DISCARD is reserved; chunk ids are u32 and INDEX_CHUNK is reserved.
        if self.entries.len() >= DISCARD as usize || self.chunks.len() >= u32::MAX as usize {
            return Err(FormatError::Limit("too many entries or chunks"));
        }

        // Rule 4: entries. The length of every full path is kept as a number, never as a path.
        let mut siblings: HashSet<(Option<u32>, &[u8])> =
            HashSet::with_capacity(self.entries.len());
        let mut path_units: Vec<u32> = Vec::with_capacity(self.entries.len());
        for (i, e) in self.entries.iter().enumerate() {
            let mut units = 0;
            if let Some(p) = e.parent {
                match self.entries.get(p as usize) {
                    Some(parent) if (p as usize) < i && parent.kind == EntryKind::Dir => {}
                    _ => return Err(bad("parent is not an earlier directory")),
                }
                // The parent's path and one separator.
                units = path_units[p as usize] + 1;
            }
            if !is_valid_name(&e.name, e.name_is_wtf8) {
                return Err(bad("invalid entry name"));
            }
            units += utf16_units(&e.name);
            if units > PATH_UNITS_MAX {
                return Err(bad("a path is longer than 32,767 UTF-16 units"));
            }
            path_units.push(units);
            if !siblings.insert((e.parent, &e.name)) {
                return Err(bad("two siblings share a name"));
            }
            if e.attrs.is_some_and(|a| a & !ATTRS_KNOWN != 0) {
                return Err(bad("unknown attribute bit"));
            }
            match e.kind {
                EntryKind::Dir => {
                    if e.size != 0 || e.dup_of.is_some() {
                        return Err(bad("a directory has a size or a dup_of"));
                    }
                }
                EntryKind::File => {
                    if let Some(d) = e.dup_of {
                        match self.entries.get(d as usize) {
                            Some(c)
                                if (d as usize) < i
                                    && c.kind == EntryKind::File
                                    && c.dup_of.is_none()
                                    && c.size == e.size => {}
                            _ => return Err(bad("dup_of is not an earlier equal file")),
                        }
                    }
                }
            }
        }

        drop(siblings);
        drop(path_units);
        // Most extents arrive in file order even when separate files are interleaved.
        // Track the contiguous prefix and sort references only for out-of-order tails.
        let mut covered = vec![0u64; self.entries.len()];
        let mut pending = Vec::new();
        for c in &self.chunks {
            if !c.codec.params_valid() {
                return Err(bad("codec parameters out of range"));
            }
            if !(1..=CHUNK_MAX).contains(&c.dec_len) {
                return Err(bad("chunk dec_len out of range"));
            }
            if c.extents.is_empty() {
                return Err(bad("chunk without extents"));
            }
            let mut sum = 0u64;
            for x in &c.extents {
                if x.raw_len == 0 {
                    return Err(bad("extent of zero length"));
                }
                let typed = x.transform.is_typed();
                if let Transform::Delta { distance } = x.transform
                    && !(1..=256).contains(&distance)
                {
                    return Err(bad("delta distance out of range"));
                }
                if typed {
                    if c.codec != Codec::Store {
                        return Err(bad("typed extent outside a STORE chunk"));
                    }
                    if x.raw_len > CHUNK_MAX
                        || x.enc_len == 0
                        || x.enc_len >= x.raw_len
                        || x.mem_kib > MEM_KIB_MAX
                    {
                        return Err(bad("typed extent lengths or memory out of range"));
                    }
                } else if x.enc_len != x.raw_len || x.mem_kib != 0 {
                    return Err(bad("byte-filter extent changes its length"));
                }
                if x.entry == DISCARD {
                    if x.raw_off != 0 || typed || x.hash != [0; 16] {
                        return Err(bad("malformed discard extent"));
                    }
                } else {
                    let Some(e) = self.entries.get(x.entry as usize) else {
                        return Err(bad("extent names no entry"));
                    };
                    if e.kind != EntryKind::File || e.dup_of.is_some() {
                        return Err(bad("extent names a directory or a duplicate"));
                    }
                    let end = x
                        .raw_off
                        .checked_add(x.raw_len)
                        .filter(|&end| end <= e.size)
                        .ok_or(bad("extent runs past the end of its file"))?;
                    let prefix = &mut covered[x.entry as usize];
                    if x.raw_off == *prefix {
                        *prefix = end;
                    } else {
                        pending.push(x);
                    }
                }
                sum = sum.checked_add(x.enc_len).ok_or(bad("chunk extents overflow"))?;
            }
            if sum != c.dec_len {
                return Err(bad("chunk dec_len is not the sum of its extents"));
            }
        }

        // Rule 7: the extents of every non-dup file tile [0, size) exactly once.
        pending.sort_unstable_by_key(|x| (x.entry, x.raw_off));
        for x in pending {
            let prefix = &mut covered[x.entry as usize];
            if x.raw_off != *prefix {
                return Err(bad("extents of a file overlap or leave a gap"));
            }
            *prefix += x.raw_len;
        }
        for (e, len) in self.entries.iter().zip(covered) {
            if e.dup_of.is_none() && len != e.size {
                return Err(bad("extents of a file do not cover it"));
            }
        }

        // Rule 9.
        let max_unit = self.chunks.iter().map(Chunk::mem_kib).max().unwrap_or(0);
        if self.info.max_unit_mem_kib != max_unit {
            return Err(bad("max_unit_mem_kib does not match the chunks"));
        }
        if self.info.max_open_mem_kib < max_unit {
            return Err(bad("max_open_mem_kib is below max_unit_mem_kib"));
        }
        Ok(())
    }

    pub fn required_features(&self) -> u32 {
        self.chunks.iter().flat_map(|c| &c.extents).fold(0, |bits, e| bits | e.transform.feature())
    }

    /// Path of an entry for messages: components joined with '/', lossy UTF-8.
    pub fn entry_path(&self, entry: u32) -> String {
        let mut parts = Vec::new();
        let mut next = Some(entry);
        // A valid index has parents before children, so the walk ends; the bound covers a bad one.
        for _ in 0..=self.entries.len() {
            let Some(e) = next.and_then(|i| self.entries.get(i as usize)) else {
                break;
            };
            parts.push(String::from_utf8_lossy(&e.name));
            next = e.parent;
        }
        parts.reverse();
        parts.join("/")
    }
}

/// UTF-16 code units of a valid UTF-8 or WTF-8 name: one per character, two for a character
/// outside the Basic Multilingual Plane (a four-byte sequence). At most 765, the name limit.
fn utf16_units(name: &[u8]) -> u32 {
    name.iter()
        .map(|&b| match b {
            0x80..=0xBF => 0,
            0xF0.. => 2,
            _ => 1,
        })
        .sum()
}

fn put_section(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    varint::put(out, body.len() as u64);
    out.extend_from_slice(body);
}

/// A cursor over one section body. Every read checks the bytes left.
struct Body<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Body<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Body { buf, pos: 0 }
    }

    fn left(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn u8(&mut self) -> Result<u8, FormatError> {
        let b = *self.buf.get(self.pos).ok_or(FormatError::BadIndex("index section ends early"))?;
        self.pos += 1;
        Ok(b)
    }

    fn u32_le(&mut self) -> Result<u32, FormatError> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], FormatError> {
        if n > self.left() {
            return Err(FormatError::BadIndex("index section ends early"));
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    fn var(&mut self) -> Result<u64, FormatError> {
        varint::get(self.buf, &mut self.pos)
    }

    fn var_u32(&mut self) -> Result<u32, FormatError> {
        u32::try_from(self.var()?).map_err(|_| FormatError::BadIndex("value does not fit 32 bits"))
    }

    fn end(&self) -> Result<(), FormatError> {
        if self.left() == 0 {
            Ok(())
        } else {
            Err(FormatError::BadIndex("index section holds more than its count"))
        }
    }
}

fn parse_archive(body: &[u8]) -> Result<(ArchiveInfo, u64, u64), FormatError> {
    let mut b = Body::new(body);
    let writer = (b.var_u32()?, b.var_u32()?, b.var_u32()?);
    let profile = b.u8()?;
    let max_unit_mem_kib = b.var_u32()?;
    let max_open_mem_kib = b.var_u32()?;
    let entry_count = b.var()?;
    let chunk_count = b.var()?;
    b.end()?;
    let info = ArchiveInfo { writer, profile, max_unit_mem_kib, max_open_mem_kib };
    Ok((info, entry_count, chunk_count))
}

fn parse_entries(body: &[u8], count: u64) -> Result<Vec<Entry>, FormatError> {
    let mut b = Body::new(body);
    // Every entry takes at least 4 bytes: kind, flags, parent, name_len (and a name byte).
    if count > (b.left() / 4) as u64 {
        return Err(FormatError::Limit("entry count larger than the index can hold"));
    }
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = match b.u8()? {
            0 => EntryKind::File,
            1 => EntryKind::Dir,
            _ => return Err(FormatError::BadIndex("unknown entry kind")),
        };
        let flags = b.u8()?;
        if flags & !FLAGS_KNOWN != 0 {
            return Err(FormatError::BadIndex("unknown entry flag"));
        }
        let parent = match b.var()? {
            0 => None,
            p => Some(
                u32::try_from(p - 1).map_err(|_| FormatError::BadIndex("parent out of range"))?,
            ),
        };
        let name_len = b.var()?;
        if !(1..=NAME_MAX).contains(&name_len) {
            return Err(FormatError::BadIndex("entry name length out of range"));
        }
        let name: Box<[u8]> = b.bytes(name_len as usize)?.into();
        let size = if kind == EntryKind::File { b.var()? } else { 0 };
        let mtime = (flags & FLAG_MTIME != 0).then(|| b.var()).transpose()?;
        let attrs = if flags & FLAG_ATTRS != 0 {
            let a = b.u8()?;
            if a & !ATTRS_KNOWN != 0 {
                return Err(FormatError::BadIndex("unknown attribute bit"));
            }
            Some(a)
        } else {
            None
        };
        let dup_of = (flags & FLAG_DUP != 0).then(|| b.var_u32()).transpose()?;
        entries.push(Entry {
            kind,
            parent,
            name,
            name_is_wtf8: flags & FLAG_WTF8 != 0,
            size,
            mtime,
            attrs,
            dup_of,
            changed_while_read: flags & FLAG_CHANGED != 0,
        });
    }
    b.end()?;
    Ok(entries)
}

fn parse_chunks(body: &[u8], entry_count: u64, count: u64) -> Result<Vec<Chunk>, FormatError> {
    let mut b = Body::new(body);
    // Every chunk takes at least 8 bytes: codec, dec_len, first_frame, extent_count and one
    // discard extent of four bytes.
    if count > (b.left() / 8) as u64 {
        return Err(FormatError::Limit("chunk count larger than the index can hold"));
    }
    let mut chunks = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let codec = match b.u8()? {
            0 => Codec::Store,
            1 => Codec::Zstd { window_log: b.u8()? },
            2 => Codec::Lzma2 { dict_size: b.u32_le()? },
            3 => Codec::Ppmd7 { order: b.u8()?, mem_size: b.u32_le()? },
            _ => return Err(FormatError::BadIndex("unknown codec id")),
        };
        let dec_len = b.var()?;
        let first_frame = b.var()?;
        let extent_count = b.var()?;
        // A discard extent is the shortest: entry, raw_off, raw_len, transform.
        if extent_count > (b.left() / 4) as u64 {
            return Err(FormatError::Limit("extent count larger than the index can hold"));
        }
        let mut extents = Vec::with_capacity(extent_count as usize);
        for _ in 0..extent_count {
            let entry = b.var()?;
            let discard = entry == entry_count;
            if entry > entry_count {
                return Err(FormatError::BadIndex("extent names no entry"));
            }
            let raw_off = b.var()?;
            let raw_len = b.var()?;
            let transform = match b.u8()? {
                0 => Transform::None,
                1 => Transform::BcjX86,
                2 => Transform::BcjArm64,
                3 => Transform::Delta { distance: u16::from(b.u8()?) + 1 },
                16 => Transform::JpegLepton,
                17 => Transform::DeflatePack,
                18 => Transform::PcmFlac,
                19 => Transform::Pixels,
                126 => Transform::Test,
                _ => return Err(FormatError::BadIndex("unknown transform id")),
            };
            let (enc_len, mem_kib) =
                if transform.is_typed() { (b.var()?, b.var_u32()?) } else { (raw_len, 0) };
            let mut hash = [0u8; 16];
            if !discard {
                hash.copy_from_slice(b.bytes(16)?);
            }
            extents.push(Extent {
                entry: if discard { DISCARD } else { entry as u32 },
                raw_off,
                raw_len,
                transform,
                enc_len,
                mem_kib,
                hash,
            });
        }
        chunks.push(Chunk { codec, dec_len, first_frame, extents });
    }
    b.end()?;
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extent(transform: Transform, mem_kib: u32) -> Extent {
        Extent { entry: 0, raw_off: 0, raw_len: 10, transform, enc_len: 10, mem_kib, hash: [0; 16] }
    }

    fn chunk(codec: Codec, extents: Vec<Extent>) -> Chunk {
        Chunk { codec, dec_len: 10, first_frame: 55, extents }
    }

    #[test]
    fn ids() {
        assert_eq!(Codec::Store.id(), 0);
        assert_eq!(Codec::Zstd { window_log: 21 }.id(), 1);
        assert_eq!(Codec::Lzma2 { dict_size: 4 << 20 }.id(), 2);
        assert_eq!(Codec::Ppmd7 { order: 6, mem_size: 1 << 26 }.id(), 3);
        let all = [
            (Transform::None, 0, 0),
            (Transform::BcjX86, 1, 0),
            (Transform::BcjArm64, 2, 0),
            (Transform::Delta { distance: 4 }, 3, 0),
            (Transform::JpegLepton, 16, FEATURE_JPEG_LEPTON),
            (Transform::DeflatePack, 17, FEATURE_DEFLATE_PACK),
            (Transform::PcmFlac, 18, FEATURE_PCM_FLAC),
            (Transform::Pixels, 19, FEATURE_PIXELS),
            (Transform::Test, 126, FEATURE_TEST),
        ];
        for (t, id, feature) in all {
            assert_eq!(t.id(), id);
            assert_eq!(t.is_typed(), id >= 16);
            assert_eq!(t.feature(), feature);
        }
    }

    #[test]
    fn mem_kib_follows_section_3_9() {
        // STORE: stream buffers only.
        assert_eq!(chunk(Codec::Store, vec![extent(Transform::None, 0)]).mem_kib(), 2_048);
        // ZSTD window 2^21: 2,048 + 2,048 + 1,024.
        assert_eq!(chunk(Codec::Zstd { window_log: 21 }, vec![]).mem_kib(), 5_120);
        // LZMA2 with a 4 MiB dictionary: 2,048 + 4,096 + 1,024.
        assert_eq!(chunk(Codec::Lzma2 { dict_size: 4 << 20 }, vec![]).mem_kib(), 7_168);
        // PPMd7 with a 64 MiB model: 2,048 + 65,536 + 1,024.
        let ppmd = Codec::Ppmd7 { order: 6, mem_size: 1 << 26 };
        assert_eq!(chunk(ppmd, vec![]).mem_kib(), 68_608);
        // A STORE chunk of typed extents adds the largest estimate, once.
        let typed = chunk(
            Codec::Store,
            vec![
                extent(Transform::JpegLepton, 300),
                extent(Transform::DeflatePack, 9_000),
                extent(Transform::PcmFlac, 40),
            ],
        );
        assert_eq!(typed.mem_kib(), 2_048 + 9_000);
        // mem_kib of a byte-filter extent is not counted, and nothing overflows.
        let odd = chunk(Codec::Zstd { window_log: 255 }, vec![extent(Transform::None, 77)]);
        assert_eq!(odd.mem_kib(), u32::MAX);
    }

    #[test]
    fn features_and_paths() {
        let entry = |name: &str, parent| Entry {
            kind: EntryKind::Dir,
            parent,
            name: name.as_bytes().into(),
            name_is_wtf8: false,
            size: 0,
            mtime: None,
            attrs: None,
            dup_of: None,
            changed_while_read: false,
        };
        let mut discard = extent(Transform::None, 0);
        discard.entry = DISCARD;
        let index = Index {
            info: ArchiveInfo {
                writer: (0, 1, 0),
                profile: 1,
                max_unit_mem_kib: 0,
                max_open_mem_kib: 0,
            },
            entries: vec![entry("a", None), entry("b", Some(0)), entry("c.txt", Some(1))],
            chunks: vec![
                chunk(Codec::Store, vec![extent(Transform::JpegLepton, 1), discard]),
                chunk(Codec::Store, vec![extent(Transform::PcmFlac, 1)]),
            ],
        };
        assert_eq!(index.required_features(), FEATURE_JPEG_LEPTON | FEATURE_PCM_FLAC);
        assert_eq!(index.entry_path(2), "a/b/c.txt");
        assert_eq!(index.entry_path(0), "a");
        assert_eq!(index.entry_path(99), "");
    }
}
