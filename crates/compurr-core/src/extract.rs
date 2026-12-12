//! `extract`, `salvage`, `test` and `list` (section 7; section 12 for names and places).

use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use compurr_format::{EntryKind, Index, name_to_wide};

use crate::decode::{self, Archive, Sink};
use crate::journal::{Journal, random_u32, remove_tree};
use crate::{
    Control, Dest, Error, Job, Options, PHASE_EXTRACTING, PHASE_PUBLISHING, PHASE_VERIFYING,
    Summary, WarningKind, Warnings, paths,
};

use crate::io_error;

pub(crate) fn open_archive(archive: &Path) -> Result<Archive, Error> {
    let path = paths::extended(archive).map_err(|e| Error::Io {
        op: "open",
        path: archive.to_owned(),
        code: crate::sys::code(&e),
    })?;
    decode::open(&path)
}

fn counts(index: &Index) -> (u64, u64, u64) {
    let mut files = 0;
    let mut bytes = 0;
    for e in &index.entries {
        if e.kind == EntryKind::File {
            files += 1;
            bytes += e.size;
        }
    }
    (files, index.entries.len() as u64 - files, bytes)
}

fn corrupt(ar: &Archive, mut damage: decode::Damage) -> Error {
    let entries =
        damage.entries(&ar.index).iter().take(1000).map(|&e| ar.index.entry_path(e)).collect();
    Error::Corrupt { archive: paths::display(&ar.path), entries, cause: damage.take_cause() }
}

/// Decodes everything and checks every hash, writing nothing.
pub(crate) fn test(ar: Archive, opts: &Options, ctl: &Control) -> Result<Summary, Error> {
    let started = Instant::now();
    let job = Job::new(ctl, opts.eco);
    let (files, dirs, bytes) = counts(&ar.index);
    ctl.files.store(files, Ordering::Relaxed);
    ctl.dirs.store(dirs, Ordering::Relaxed);
    ctl.total.store(bytes, Ordering::Relaxed);
    ctl.verified.store(0, Ordering::Relaxed);
    ctl.phase.store(PHASE_VERIFYING, Ordering::Relaxed);
    let damage = decode::decode_all(
        &ar,
        &decode::NoSink,
        &ctl.verified,
        crate::budget_bytes(opts),
        crate::workers(opts),
        false,
        &job,
    )?;
    if !damage.is_empty() {
        return Err(corrupt(&ar, damage));
    }
    ctl.verified.store(bytes, Ordering::Relaxed);
    let ms = started.elapsed().as_millis() as u64;
    Ok(Summary {
        output: paths::display(&ar.path),
        files,
        dirs,
        bytes_in: ar.len,
        bytes_out: bytes,
        warnings: Vec::new(),
        warning_count: 0,
        fallbacks: 0,
        retried_without_typed: false,
        routes: Vec::new(),
        pack_ms: 0,
        verify_ms: ms,
        elapsed_ms: ms,
        typed_unit_max_ms: 0,
    })
}

/// Check just the stem before the first dot. Windows also recognises COM/LPT with
/// superscript 1, 2 and 3. Never fold Unicode lookalikes into device names.
fn device(stem: &[u16]) -> bool {
    let end = stem.iter().rposition(|&u| u != u16::from(b' ')).map_or(0, |i| i + 1);
    if !matches!(end, 3 | 4 | 6 | 7) {
        return false;
    }
    let mut name = String::from_utf16_lossy(&stem[..end]);
    name.make_ascii_uppercase();
    matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || name.strip_prefix("COM").or_else(|| name.strip_prefix("LPT")).is_some_and(|digit| {
            matches!(digit.as_bytes(), [b'0'..=b'9']) || matches!(digit, "¹" | "²" | "³")
        })
}

/// Reuse the decoded name. Allocate a second buffer only for overlong components.
fn sanitize(mut out: Vec<u16>, is_file: bool) -> (OsString, bool) {
    let mut changed = false;
    for u in &mut out {
        if *u < 0x20 || b"<>:\"|?*/\\".iter().any(|&c| *u == u16::from(c)) {
            *u = u16::from(b'_');
            changed = true;
        }
    }
    let base_end = out.iter().position(|&u| u == u16::from(b'.')).unwrap_or(out.len());
    if device(&out[..base_end]) {
        out.insert(base_end, u16::from(b'_'));
        changed = true;
    }
    if out.len() > paths::NAME_UNITS_MAX {
        out = paths::fit(&out, paths::NAME_UNITS_MAX, is_file);
        changed = true;
    }
    if matches!(out.last(), Some(32 | 46)) {
        out.truncate(paths::NAME_UNITS_MAX - 1);
        out.push(u16::from(b'_'));
        changed = true;
    }
    (OsString::from_wide(&out), changed)
}

/// Where every entry goes inside the part folder.
struct Layout<'a> {
    index: &'a Index,
    part: PathBuf,
    names: Vec<OsString>,
    written: &'a AtomicU64,
}

impl Layout<'_> {
    fn path(&self, entry: u32) -> PathBuf {
        let mut chain = vec![entry];
        let mut at = entry;
        while let Some(p) = self.index.entries[at as usize].parent {
            chain.push(p);
            at = p;
        }
        let mut path = self.part.clone();
        for &i in chain.iter().rev() {
            path.push(&self.names[i as usize]);
        }
        path
    }
}

struct PosWriter<'a> {
    file: File,
    pos: u64,
    written: &'a AtomicU64,
}

impl Write for PosWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.seek_write(buf, self.pos)?;
        self.pos += n as u64;
        self.written.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for Layout<'_> {
    fn open(&self, entry: u32, off: u64) -> Result<Box<dyn Write + '_>, Error> {
        let path = self.path(entry);
        let file =
            OpenOptions::new().write(true).open(&path).map_err(|e| io_error("write", &path, &e))?;
        Ok(Box::new(PosWriter { file, pos: off, written: self.written }))
    }

    fn write_error(&self, entry: u32, e: io::Error) -> Error {
        io_error("write", &self.path(entry), &e)
    }
}

/// The part folder of an extraction and its journal: the folder is removed with its content on
/// drop unless published, then the journal, unless the folder is still there.
struct PartDir {
    path: PathBuf,
    published: bool,
    journal: Option<Journal>,
}

impl Drop for PartDir {
    fn drop(&mut self) {
        if !self.published
            && remove_tree(&self.path).is_err()
            && let Some(j) = self.journal.take()
        {
            j.keep();
        }
    }
}

/// Sanitised, collision-free names, one per entry: single components, never full paths (the
/// format bounds a full path at 32,767 UTF-16 units; `Layout::path` builds one when it is needed).
fn names(index: &Index, warn: &Warnings) -> Vec<OsString> {
    let mut taken: HashSet<(u32, String)> = HashSet::new();
    let mut out = Vec::with_capacity(index.entries.len());
    for (i, e) in index.entries.iter().enumerate() {
        let (base, mut changed) = sanitize(name_to_wide(&e.name), e.kind == EntryKind::File);
        let parent = e.parent.unwrap_or(u32::MAX);
        let mut available =
            |name: &OsStr| taken.insert((parent, name.to_string_lossy().to_uppercase()));
        let name = if available(&base) {
            base
        } else {
            changed = true;
            (2..)
                .map(|n| paths::numbered(&base, n, e.kind == EntryKind::File))
                .find(|name| available(name))
                .expect("more suffixes than archive entries")
        };
        if changed {
            warn.push_entry(index, i as u32, WarningKind::NameSanitised);
        }
        out.push(name);
    }
    out
}

fn stem(archive: &Path) -> (OsString, bool) {
    let name = archive.file_name().unwrap_or_default();
    let units: Vec<u16> = name.encode_wide().collect();
    let ext: Vec<u16> = ".purr".encode_utf16().collect();
    let has_ext = units.len() > ext.len()
        && String::from_utf16_lossy(&units[units.len() - ext.len()..])
            .eq_ignore_ascii_case(".purr");
    if has_ext {
        (OsString::from_wide(&units[..units.len() - ext.len()]), true)
    } else {
        (name.to_owned(), false)
    }
}

/// Extracts a whole archive (all-or-nothing), or with `salvage` every file that verifies.
pub(crate) fn extract(
    ar: Archive,
    dest: &Dest,
    opts: &Options,
    ctl: &Control,
    salvage: bool,
) -> Result<Summary, Error> {
    let started = Instant::now();
    let job = Job::new(ctl, opts.eco);
    let warn = Warnings::new();
    let index = &ar.index;
    let (files, dirs, bytes) = counts(index);
    for c in [&ctl.packed, &ctl.verified, &ctl.written] {
        c.store(0, Ordering::Relaxed);
    }
    ctl.files.store(files, Ordering::Relaxed);
    ctl.dirs.store(dirs, Ordering::Relaxed);
    ctl.total.store(bytes, Ordering::Relaxed);
    ctl.phase.store(PHASE_EXTRACTING, Ordering::Relaxed);

    let folder = match dest {
        Dest::Dir(d) | Dest::File(d) => {
            let d = paths::extended(d).map_err(|e| io_error("open", d, &e))?;
            std::fs::create_dir_all(&d).map_err(|e| io_error("create", &d, &e))?;
            d
        }
        Dest::Auto => ar.path.parent().map(Path::to_owned).unwrap_or_default(),
    };
    let names = names(index, &warn);
    let tops: Vec<u32> = (0..index.entries.len() as u32)
        .filter(|&i| index.entries[i as usize].parent.is_none())
        .collect();
    let single = !salvage && tops.len() == 1;
    let (archive_stem, had_ext) = stem(&ar.path);
    // The stem is cut, never the suffix, so the result stays apart from the archive's own name.
    let suffixed = |tag: &str| {
        let mut n = paths::fit_name(&archive_stem, tag.len(), false);
        n.push(tag);
        n
    };
    let result_name = if single {
        names[tops[0] as usize].clone()
    } else if salvage {
        suffixed(" salvaged")
    } else if had_ext {
        archive_stem.clone()
    } else {
        suffixed(" extracted")
    };

    // Journal, then the part folder (its name cut to fit in one NTFS name).
    let mut part = loop {
        let mut part_name = paths::fit_name(&result_name, paths::PART_SUFFIX_UNITS, false);
        part_name.push(format!(".part-{:08x}", random_u32()));
        let path = folder.join(part_name);
        let journal = Journal::create(&path)
            .map_err(|e| io_error("create", &crate::data_dir().join("pending"), &e))?;
        match std::fs::create_dir(&path) {
            Ok(()) => {
                break PartDir { path, published: false, journal: Some(journal) };
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error("create", &path, &e)),
        }
    };
    let layout = Layout { index, part: part.path.clone(), names, written: &ctl.written };

    // Folders and empty files first; duplicates are copied after decoding.
    for (i, e) in index.entries.iter().enumerate() {
        job.check()?;
        let path = layout.path(i as u32);
        let made = match e.kind {
            EntryKind::Dir => std::fs::create_dir(&path),
            EntryKind::File if e.dup_of.is_none() => {
                OpenOptions::new().write(true).create_new(true).open(&path).map(|_| ())
            }
            EntryKind::File => Ok(()),
        };
        made.map_err(|e| io_error("create", &path, &e))?;
    }

    let damage = decode::decode_all(
        &ar,
        &layout,
        &ctl.packed,
        crate::budget_bytes(opts),
        crate::workers(opts),
        salvage,
        &job,
    )?;
    let damaged: BTreeSet<u32> = if damage.is_empty() {
        BTreeSet::new()
    } else if salvage {
        damage.entries(index)
    } else {
        return Err(corrupt(&ar, damage));
    };

    for (i, e) in index.entries.iter().enumerate() {
        let i = i as u32;
        if damaged.contains(&i) {
            if e.dup_of.is_none() {
                let _ = std::fs::remove_file(layout.path(i));
            }
            warn.push_entry(index, i, WarningKind::Damaged);
            continue;
        }
        if let Some(c) = e.dup_of {
            job.check()?;
            let (from, to) = (layout.path(c), layout.path(i));
            std::fs::copy(&from, &to).map_err(|e| io_error("write", &to, &e))?;
            ctl.packed.fetch_add(e.size, Ordering::Relaxed);
            ctl.written.fetch_add(e.size, Ordering::Relaxed);
        }
    }

    // Mark of the Web, then modification times and attributes; folders last, deepest first.
    let mut zone = ar.path.clone().into_os_string();
    zone.push(":Zone.Identifier");
    let zone = std::fs::read(PathBuf::from(zone)).ok();
    let meta_warn = |e: &io::Error, i: u32| {
        warn.push_entry(index, i, WarningKind::MetadataNotApplied(crate::sys::code(e)));
    };
    let apply = |i: u32| {
        let e = &index.entries[i as usize];
        let path = layout.path(i);
        if let (Some(zone), EntryKind::File) = (&zone, e.kind) {
            let mut stream = path.clone().into_os_string();
            stream.push(":Zone.Identifier");
            if let Err(err) = std::fs::write(PathBuf::from(stream), zone) {
                meta_warn(&err, i);
            }
        }
        if let Some(t) = e.mtime
            && let Err(err) = crate::sys::set_mtime(&path, t)
        {
            meta_warn(&err, i);
        }
        if let Some(a) = e.attrs
            && let Err(err) = crate::sys::set_attributes(&path, u32::from(a))
        {
            meta_warn(&err, i);
        }
    };
    for i in 0..index.entries.len() as u32 {
        if index.entries[i as usize].kind == EntryKind::File && !damaged.contains(&i) {
            apply(i);
        }
    }
    for i in (0..index.entries.len() as u32).rev() {
        if index.entries[i as usize].kind == EntryKind::Dir {
            apply(i);
        }
    }

    // Publish under a free name.
    ctl.phase.store(PHASE_PUBLISHING, Ordering::Relaxed);
    job.check()?;
    let (from, is_file) = if single {
        (layout.path(tops[0]), index.entries[tops[0] as usize].kind == EntryKind::File)
    } else {
        (part.path.clone(), false)
    };
    let mut n = 1;
    let output = loop {
        let name =
            if n == 1 { result_name.clone() } else { paths::numbered(&result_name, n, is_file) };
        let target = folder.join(&name);
        match crate::sys::move_no_replace(&from, &target) {
            Ok(()) => break target,
            Err(e) if matches!(e.raw_os_error(), Some(80 | 183)) && n < 10_000 => n += 1,
            Err(e) => return Err(io_error("rename", &target, &e)),
        }
    };
    part.published = true;
    // The emptied part folder of a single entry: its journal stays if it cannot go.
    if single
        && std::fs::remove_dir(&part.path).is_err()
        && std::fs::symlink_metadata(&part.path).is_ok()
        && let Some(j) = part.journal.take()
    {
        j.keep();
    }
    drop(part);
    let (warnings, warning_count) = warn.into_parts();
    let out_files = files
        - damaged.iter().filter(|&&i| index.entries[i as usize].kind == EntryKind::File).count()
            as u64;
    let out_bytes: u64 = index
        .entries
        .iter()
        .enumerate()
        .filter(|(i, e)| e.kind == EntryKind::File && !damaged.contains(&(*i as u32)))
        .map(|(_, e)| e.size)
        .sum();
    ctl.packed.store(bytes, Ordering::Relaxed);
    let ms = started.elapsed().as_millis() as u64;
    Ok(Summary {
        output: paths::display(&output),
        files: out_files,
        dirs,
        bytes_in: ar.len,
        bytes_out: out_bytes,
        warnings,
        warning_count,
        fallbacks: 0,
        retried_without_typed: false,
        routes: Vec::new(),
        pack_ms: ms,
        verify_ms: 0,
        elapsed_ms: ms,
        typed_unit_max_ms: 0,
    })
}

#[test]
fn device_stems() {
    for word in
        ["con", "prn", "aux", "nul  ", "conin$", "ConOut$", "COM9", "lpT0", "COM¹", "lpt²", "COM³ "]
    {
        assert!(device(&word.encode_utf16().collect::<Vec<_>>()), "{word}");
    }
    for word in ["", "connection", "NULx", "LPT", "COM11", "LPT 1", "COM⁴", "COM１"] {
        assert!(!device(&word.encode_utf16().collect::<Vec<_>>()), "{word}");
    }
}
