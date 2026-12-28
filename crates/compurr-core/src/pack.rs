//! `compress` (section 7; PLAN 6.2): scan, classify, dedup, the typed lane, the generic lane, the
//! writer thread, verify and publish.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use compurr_format::{
    ArchiveInfo, CHUNK_MAX, Chunk, Codec, DISCARD, EntryKind, Extent, FRAME_MAX, FormatError,
    Index, MEM_KIB_MAX, Transform, Writer,
};
use compurr_typed::{Effort, FileClass, Unit};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};

use crate::codec::{self, Encoder, Filter, MIB};
use crate::journal::{Journal, random_u32};
use crate::mem::{Gate, Permit, Queue};
use crate::scan::{self, Tree};
use crate::source::Source;
use crate::{
    Control, Dest, Error, FIXED, Job, Options, PHASE_PACKING, PHASE_PUBLISHING, PHASE_VERIFYING,
    Profile, Route, RouteStat, Summary, WarningKind, Warnings, paths,
};

/// Read and frame buffers of one worker, kept outside the admission gate.
const WORKER_OVERHEAD: u64 = 2 * MIB;
const SAMPLE: usize = 64 << 10;
const TRIAL_MAX: u64 = 1 << 20;
const GENERIC_TRIAL: u32 = 128 << 10;
const TRIAL_MODEL: u32 = 4 << 20;
/// Most bytes one compressed chunk of the generic lane holds (section 7, "Chunk sizes"). A chunk
/// is packed, checked and unpacked by one thread, so a big file is cut small enough to keep every
/// worker busy; a cut costs at most one dictionary of context, or PPMd7's start-up.
const SOLID_CHUNK_MAX: u64 = 16 << 20;
/// The same for LZMA2, the slowest codec per byte.
const LZMA2_CHUNK_MAX: u64 = 8 << 20;
/// The same for PPMd7 in the Fast profile, where a chunk must not hold up a small job.
const FAST_TEXT_CHUNK: u64 = 1 << 20;
/// Most text the Fast profile gives to PPMd7. It costs ten times what zstd does, so past this it
/// would decide how long the job takes.
const FAST_TEXT_MAX: u64 = 16 << 20;
/// Typed units are gathered into one chunk up to this many original bytes.
const TYPED_GROUP: u64 = 1 << 20;

pub(crate) fn compress(
    inputs: &[PathBuf],
    dest: &Dest,
    opts: &Options,
    ctl: &Control,
) -> Result<Summary, Error> {
    let started = Instant::now();
    ctl.reset_progress();
    if inputs.is_empty() {
        return Err(Error::NothingToDo);
    }
    let job = Job { compress: true, ..Job::new(ctl, opts.eco) };
    let warn = Warnings::new();
    let mut ext_inputs = Vec::new();
    for p in inputs {
        match paths::extended(p) {
            Ok(x) => ext_inputs.push(x),
            Err(e) => warn.push(p, WarningKind::Unreadable(crate::sys::code(&e))),
        }
    }
    let Some(first) = ext_inputs.first().cloned() else {
        return Err(Error::NothingToDo);
    };
    let (mut part, file) = output(inputs, &first, dest)?;
    let done = AtomicBool::new(false);
    let result = std::thread::scope(|s| {
        // Deletes the part file within 2 s of a cancel, whatever the workers are doing.
        let guard_path = part.path.clone();
        let done = &done;
        let guard = s.spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if ctl.cancel.load(Ordering::Relaxed) {
                    let _ = std::fs::remove_file(&guard_path);
                    return;
                }
                std::thread::park_timeout(Duration::from_millis(50));
            }
        });
        let _stop = StopGuard(done, guard.thread());
        run(&ext_inputs, &mut part, file, opts, &job, &warn, started)
    });
    if ctl.cancel.load(Ordering::Relaxed) && result.is_err() {
        return Err(Error::Cancelled);
    }
    let mut summary = result?;
    drop(part);
    let (warnings, count) = warn.into_parts();
    summary.warnings = warnings;
    summary.warning_count = count;
    summary.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(summary)
}

use crate::io_error;

/// Ends the thread that watches for a cancel when the job ends, by a panic too: the scope around
/// both waits for it.
struct StopGuard<'a>(&'a AtomicBool, &'a std::thread::Thread);

impl Drop for StopGuard<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        self.1.unpark();
    }
}

/// The part file of a compress job and its journal: the part is removed on drop unless published,
/// then the journal, unless the part is still there.
struct Part {
    path: PathBuf,
    folder: PathBuf,
    name: OsString,
    published: bool,
    journal: Option<Journal>,
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.published
            && let Err(e) = std::fs::remove_file(&self.path)
            && e.kind() != io::ErrorKind::NotFound
            && let Some(j) = self.journal.take()
        {
            j.keep();
        }
    }
}

/// Journal first, then `<folder>\<name>.part-<8 hex>` with create-new semantics (the name cut to
/// fit in one NTFS name).
fn create_part(folder: &Path, name: &OsString) -> Result<(Part, File), (Error, bool)> {
    loop {
        let mut part_name = paths::fit_name(name, paths::PART_SUFFIX_UNITS, true);
        part_name.push(format!(".part-{:08x}", random_u32()));
        let path = folder.join(part_name);
        let journal = Journal::create(&path).map_err(|e| {
            let dir = crate::data_dir().join("pending");
            (io_error("create", &dir, &e), false)
        })?;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&path)
        {
            Ok(file) => {
                let part = Part {
                    path,
                    folder: folder.to_owned(),
                    name: name.clone(),
                    published: false,
                    journal: Some(journal),
                };
                return Ok((part, file));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                // Access denied, read-only medium or a missing folder: Downloads may still work.
                let fallback =
                    matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound)
                        || matches!(e.raw_os_error(), Some(3 | 19 | 21 | 5));
                return Err((io_error("create", &folder.join(name), &e), fallback));
            }
        }
    }
}

fn output(inputs: &[PathBuf], first: &Path, dest: &Dest) -> Result<(Part, File), Error> {
    let default_name = || paths::default_output_name(inputs).ok_or(Error::NothingToDo);
    let ext = |p: &Path| {
        paths::extended(p).map_err(|e| Error::Io {
            op: "open",
            path: p.to_owned(),
            code: crate::sys::code(&e),
        })
    };
    let downloads = || {
        crate::sys::downloads_dir().and_then(|d| paths::extended(&d).ok()).ok_or(Error::Io {
            op: "find",
            path: PathBuf::from("Downloads"),
            code: 2,
        })
    };
    let (folder, name, auto) = match dest {
        Dest::File(p) => {
            let p = ext(p)?;
            let name = p.file_name().ok_or(Error::Io {
                op: "create",
                path: paths::display(&p),
                code: 123,
            })?;
            // Over one NTFS name it could never be published: fail before any work.
            if name.encode_wide().count() > paths::NAME_UNITS_MAX {
                return Err(Error::Io { op: "create", path: paths::display(&p), code: 206 });
            }
            let folder = p.parent().map(Path::to_owned).unwrap_or_default();
            (folder, name.to_owned(), false)
        }
        Dest::Dir(d) => {
            let d = ext(d)?;
            std::fs::create_dir_all(&d).map_err(|e| io_error("create", &d, &e))?;
            (d, default_name()?, false)
        }
        Dest::Auto => {
            let folder = if paths::is_root(first) {
                downloads()?
            } else {
                first.parent().map(Path::to_owned).unwrap_or_default()
            };
            (folder, default_name()?, true)
        }
    };
    match create_part(&folder, &name) {
        Ok(x) => Ok(x),
        Err((_, true)) if auto => create_part(&downloads()?, &name).map_err(|(e, _)| e),
        Err((e, _)) => Err(e),
    }
}

fn run(
    inputs: &[PathBuf],
    part: &mut Part,
    file: File,
    opts: &Options,
    job: &Job,
    warn: &Warnings,
    started: Instant,
) -> Result<Summary, Error> {
    let ctl = job.ctl;
    let shown_final = part.folder.join(&part.name);
    let packed = pack(inputs, part, file, &shown_final, opts, job, warn)?;
    let pack_ms = started.elapsed().as_millis() as u64;
    ctl.packed.store(ctl.total.load(Ordering::Relaxed), Ordering::Relaxed);

    let verify_start = Instant::now();
    if let Some(digest) = packed.digest {
        // Every chunk was read back and decoded by the worker that wrote it. What is left is the
        // file table, the end of the file, and that nothing written later touched those chunks.
        ctl.phase.store(PHASE_VERIFYING, Ordering::Relaxed);
        job.check()?;
        crate::fail::packed(&part.path, &shown_final);
        let same = match crate::decode::open(&part.path) {
            Ok(ar) => {
                ar.len == packed.archive_len
                    && index_digest(&ar.index) == digest
                    && ar.frames_intact(job)?
            }
            Err(e @ Error::Io { .. }) => return Err(e),
            Err(_) => false,
        };
        if !same {
            return Err(Error::VerifyFailed { entries: Vec::new() });
        }
        ctl.verified.store(ctl.total.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    let verify_ms = verify_start.elapsed().as_millis() as u64;

    ctl.phase.store(PHASE_PUBLISHING, Ordering::Relaxed);
    job.check()?;
    let output = publish(part)?;
    Ok(Summary {
        output: paths::display(&output),
        files: packed.files,
        dirs: packed.dirs,
        bytes_in: packed.bytes_in,
        bytes_out: packed.archive_len,
        warnings: Vec::new(),
        warning_count: 0,
        fallbacks: packed.fallbacks,
        retried_without_typed: packed.redone,
        routes: packed.routes,
        pack_ms,
        verify_ms,
        elapsed_ms: 0,
        typed_unit_max_ms: packed.typed_unit_max_ms,
    })
}

/// A hash over every field of the file table, to compare the one written with the one read back
/// without holding both.
fn index_digest(index: &Index) -> [u8; 32] {
    struct Digest(blake3::Hasher);
    impl std::hash::Hasher for Digest {
        fn write(&mut self, bytes: &[u8]) {
            self.0.update(bytes);
        }
        fn finish(&self) -> u64 {
            0
        }
    }
    let mut d = Digest(blake3::Hasher::new());
    std::hash::Hash::hash(index, &mut d);
    *d.0.finalize().as_bytes()
}

/// No-replace rename of the part file to its final name, numbering a taken name.
fn publish(part: &mut Part) -> Result<PathBuf, Error> {
    let mut n = 1;
    loop {
        let name = if n == 1 { part.name.clone() } else { paths::numbered(&part.name, n, true) };
        let target = part.folder.join(&name);
        match crate::sys::move_no_replace(&part.path, &target) {
            Ok(()) => {
                part.published = true;
                return Ok(target);
            }
            Err(e) if matches!(e.raw_os_error(), Some(80 | 183)) && n < 10_000 => n += 1,
            Err(e) => return Err(io_error("rename", &target, &e)),
        }
    }
}

/// What packing leaves for the last check, publish and the summary.
struct Packed {
    archive_len: u64,
    /// `index_digest` of the table written; None when the job does not verify.
    digest: Option<[u8; 32]>,
    files: u64,
    dirs: u64,
    bytes_in: u64,
    fallbacks: u64,
    /// A typed unit did not come back from the archive as it was, and went to the generic lane.
    redone: bool,
    routes: Vec<RouteStat>,
    /// The longest single typed `encode` call in milliseconds, rounded up; 0 when none ran.
    typed_unit_max_ms: u64,
}

/// What a file is, from its head and the typed planner.
struct Info {
    class: FileClass,
    text: bool,
    wav_align: Option<u16>,
    plan: FilePlan,
}

// Tiny generic files already fit in the sniff buffer. Keep their full digest in place of
// the unused unit list, so duplicate detection doesn't reopen them or cache their contents.
enum FilePlan {
    Units(Vec<Unit>),
    Tiny([u8; 32]),
}

impl Info {
    fn units(&self) -> &[Unit] {
        match &self.plan {
            FilePlan::Units(units) => units,
            FilePlan::Tiny(_) => &[],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Store,
    Zstd,
    Lzma2,
    Repetitive,
    Ppmd,
}

impl Kind {
    /// Most bytes one chunk of this kind holds. It depends on the kind alone, never on the
    /// worker count or a clock, so the same input gives the same chunks at any `--threads`.
    /// STORE and the fast LZMA2 path for repetitive data keep the format's 64 MiB.
    fn chunk_max(self, fast: bool) -> u64 {
        match self {
            Kind::Ppmd if fast => FAST_TEXT_CHUNK,
            Kind::Lzma2 => LZMA2_CHUNK_MAX,
            Kind::Zstd | Kind::Ppmd => SOLID_CHUNK_MAX,
            Kind::Store | Kind::Repetitive => CHUNK_MAX,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    entry: u32,
    off: u64,
    len: u64,
    transform: Transform,
}

struct ChunkPlan {
    codec: Codec,
    repetitive: bool,
    total: u64,
    pieces: Vec<Piece>,
}

/// Per-entry outcomes gathered from every worker.
#[derive(Default)]
struct Events {
    failed: Mutex<BTreeMap<u32, u32>>,
    changed: Mutex<BTreeSet<u32>>,
    /// A canonical file changed or a read ended early. The value is the first missing
    /// byte, or u64::MAX for a hash mismatch without a short read.
    mismatch: Mutex<BTreeMap<u32, u64>>,
}

impl Events {
    fn mismatch(&self, entry: u32, end: u64) {
        let mut limits = lock(&self.mismatch);
        let limit = limits.entry(entry).or_insert(end);
        *limit = (*limit).min(end);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Each worker claims an exclusive result slot before doing any work. No per-file
/// locks or second result array. A stopped job leaves unclaimed slots empty.
fn parallel<R: Send>(
    n: usize,
    workers: usize,
    job: &Job,
    f: impl Fn(usize) -> Option<R> + Sync,
) -> Vec<Option<R>> {
    if n == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n);
    out.resize_with(n, || None);
    let slots = Mutex::new(out.iter_mut().enumerate());
    std::thread::scope(|s| {
        for _ in 0..workers.min(n) {
            s.spawn(|| {
                crate::sys::worker_thread(job);
                while job.check().is_ok() {
                    let Some((i, slot)) = lock(&slots).next() else {
                        break;
                    };
                    *slot = f(i);
                }
            });
        }
    });
    out
}

/// The ranges of a file in archive order: typed units (with their index) and the gaps between
/// them, gaps cut at CHUNK_MAX.
fn ranges(size: u64, units: &[Unit]) -> impl Iterator<Item = (u64, u64, Option<usize>)> {
    let mut at = 0;
    let mut next = 0;
    std::iter::from_fn(move || {
        if at >= size {
            return None;
        }
        let off = at;
        let unit = units.get(next);
        if let Some(u) = unit.filter(|u| u.offset == at) {
            at += u.len;
            next += 1;
            return Some((off, u.len, Some(next - 1)));
        }
        let len = (unit.map_or(size, |u| u.offset) - at).min(CHUNK_MAX);
        at += len;
        Some((off, len, None))
    })
}

/// Valid UTF-8 (or a UTF-16 byte-order mark) with few control bytes.
fn looks_like_text(head: &[u8]) -> bool {
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    let control = head
        .iter()
        .filter(|&&b| (b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C)) || b == 0x7F)
        .count();
    if control * 50 > head.len() {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none(),
    }
}

fn ext_lower(name: &[u8]) -> impl Iterator<Item = u8> {
    match name.iter().rposition(|&b| b == b'.') {
        Some(i) if i > 0 => &name[i + 1..],
        _ => &[],
    }
    .iter()
    .map(u8::to_ascii_lowercase)
}

/// Coded size of four 64 KiB samples with zstd level 1, against their raw size.
fn sample_choice(src: &Source, size: u64, fast: bool, job: &Job) -> Option<Kind> {
    let n = (size / SAMPLE as u64).min(4);
    let mut buf = vec![0u8; SAMPLE * n as usize];
    let span = size - SAMPLE as u64;
    let mut filled = 0;
    for i in 0..n {
        // Non-overlapping samples spread over the file.
        let off =
            if n > 1 { (u128::from(span) * u128::from(i) / u128::from(n - 1)) as u64 } else { 0 };
        let n = src.read_full_at(off, &mut buf[filled..filled + SAMPLE]).ok()?;
        if n != SAMPLE {
            return None;
        }
        filled += n;
    }
    let coded = codec::zstd_size(&buf[..filled], 1);
    if coded >= (filled as u64 * 99).div_ceil(100) {
        return Some(Kind::Store);
    }
    // Short repeated records and long runs need very little history. Check each region
    // independently so copies of the same random block don't look like short repeats.
    if !fast
        && size >= TRIAL_MAX
        && coded <= filled as u64 / 200
        && buf
            .as_chunks::<SAMPLE>()
            .0
            .iter()
            .all(|part| codec::zstd_size(part, 1) <= SAMPLE as u64 / 200)
    {
        // Padded databases can have empty pages at all four original positions. Probe
        // between them too, scaling up to another 4 MiB without growing the buffer.
        let checks = size.div_ceil(SOLID_CHUNK_MAX).clamp(4, 64);
        for i in 0..checks {
            job.check().ok()?;
            let off = (u128::from(span) * u128::from(2 * i + 1) / u128::from(2 * checks)) as u64;
            let part = &mut buf[..SAMPLE];
            if src.read_full_at(off, part).ok()? != SAMPLE
                || codec::zstd_size(part, 1) > SAMPLE as u64 / 200
            {
                return None;
            }
        }
        return Some(Kind::Repetitive);
    }
    None
}

/// A mid-file sample of at most `max` bytes.
fn mid_sample(src: &Source, size: u64, max: u64) -> Option<Vec<u8>> {
    let len = max.min(size);
    let mut buf = vec![0u8; len as usize];
    let n = src.read_full_at((size - len) / 2, &mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

fn trial_mem(wav: bool) -> u64 {
    if wav {
        return 3 * TRIAL_MAX + codec::enc_estimate(Codec::Lzma2 { dict_size: TRIAL_MAX as u32 });
    }
    // The two trials run consecutively. Only the sample survives the first encoder.
    u64::from(GENERIC_TRIAL)
        + codec::enc_estimate(Codec::Lzma2 { dict_size: GENERIC_TRIAL }).max(codec::enc_estimate(
            Codec::Ppmd7 { order: codec::PPMD_ORDER, mem_size: TRIAL_MODEL },
        ))
}

/// The generic codec and byte filter of one file (PLAN 6.3).
fn choose(
    info: &Info,
    size: u64,
    has_typed: bool,
    path: impl FnOnce() -> PathBuf,
    fast: bool,
    gate: &Gate,
    job: &Job,
) -> (Kind, Transform) {
    let plain = if fast { Kind::Zstd } else { Kind::Lzma2 };
    if info.class == FileClass::Packed {
        return (Kind::Store, Transform::None);
    }
    if has_typed {
        return (plain, Transform::None);
    }
    match info.class {
        FileClass::Exec(compurr_typed::Arch::X86) => return (plain, Transform::BcjX86),
        FileClass::Exec(compurr_typed::Arch::Arm64) => return (plain, Transform::BcjArm64),
        _ => {}
    }
    let big = size >= SAMPLE as u64;
    let src = if big {
        match Source::open(&path(), size, false) {
            Ok(s) => Some(s),
            Err(_) => return (plain, Transform::None),
        }
    } else {
        None
    };
    if let Some(src) = &src
        && let Some(kind) = sample_choice(src, size, fast, job)
    {
        return (kind, Transform::None);
    }
    if fast {
        let ppmd = info.text
            || src.filter(|_| (TRIAL_MAX..=FAST_TEXT_MAX).contains(&size)).is_some_and(|src| {
                let stop = || job.check().is_err();
                let trial = || {
                    let _permit = gate.acquire(trial_mem(false), &|| job.stopped()).ok()?;
                    let sample = mid_sample(&src, size, u64::from(GENERIC_TRIAL))?;
                    let order = codec::PPMD_ORDER_FAST;
                    let ppmd = codec::ppmd_size(&sample, order, TRIAL_MODEL, &stop)?;
                    Some(ppmd * 100 <= codec::zstd_size(&sample, codec::ZSTD_LEVEL) * 88)
                };
                trial().unwrap_or(false)
            });
        return (if ppmd { Kind::Ppmd } else { Kind::Zstd }, Transform::None);
    }
    let Some(src) = src.filter(|_| size >= TRIAL_MAX || info.class == FileClass::Wav) else {
        return if info.text {
            (Kind::Ppmd, Transform::None)
        } else {
            (Kind::Lzma2, Transform::None)
        };
    };
    let Ok(_permit) = gate.acquire(trial_mem(info.class == FileClass::Wav), &|| job.stopped())
    else {
        return (Kind::Lzma2, Transform::None);
    };
    // Trials pause with the job and end at once on a cancel.
    let stop = || job.check().is_err();
    if info.class == FileClass::Wav {
        if let Some(d) = info.wav_align
            && let Some(sample) = mid_sample(&src, size, TRIAL_MAX)
            && let Some(plain_size) = codec::lzma2_size(&sample, TRIAL_MAX as u32, &stop)
            && let Some(delta_size) =
                codec::lzma2_size(&codec::delta(&sample, d), TRIAL_MAX as u32, &stop)
            && delta_size * 100 <= plain_size * 97
        {
            return (Kind::Lzma2, Transform::Delta { distance: d });
        }
        return (Kind::Lzma2, Transform::None);
    }
    let Some(sample) = mid_sample(&src, size, u64::from(GENERIC_TRIAL)) else {
        return (Kind::Lzma2, Transform::None);
    };
    let lzma = codec::lzma2_size(&sample, GENERIC_TRIAL, &stop);
    let ppmd = lzma.and_then(|_| codec::ppmd_size(&sample, codec::PPMD_ORDER, TRIAL_MODEL, &stop));
    let (Some(lzma), Some(ppmd)) = (lzma, ppmd) else {
        return (Kind::Lzma2, Transform::None);
    };
    if ppmd * 100 <= lzma * 99 {
        (Kind::Ppmd, Transform::None)
    } else {
        (Kind::Lzma2, Transform::None)
    }
}

/// The codec of a generic chunk of `total` bytes whose encoder must fit in `cap` bytes.
fn chunk_codec(kind: Kind, total: u64, cap: u64, fast: bool) -> Codec {
    let order = if fast { codec::PPMD_ORDER_FAST } else { codec::PPMD_ORDER };
    match kind {
        Kind::Store => Codec::Store,
        Kind::Repetitive => Codec::Lzma2 { dict_size: codec::LZMA2_DICT_MIN },
        Kind::Zstd => Codec::Zstd { window_log: codec::ZSTD_WINDOW_LOG },
        Kind::Lzma2 => {
            let mut dict = total
                .next_power_of_two()
                .clamp(u64::from(codec::LZMA2_DICT_MIN), u64::from(codec::LZMA2_DICT_MAX))
                as u32;
            while dict > codec::LZMA2_DICT_MIN
                && codec::enc_estimate(Codec::Lzma2 { dict_size: dict }) > cap
            {
                dict /= 2;
            }
            Codec::Lzma2 { dict_size: dict }
        }
        Kind::Ppmd => {
            let mut mem = total
                .saturating_mul(8)
                .next_power_of_two()
                .clamp(u64::from(codec::PPMD_MEM_MIN), u64::from(compurr_format::PPMD_MEM_MAX))
                as u32;
            let est = |mem_size| codec::enc_estimate(Codec::Ppmd7 { order, mem_size });
            while mem > codec::PPMD_MEM_MIN && est(mem) > cap {
                mem /= 2;
            }
            Codec::Ppmd7 { order, mem_size: mem }
        }
    }
}

/// Messages to the writer thread.
enum Msg {
    Frame {
        chunk: u32,
        seq: u32,
        last: bool,
        payload: Vec<u8>,
    },
    /// Everything received so far goes to the file; the answer is where `chunk` starts.
    Flush {
        chunk: u32,
        reply: SyncSender<u64>,
    },
    Finish(Box<Index>),
}

/// The part file, with the write failpoints.
struct PartOut {
    file: File,
    fault: Option<(u64, i32)>,
    written: u64,
}

impl Write for PartOut {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut n = buf.len();
        if let Some((limit, code)) = self.fault {
            if self.written >= limit {
                return Err(io::Error::from_raw_os_error(code));
            }
            n = n.min((limit - self.written) as usize);
        }
        let n = self.file.write(&buf[..n])?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

struct Written {
    archive_len: u64,
    chunk_bytes: Vec<u64>,
    index: Box<Index>,
}

/// The only thread that writes the part file. Stops at a cancel or when every sender is gone.
fn writer(file: File, part: &Path, shown: &Path, rx: Receiver<Msg>, job: &Job) -> Option<Written> {
    crate::sys::worker_thread(job);
    let fail = |e: FormatError| match e {
        FormatError::Io(e) => job.fail(io_error("write", shown, &e)),
        _ => job.fail(Error::Internal("the archive writer refused its input")),
    };
    let out = PartOut { file, fault: crate::fail::write_fault(part), written: 0 };
    let mut w = match Writer::new(BufWriter::with_capacity(256 << 10, out)) {
        Ok(w) => w,
        Err(e) => {
            fail(e);
            return None;
        }
    };
    let mut first = Vec::new();
    let mut bytes: Vec<u64> = Vec::new();
    loop {
        let msg = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => {
                if job.stopped() {
                    return None;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return None,
        };
        if job.stopped() {
            return None;
        }
        match msg {
            Msg::Frame { chunk, seq, last, payload } => {
                let at = match w.data_frame(chunk, seq, last, &payload) {
                    Ok(at) => at,
                    Err(e) => {
                        fail(e);
                        return None;
                    }
                };
                let c = chunk as usize;
                if first.len() <= c {
                    first.resize(c + 1, 0);
                    bytes.resize(c + 1, 0);
                }
                if seq == 0 {
                    first[c] = at;
                }
                bytes[c] += payload.len() as u64;
                job.ctl.written.store(w.position(), Ordering::Relaxed);
            }
            Msg::Flush { chunk, reply } => {
                if let Err(e) = w.flush() {
                    fail(e);
                    return None;
                }
                let _ = reply.send(first.get(chunk as usize).copied().unwrap_or(0));
            }
            Msg::Finish(mut index) => {
                for (i, c) in index.chunks.iter_mut().enumerate() {
                    c.first_frame = first.get(i).copied().unwrap_or(0);
                }
                bytes.resize(index.chunks.len(), 0);
                let (buffered, archive_len) = match w.finish(&mut index) {
                    Ok(x) => x,
                    Err(e) => {
                        fail(e);
                        return None;
                    }
                };
                let synced = buffered
                    .into_inner()
                    .map_err(|e| e.into_error())
                    .and_then(|out| out.file.sync_all());
                if let Err(e) = synced {
                    fail(FormatError::Io(e));
                    return None;
                }
                job.ctl.written.store(archive_len, Ordering::Relaxed);
                return Some(Written { archive_len, chunk_bytes: bytes, index });
            }
        }
    }
}

/// Cuts a chunk's coded stream into frames of at most FRAME_MAX. A full frame is sent only when
/// more bytes follow, so `finish` always sends a non-empty LAST frame.
struct FrameSink<'a> {
    tx: &'a SyncSender<Msg>,
    chunk: u32,
    seq: u32,
    buf: Vec<u8>,
}

impl<'a> FrameSink<'a> {
    fn new(tx: &'a SyncSender<Msg>, chunk: u32) -> Self {
        FrameSink { tx, chunk, seq: 0, buf: Vec::new() }
    }

    fn send(&mut self, last: bool) -> io::Result<()> {
        let payload = std::mem::take(&mut self.buf);
        self.tx
            .send(Msg::Frame { chunk: self.chunk, seq: self.seq, last, payload })
            .map_err(|_| io::Error::other("the writer stopped"))?;
        self.seq += 1;
        Ok(())
    }

    fn finish(mut self) -> io::Result<()> {
        self.send(true)
    }
}

impl Write for FrameSink<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len() == FRAME_MAX {
            self.send(false)?;
        }
        if self.buf.capacity() == 0 {
            self.buf.reserve_exact(FRAME_MAX);
        }
        let n = data.len().min(FRAME_MAX - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Shared state of one pack pass.
struct Pass<'a, 'j> {
    tree: &'a Tree,
    job: &'a Job<'j>,
    gate: &'a Gate,
    events: &'a Events,
    /// Range hashes dedup took of every canonical file, sorted.
    canon: &'a HashMap<u32, Vec<RangeHash>>,
    workers: usize,
    budget: u64,
    fast: bool,
    /// The part file when every chunk is read back and checked, else None.
    check: Option<&'a Path>,
    outcome: &'a Outcome,
}

/// What the workers of one pack pass count.
#[derive(Default)]
struct Outcome {
    /// Typed units that went to the generic lane.
    fallbacks: AtomicU64,
    /// One of them because it did not come back from the archive as it was.
    redone: AtomicBool,
    /// Chunks whose generic stream did not come back as it was.
    bad: Mutex<Vec<(u32, Option<u32>)>>,
    /// The longest typed `encode` call so far, in milliseconds.
    unit_ms: AtomicU64,
}

/// Offset, length and hash of one range of a canonical file.
type RangeHash = (u64, u64, [u8; 16]);

impl Pass<'_, '_> {
    fn canon_check(&self, entry: u32, off: u64, len: u64, hash: &[u8; 16]) {
        if let Some(list) = self.canon.get(&entry)
            && list.binary_search(&(off, len, *hash)).is_err()
        {
            self.events.mismatch(entry, u64::MAX);
        }
    }
}

fn pack(
    inputs: &[PathBuf],
    part: &Part,
    file: File,
    shown_final: &Path,
    opts: &Options,
    job: &Job,
    warn: &Warnings,
) -> Result<Packed, Error> {
    let ctl = job.ctl;
    let budget = crate::budget_bytes(opts);
    let workers = crate::workers(opts);
    let fast = opts.profile == Profile::Fast;
    let mut tree = scan::scan(inputs, &part.path, budget, job, warn)?;
    if tree.entries.is_empty() {
        return Err(Error::NothingToDo);
    }
    ctl.phase.store(PHASE_PACKING, Ordering::Relaxed);
    let reserve = FIXED + tree.table_bytes + workers as u64 * WORKER_OVERHEAD;
    let gate = Gate::new(budget.saturating_sub(reserve).max(16 * MIB));

    // Classify and plan typed units.
    let files: Vec<u32> = (0..tree.entries.len() as u32)
        .filter(|&i| {
            let e = &tree.entries[i as usize];
            e.kind == EntryKind::File && e.size > 0
        })
        .collect();
    let typed_on = opts.typed;
    let effort = if fast { Effort::Fast } else { Effort::Full };
    let infos: Vec<Option<Info>> = parallel(files.len(), workers, job, |k| {
        let entry = files[k];
        let size = tree.entries[entry as usize].size;
        let path = tree.path(entry);
        let src = match Source::open(&path, size, false) {
            Ok(s) => s,
            Err(e) => {
                warn.push(&path, WarningKind::Unreadable(crate::sys::code(&e)));
                return None;
            }
        };
        let mut buf = [0; compurr_typed::SNIFF_LEN];
        let len = size.min(buf.len() as u64) as usize;
        let n = src.read_full_at(0, &mut buf[..len]).unwrap_or(0);
        let head = &buf[..n];
        let class = compurr_typed::sniff(head, size);
        let mut units = Vec::new();
        if typed_on {
            let want = compurr_typed::plan_mem(class, size, gate.capacity(), effort);
            let _permit = match want {
                0 => None,
                _ => Some(gate.acquire(want, &|| job.stopped()).ok()?),
            };
            units = std::panic::catch_unwind(AssertUnwindSafe(|| {
                compurr_typed::plan(class, &src, gate.capacity(), effort)
            }))
            .unwrap_or_default();
            let mut at = 0;
            let valid = units.iter().all(|u| {
                let ok = u.offset >= at
                    && u.len >= 1
                    && u.len <= compurr_typed::UNIT_MAX
                    && u.offset.checked_add(u.len).is_some_and(|end| end <= size)
                    && u.transform.is_typed();
                at = u.offset.saturating_add(u.len);
                ok
            });
            if !valid {
                units.clear();
            }
        }
        Some(Info {
            class,
            text: size < TRIAL_MAX && looks_like_text(head),
            wav_align: compurr_typed::wav_block_align(head),
            plan: if units.is_empty() && n as u64 == size && files.len() > 1 {
                FilePlan::Tiny(*blake3::hash(head).as_bytes())
            } else {
                FilePlan::Units(units)
            },
        })
    });
    job.merge(job.check())?;

    let canon = dedup(&mut tree, &files, &infos, workers, fast, job);
    job.check()?;

    let events = Events::default();
    let outcome = Outcome::default();
    let (tx, rx) = mpsc::sync_channel::<Msg>(4);
    let written = std::thread::scope(|s| {
        let w = s.spawn(|| writer(file, &part.path, shown_final, rx, job));
        let pass = Pass {
            tree: &tree,
            job,
            gate: &gate,
            events: &events,
            canon: &canon,
            workers,
            budget,
            fast,
            check: opts.verify.then_some(&part.path),
            outcome: &outcome,
        };
        let result = lanes(&pass, &files, &infos, &tx);
        let result = result.and_then(|(chunks, bad_canon)| {
            let index = build_index(tree, &files, &infos, chunks, &bad_canon, &events, warn, opts);
            if index.entries.is_empty() {
                return Err(Error::NothingToDo);
            }
            // Release scan metadata before the writer allocates the encoded index.
            drop((infos, files, canon));
            tx.send(Msg::Finish(Box::new(index))).map_err(|_| Error::Cancelled)
        });
        drop(tx);
        let written = w.join().unwrap_or(None);
        job.merge(result)?;
        written.ok_or(Error::Cancelled)
    })?;

    let index = &written.index;
    let bad = outcome.bad.into_inner().unwrap_or_else(|e| e.into_inner());
    if !bad.is_empty() {
        let damage = crate::decode::Damage { bad, cause: None };
        let entries = damage.entries(index).into_iter().take(1000);
        return Err(Error::VerifyFailed {
            entries: entries.map(|e| index.entry_path(e)).collect(),
        });
    }
    let routes = route_stats(index, &written.chunk_bytes);
    let files_n = routes.iter().map(|r| r.files).sum();
    Ok(Packed {
        archive_len: written.archive_len,
        digest: opts.verify.then(|| index_digest(index)),
        files: files_n,
        dirs: index.entries.len() as u64 - files_n,
        bytes_in: routes.iter().map(|r| r.bytes_in).sum(),
        fallbacks: outcome.fallbacks.into_inner(),
        redone: outcome.redone.into_inner(),
        routes,
        typed_unit_max_ms: outcome.unit_ms.into_inner(),
    })
}

/// Files of equal size compared by a hash of their first and last 64 KiB, then in full. Sets
/// `dup_of` and returns the range hashes of every canonical file: one per range of `ranges`, and
/// for a range longer than an LZMA2 chunk also one per piece that codec would cut it into, so
/// the pack pass finds the hash of its extent whichever codec the file gets.
fn dedup(
    tree: &mut Tree,
    files: &[u32],
    infos: &[Option<Info>],
    workers: usize,
    fast: bool,
    job: &Job,
) -> HashMap<u32, Vec<RangeHash>> {
    let cuts = [SOLID_CHUNK_MAX, if fast { FAST_TEXT_CHUNK } else { LZMA2_CHUNK_MAX }];
    let size_of = |k: usize| tree.entries[files[k] as usize].size;
    let mut by_size = HashMap::new();
    for (k, info) in infos.iter().enumerate() {
        if let Some(info) = info {
            let (count, typed) = by_size.entry(size_of(k)).or_insert((0usize, false));
            *count += 1;
            *typed |= !info.units().is_empty();
        }
    }
    let candidates = || {
        infos.iter().enumerate().filter_map(|(k, info)| {
            let info = info.as_ref()?;
            (by_size[&size_of(k)].0 > 1).then_some((k, &info.plan))
        })
    };
    let reads: Vec<_> = candidates()
        .filter_map(|(k, plan)| matches!(plan, FilePlan::Units(_)).then_some(k))
        .collect();
    let head_tail = parallel(reads.len(), workers, job, |i| {
        let k = reads[i];
        let entry = files[k];
        let size = size_of(k);
        let src = Source::open(&tree.path(entry), size, false).ok()?;
        let mut h = blake3::Hasher::new();
        let first = size.min(SAMPLE as u64) as usize;
        let mut buf = vec![0u8; first];
        if src.read_full_at(0, &mut buf).ok()? != first {
            return None;
        }
        h.update(&buf);
        if size > SAMPLE as u64 {
            let tail = (size - SAMPLE as u64).max(SAMPLE as u64);
            let len = (size - tail) as usize;
            if src.read_full_at(tail, &mut buf[..len]).ok()? != len {
                return None;
            }
            h.update(&buf[..len]);
        }
        Some(*h.finalize().as_bytes())
    });
    // Consume hashes in scan order so the earliest matching file is canonical.
    // A generic file up to 128 KiB needs no more I/O or range hashing.
    drop(reads);
    let mut samples = head_tail.into_iter();
    let mut groups = HashMap::new();
    let mut pending = Vec::new();
    let mut duplicates = Vec::new();
    let mut canon = HashMap::new();
    for (k, plan) in candidates() {
        let hash = match plan {
            FilePlan::Tiny(h) => *h,
            FilePlan::Units(_) => match samples.next().flatten() {
                Some(h) => h,
                None => continue,
            },
        };
        let size = size_of(k);
        let (first, queued) = groups.entry((size, hash)).or_insert((k, false));
        if *first == k {
            continue;
        }
        if size <= 2 * SAMPLE as u64 && !by_size[&size].1 {
            let entry = files[*first];
            duplicates.push((files[k], entry));
            canon.entry(entry).or_insert_with(|| vec![(0, size, hash[..16].try_into().unwrap())]);
        } else {
            if !*queued {
                pending.push(*first);
                *queued = true;
            }
            pending.push(k);
        }
    }
    drop(samples);
    drop(groups);
    drop(by_size);
    pending.sort_unstable();
    let full = parallel(pending.len(), workers, job, |i| {
        let k = pending[i];
        let entry = files[k];
        let size = size_of(k);
        let units = infos[k].as_ref()?.units();
        let src = Source::open(&tree.path(entry), size, false).ok()?;
        let mut whole = blake3::Hasher::new();
        let mut list = Vec::new();
        let mut buf = vec![0u8; size.min(1 << 20) as usize];
        let hash16 = |h: &blake3::Hasher| {
            let mut out = [0u8; 16];
            out.copy_from_slice(&h.finalize().as_bytes()[..16]);
            out
        };
        for (off, len, _) in ranges(size, units) {
            let mut part = blake3::Hasher::new();
            // The piece the read is in, for every size a chunk may cut the range into.
            let mut pieces: Vec<_> = cuts
                .iter()
                .filter(|&&cut| len > cut)
                .map(|&cut| (cut, 0, blake3::Hasher::new()))
                .collect();
            let mut done = 0;
            while done < len {
                if job.stopped() {
                    return None;
                }
                let next = pieces.iter().map(|(cut, at, _)| at + cut).min().unwrap_or(len);
                let n = (len.min(next) - done).min(buf.len() as u64) as usize;
                if src.read_full_at(off + done, &mut buf[..n]).ok()? != n {
                    return None;
                }
                whole.update(&buf[..n]);
                if len != size {
                    part.update(&buf[..n]);
                }
                done += n as u64;
                for (cut, at, piece) in &mut pieces {
                    piece.update(&buf[..n]);
                    if done == len || done == *at + *cut {
                        list.push((off + *at, done - *at, hash16(piece)));
                        piece.reset();
                        *at = done;
                    }
                }
            }
            list.push((off, len, hash16(if len == size { &whole } else { &part })));
        }
        list.sort_unstable();
        Some((*whole.finalize().as_bytes(), list))
    });
    let mut first = HashMap::new();
    for (k, result) in pending.into_iter().zip(full) {
        if let Some((hash, list)) = result {
            let entry = files[k];
            let (id, ranges) = first.entry((size_of(k), hash)).or_insert((entry, list));
            if *id != entry {
                duplicates.push((entry, *id));
                canon.entry(*id).or_insert_with(|| std::mem::take(ranges));
            }
        }
    }
    for (entry, first) in duplicates {
        tree.entries[entry as usize].dup_of = Some(first);
    }
    canon
}

/// Every chunk of the archive, in id order, and the canonical files whose duplicates had to be
/// packed as ordinary files.
fn lanes(
    pass: &Pass,
    files: &[u32],
    infos: &[Option<Info>],
    tx: &SyncSender<Msg>,
) -> Result<(Vec<Chunk>, BTreeSet<u32>), Error> {
    let tree = pass.tree;
    let units_of = |k: usize| infos[k].as_ref().map_or(&[][..], Info::units);
    let (typed, plain): (Vec<usize>, Vec<usize>) = (0..files.len())
        .filter(|&k| infos[k].is_some() && tree.entries[files[k] as usize].dup_of.is_none())
        .partition(|&k| !units_of(k).is_empty());

    // Typed units and the files without any run side by side.
    let units: Vec<_> =
        typed.iter().flat_map(|&k| units_of(k).iter().map(move |u| (files[k], u))).collect();
    let accepted: Vec<_> = units.iter().map(|_| AtomicBool::new(false)).collect();
    let mut works = Vec::new();
    let mut from = 0;
    while from < units.len() {
        // Small units share a chunk; a large one has its own, so nothing waits for its turn.
        let mut to = from + 1;
        let mut len = units[from].1.len;
        while to < units.len() && len + units[to].1.len <= TYPED_GROUP {
            len += units[to].1.len;
            to += 1;
        }
        works.push(Work::Typed(&units[from..to], &accepted[from..to]));
        from = to;
    }
    let mut text_left = FAST_TEXT_MAX;
    let plans = generic_plans(pass, files, infos, &plain, &|_| &[], &mut text_left);
    works.extend(plans.iter().map(Work::Generic));
    let mut chunks = run_works(pass, &works, 0, tx)?;
    drop(works);

    // What the typed units left over: the bytes between them and the units that stay generic.
    let accepted: Vec<_> = accepted.into_iter().map(AtomicBool::into_inner).collect();
    let mut spans = HashMap::new();
    let mut at = 0;
    for &k in &typed {
        let n = units_of(k).len();
        spans.insert(k, &accepted[at..at + n]);
        at += n;
    }
    let plans = generic_plans(pass, files, infos, &typed, &|k| spans[&k], &mut text_left);
    chunks.extend(run_generic(pass, &plans, chunks.len(), tx)?);

    // Duplicates of a canonical file that changed or failed are packed as ordinary files.
    let bad_canon: BTreeSet<u32> = {
        let failed = lock(&pass.events.failed);
        let mismatch = lock(&pass.events.mismatch);
        pass.canon
            .keys()
            .copied()
            .filter(|c| failed.contains_key(c) || mismatch.contains_key(c))
            .collect()
    };
    if !bad_canon.is_empty() {
        let demoted: Vec<usize> = (0..files.len())
            .filter(|&k| {
                tree.entries[files[k] as usize].dup_of.is_some_and(|c| bad_canon.contains(&c))
            })
            .collect();
        let plans = generic_plans(pass, files, infos, &demoted, &|_| &[], &mut text_left);
        chunks.extend(run_generic(pass, &plans, chunks.len(), tx)?);
    }
    Ok((chunks, bad_canon))
}

/// What one worker does at a time. Each makes one chunk.
enum Work<'a> {
    /// Typed units into a STORE chunk, and whether the chunk holds each of them.
    Typed(&'a [(u32, &'a Unit)], &'a [AtomicBool]),
    Generic(&'a ChunkPlan),
}

impl Work<'_> {
    /// Memory the encoder needs.
    fn mem(&self) -> u64 {
        match self {
            Work::Typed(units, _) => units.iter().map(|u| u.1.enc_mem).max().unwrap_or(0),
            Work::Generic(plan) => codec::enc_estimate(plan.codec),
        }
    }

    /// Rough time it takes to pack and check, in nanoseconds of one thread. It only decides what
    /// starts first, so that no long task is left to run alone at the end.
    fn cost(&self) -> u64 {
        match self {
            Work::Typed(units, _) => units
                .iter()
                .map(|(_, u)| {
                    u.len
                        * match u.transform {
                            Transform::JpegLepton => 100,
                            Transform::PcmFlac => 30,
                            _ => 1000,
                        }
                })
                .sum(),
            Work::Generic(plan) => {
                plan.total
                    * match plan.codec {
                        Codec::Store => 2,
                        Codec::Zstd { .. } => 15,
                        Codec::Lzma2 { .. } if plan.repetitive => 20,
                        Codec::Lzma2 { .. } => 550,
                        Codec::Ppmd7 { .. } => 360,
                    }
            }
        }
    }
}

fn run_generic(
    pass: &Pass,
    plans: &[ChunkPlan],
    first_id: usize,
    tx: &SyncSender<Msg>,
) -> Result<Vec<Chunk>, Error> {
    let works: Vec<_> = plans.iter().map(Work::Generic).collect();
    run_works(pass, &works, first_id, tx)
}

/// Packs and checks one chunk per work, as many side by side as memory allows and the longest
/// first. Work `i` becomes chunk `first_id + i`, whatever order they run in.
fn run_works(
    pass: &Pass,
    works: &[Work],
    first_id: usize,
    tx: &SyncSender<Msg>,
) -> Result<Vec<Chunk>, Error> {
    let job = pass.job;
    let mut tasks: Vec<_> = works.iter().enumerate().map(|(i, w)| (w.mem(), i)).collect();
    // One that needs a large part of the memory finds it free only at the start.
    let large = pass.gate.capacity() / 4;
    tasks.sort_by_cached_key(|&(mem, i)| std::cmp::Reverse((mem > large, works[i].cost())));
    let queue = Mutex::new(Queue::new(tasks));
    let done: Vec<OnceLock<Chunk>> = works.iter().map(|_| OnceLock::new()).collect();
    std::thread::scope(|s| {
        for _ in 0..pass.workers.min(works.len()) {
            s.spawn(|| {
                crate::sys::worker_thread(job);
                while job.check().is_ok() {
                    let next = pass.gate.next_task(&queue, 2 * pass.workers, &|| job.stopped());
                    let Some((i, permit)) = next else {
                        break;
                    };
                    match work_chunk(pass, &works[i], (first_id + i) as u32, tx, permit) {
                        Ok(chunk) => _ = done[i].set(chunk),
                        Err(e) => job.fail(e),
                    }
                }
            });
        }
    });
    job.merge(job.check())?;
    done.into_iter()
        .map(|c| c.into_inner().ok_or(Error::Internal("a chunk was not encoded")))
        .collect()
}

/// Packs one chunk, then reads it back from the part file, decodes it and checks every hash.
fn work_chunk<'a>(
    pass: &Pass<'a, '_>,
    work: &Work,
    id: u32,
    tx: &SyncSender<Msg>,
    mut permit: Permit<'a>,
) -> Result<Chunk, Error> {
    let job = pass.job;
    let mut chunk = match work {
        Work::Typed(units, accepted) => typed_chunk(pass, units, accepted, id, tx)?,
        Work::Generic(plan) => encode_chunk(pass, plan, id, tx)?,
    };
    let Some(path) = pass.check else {
        return Ok(chunk);
    };
    let (reply, start) = mpsc::sync_channel(1);
    tx.send(Msg::Flush { chunk: id, reply }).map_err(|_| Error::Cancelled)?;
    chunk.first_frame = start.recv().map_err(|_| Error::Cancelled)?;
    let want = (u64::from(chunk.mem_kib()) * 1024).saturating_sub(WORKER_OVERHEAD);
    if want > permit.held() {
        // Nothing is held while waiting, so whoever has the memory can finish.
        drop(permit);
        permit = pass.gate.acquire(want, &|| job.stopped())?;
    }
    permit.shrink(want);
    let damage = crate::decode::check_chunk(path, id, &chunk, pass.gate, job)?;
    let packed: Vec<_> = match work {
        Work::Typed(_, accepted) => accepted.iter().filter(|a| a.load(Ordering::Relaxed)).collect(),
        Work::Generic(_) => Vec::new(),
    };
    for (extent, _) in damage {
        let Some((k, unit)) = extent.and_then(|k| Some((k, packed.get(k as usize)?))) else {
            lock(&pass.outcome.bad).push((id, extent));
            continue;
        };
        // The blob stays as bytes nobody reads, and the unit is packed again without its coder.
        let ext = &mut chunk.extents[k as usize];
        job.ctl.packed.fetch_sub(ext.raw_len, Ordering::Relaxed);
        *ext = discard(ext.enc_len, Transform::None);
        unit.store(false, Ordering::Relaxed);
        pass.outcome.fallbacks.fetch_add(1, Ordering::Relaxed);
        pass.outcome.redone.store(true, Ordering::Relaxed);
    }
    Ok(chunk)
}

/// One typed unit through its coder. None when it is better off in the generic lane.
fn typed_unit(pass: &Pass, entry: u32, unit: &Unit) -> Option<(Vec<u8>, Extent)> {
    let e = &pass.tree.entries[entry as usize];
    let src = Source::open(&pass.tree.path(entry), e.size, true).ok()?;
    let mut raw = vec![0u8; unit.len as usize];
    if src.read_full_at(unit.offset, &mut raw).ok()? != raw.len() {
        return None;
    }
    if src.moved(e.mtime) {
        lock(&pass.events.changed).insert(entry);
    }
    // Timed for the report only (`typed_unit_max_ms`, the longest wait a cancel can meet): no
    // route or coder is ever chosen from a clock.
    let started = Instant::now();
    let enc = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let effort = if pass.fast { Effort::Fast } else { Effort::Full };
        compurr_typed::encode(unit, &raw, effort, pass.check.is_some())
    }));
    let ms = started.elapsed().as_nanos().div_ceil(1_000_000) as u64;
    pass.outcome.unit_ms.fetch_max(ms, Ordering::Relaxed);
    let enc = enc.ok().flatten()?;
    let mem_kib = enc.dec_mem.div_ceil(1024);
    let fits = 2048 + mem_kib <= (pass.budget - FIXED) / 1024 && mem_kib <= u64::from(MEM_KIB_MAX);
    if enc.blob.is_empty() || enc.blob.len() >= raw.len() || !fits {
        return None;
    }
    let hash = compurr_format::hash128(&raw);
    pass.canon_check(entry, unit.offset, unit.len, &hash);
    let extent = Extent {
        entry,
        raw_off: unit.offset,
        raw_len: unit.len,
        transform: unit.transform,
        enc_len: enc.blob.len() as u64,
        mem_kib: mem_kib as u32,
        hash,
    };
    Some((enc.blob, extent))
}

/// Typed units, coded one after the other into a STORE chunk of their own.
fn typed_chunk(
    pass: &Pass,
    units: &[(u32, &Unit)],
    accepted: &[AtomicBool],
    id: u32,
    tx: &SyncSender<Msg>,
) -> Result<Chunk, Error> {
    let gone = |_| Error::Cancelled;
    let mut sink = FrameSink::new(tx, id);
    let mut chunk = Chunk { codec: Codec::Store, dec_len: 0, first_frame: 0, extents: Vec::new() };
    for ((entry, unit), accepted) in units.iter().zip(accepted) {
        pass.job.check()?;
        let Some((blob, extent)) = typed_unit(pass, *entry, unit) else {
            pass.outcome.fallbacks.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        sink.write_all(&blob).map_err(gone)?;
        pass.job.ctl.packed.fetch_add(extent.raw_len, Ordering::Relaxed);
        chunk.dec_len += extent.enc_len;
        chunk.extents.push(extent);
        accepted.store(true, Ordering::Relaxed);
    }
    if chunk.extents.is_empty() {
        // Every unit went to the generic lane; the chunk id must stay valid.
        sink.write_all(&[0]).map_err(gone)?;
        chunk.extents.push(discard(1, Transform::None));
        chunk.dec_len = 1;
    }
    sink.finish().map_err(gone)?;
    Ok(chunk)
}

/// Codec choice for `todo` files and their generic pieces packed into chunk plans.
fn generic_plans<'a>(
    pass: &Pass,
    files: &[u32],
    infos: &[Option<Info>],
    todo: &[usize],
    accepted: &(dyn Fn(usize) -> &'a [bool] + Sync),
    text_left: &mut u64,
) -> Vec<ChunkPlan> {
    let tree = pass.tree;
    let choice = |k: usize| {
        let entry = files[k];
        let info = infos[k].as_ref().expect("live file");
        let size = tree.entries[entry as usize].size;
        choose(
            info,
            size,
            accepted(k).contains(&true),
            || tree.path(entry),
            pass.fast,
            pass.gate,
            pass.job,
        )
    };
    // Only files large enough for sampling can need I/O or a trial encoder.
    let large: Vec<_> = todo
        .iter()
        .copied()
        .filter(|&k| tree.entries[files[k] as usize].size >= SAMPLE as u64)
        .collect();
    let choices = parallel(large.len(), pass.workers, pass.job, |i| Some(choice(large[i])));
    drop(large);
    let mut choices = choices.into_iter();
    let mut chosen = Vec::with_capacity(todo.len());
    for &k in todo {
        if pass.job.stopped() {
            return Vec::new();
        }
        let small = tree.entries[files[k] as usize].size < SAMPLE as u64;
        let Some(choice) = (if small { Some(choice(k)) } else { choices.next().flatten() }) else {
            return Vec::new();
        };
        chosen.push(choice);
    }
    if pass.fast {
        // PPMd7 is worth its time on text, but only while there is little of it: the smallest
        // files first, as they gain the most from sharing a chunk.
        let size = |i: usize| tree.entries[files[todo[i]] as usize].size;
        let mut text: Vec<_> = (0..todo.len()).filter(|&i| chosen[i].0 == Kind::Ppmd).collect();
        text.sort_by_key(|&i| size(i));
        for i in text {
            if size(i) > *text_left {
                chosen[i].0 = Kind::Zstd;
            } else {
                *text_left -= size(i);
            }
        }
    }
    let mut pieces = Vec::new();
    for (&k, (kind, transform)) in todo.iter().zip(chosen) {
        let entry = files[k];
        let size = tree.entries[entry as usize].size;
        let info = infos[k].as_ref().expect("live file");
        let acc = accepted(k);
        for (off, len, unit) in ranges(size, if acc.is_empty() { &[] } else { info.units() }) {
            if unit.is_some_and(|u| acc[u]) {
                continue;
            }
            // A range longer than a chunk of its codec is cut from its start.
            let mut at = 0;
            while at < len {
                let part = (len - at).min(kind.chunk_max(pass.fast));
                pieces.push((
                    kind,
                    info.class,
                    Piece { entry, off: off + at, len: part, transform },
                ));
                at += part;
            }
        }
    }
    pieces.sort_unstable_by(|a, b| {
        let ea = &tree.entries[a.2.entry as usize];
        let eb = &tree.entries[b.2.entry as usize];
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then_with(|| ext_lower(&ea.name).cmp(ext_lower(&eb.name)))
            .then_with(|| ea.name.cmp(&eb.name))
            .then_with(|| (a.2.entry, a.2.off).cmp(&(b.2.entry, b.2.off)))
    });
    let cap = pass.gate.capacity();
    let mut plans: Vec<(Kind, u64, Vec<Piece>)> = Vec::new();
    for (kind, _, piece) in pieces {
        match plans.last_mut() {
            Some((k, total, list))
                if *k == kind && *total + piece.len <= kind.chunk_max(pass.fast) =>
            {
                *total += piece.len;
                list.push(piece);
            }
            _ => plans.push((kind, piece.len, vec![piece])),
        }
    }
    plans
        .into_iter()
        .map(|(kind, total, pieces)| ChunkPlan {
            codec: chunk_codec(kind, total, cap, pass.fast),
            repetitive: kind == Kind::Repetitive,
            total,
            pieces,
        })
        .collect()
}

fn discard(len: u64, transform: Transform) -> Extent {
    Extent {
        entry: DISCARD,
        raw_off: 0,
        raw_len: len,
        transform,
        enc_len: len,
        mem_kib: 0,
        hash: [0; 16],
    }
}

/// One generic chunk: every piece read in 64 KiB steps through its byte filter into the codec.
fn encode_chunk(
    pass: &Pass,
    plan: &ChunkPlan,
    id: u32,
    tx: &SyncSender<Msg>,
) -> Result<Chunk, Error> {
    let job = pass.job;
    let stopped = |_| {
        if job.stopped() {
            Error::Cancelled
        } else {
            Error::Internal("a codec failed while encoding")
        }
    };
    let zstd = matches!(plan.codec, Codec::Zstd { .. });
    let mut enc = Encoder::new(plan.codec, FrameSink::new(tx, id), plan.total, plan.repetitive)
        .map_err(stopped)?;
    let mut extents = Vec::with_capacity(plan.pieces.len());
    let mut dec_len = 0u64;
    let mut buf = vec![0u8; plan.total.min(64 << 10) as usize];
    for piece in &plan.pieces {
        let entry = &pass.tree.entries[piece.entry as usize];
        let path = pass.tree.path(piece.entry);
        let mut fed = 0u64;
        let mut hasher = blake3::Hasher::new();
        let mut failed = None;

        match Source::open(&path, entry.size, true) {
            Err(e) => failed = Some(crate::sys::code(&e)),
            Ok(src) => {
                let mut filter = Filter::new(piece.transform, &mut enc);
                while fed < piece.len {
                    job.check()?;
                    let want = ((piece.len - fed) as usize).min(buf.len());
                    match src.read_at(piece.off + fed, &mut buf[..want]) {
                        Ok(0) => break,
                        Ok(n) => {
                            hasher.update(&buf[..n]);
                            filter.write_all(&buf[..n]).map_err(stopped)?;
                            fed += n as u64;
                            job.ctl.packed.fetch_add(n as u64, Ordering::Relaxed);
                        }
                        Err(e) => {
                            failed = Some(crate::sys::code(&e).max(1));
                            break;
                        }
                    }
                }
                filter.finish().map_err(stopped)?;
                if src.moved(entry.mtime) {
                    lock(&pass.events.changed).insert(piece.entry);
                }
            }
        }
        match failed {
            Some(code) => {
                lock(&pass.events.failed).entry(piece.entry).or_insert(code);
                if fed > 0 {
                    extents.push(discard(fed, piece.transform));
                }
            }
            None => {
                if fed < piece.len {
                    pass.events.mismatch(piece.entry, piece.off + fed);
                }
                if fed > 0 {
                    let mut hash = [0u8; 16];
                    hash.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
                    pass.canon_check(piece.entry, piece.off, fed, &hash);
                    extents.push(Extent {
                        entry: piece.entry,
                        raw_off: piece.off,
                        raw_len: fed,
                        transform: piece.transform,
                        enc_len: fed,
                        mem_kib: 0,
                        hash,
                    });
                }
            }
        }
        dec_len += fed;
        // zstd recorded the chunk's size up front: the bytes a file did not give become zeros.
        let pad = if zstd { piece.len - fed } else { 0 };
        if pad > 0 {
            buf.fill(0);
            let mut left = pad;
            while left > 0 {
                job.check()?;
                let n = (left as usize).min(buf.len());
                enc.write_all(&buf[..n]).map_err(stopped)?;
                left -= n as u64;
            }
            extents.push(discard(pad, Transform::None));
            dec_len += pad;
        }
    }
    if dec_len == 0 {
        // Every file of the chunk vanished before giving a byte; the chunk id must stay valid.
        enc.write_all(&[0]).map_err(stopped)?;
        extents.push(discard(1, Transform::None));
        dec_len = 1;
    }
    let sink = enc.finish().map_err(stopped)?;
    sink.finish().map_err(stopped)?;
    Ok(Chunk { codec: plan.codec, dec_len, first_frame: 0, extents })
}

/// Entries left out of the archive: unreadable at classification or failed while packed.
fn dropped_entries(files: &[u32], infos: &[Option<Info>], events: &Events) -> BTreeSet<u32> {
    let mut out: BTreeSet<u32> = lock(&events.failed).keys().copied().collect();
    for (k, info) in infos.iter().enumerate() {
        if info.is_none() {
            out.insert(files[k]);
        }
    }
    out
}

/// The index: dropped entries removed, their bytes and bytes beyond a file's readable prefix
/// turned into discard extents, sizes and flags as read.
#[allow(clippy::too_many_arguments)]
fn build_index(
    mut tree: Tree,
    files: &[u32],
    infos: &[Option<Info>],
    mut chunks: Vec<Chunk>,
    bad_canon: &BTreeSet<u32>,
    events: &Events,
    warn: &Warnings,
    opts: &Options,
) -> Index {
    let dropped = dropped_entries(files, infos, events);
    for (&entry, &code) in lock(&events.failed).iter() {
        warn.push(&tree.path(entry), WarningKind::Unreadable(code));
    }
    // Planned extents partition each file. Only a short read can leave a hole in a
    // kept file, and the earliest such hole ends its readable prefix.
    let limits = lock(&events.mismatch);
    let mut changed = lock(&events.changed);
    for (&id, &end) in limits.iter() {
        let e = &mut tree.entries[id as usize];
        e.size = e.size.min(end);
        changed.insert(id);
    }
    for &id in changed.difference(&dropped) {
        tree.entries[id as usize].changed_while_read = true;
        warn.push(&tree.path(id), WarningKind::ChangedWhileReading);
    }
    // Every id shifts down by the number of earlier skips. No per-file table needed.
    let skipped: Vec<_> = dropped.into_iter().collect();
    let map = |id: u32| match skipped.binary_search(&id) {
        Ok(_) => DISCARD,
        Err(earlier) => id - earlier as u32,
    };
    for c in &mut chunks {
        for e in &mut c.extents {
            if e.entry == DISCARD {
                continue;
            }
            let mapped = map(e.entry);
            if mapped != DISCARD && e.raw_off + e.raw_len <= tree.entries[e.entry as usize].size {
                e.entry = mapped;
            } else if e.transform.is_typed() {
                *e = discard(e.enc_len, Transform::None);
            } else {
                *e = discard(e.raw_len, e.transform);
            }
        }
    }
    // Resolve paths above while the original parent ids are still valid.
    let mut entries = tree.entries;
    if !skipped.is_empty() || !bad_canon.is_empty() {
        let mut id = 0;
        entries.retain_mut(|e| {
            let keep = map(id) != DISCARD;
            id += 1;
            e.parent = e.parent.map(map);
            e.dup_of = e.dup_of.filter(|d| !bad_canon.contains(d)).map(map);
            keep
        });
    }
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    Index {
        info: ArchiveInfo {
            writer: (
                parts.next().unwrap_or(0),
                parts.next().unwrap_or(0),
                parts.next().unwrap_or(0),
            ),
            profile: match opts.profile {
                Profile::Fast => 0,
                Profile::Balanced => 1,
            },
            max_unit_mem_kib: 0,
            max_open_mem_kib: 0,
        },
        entries,
        chunks,
    }
}

/// The route of every file entry (section 7, `Route`).
pub fn file_routes(index: &Index) -> Vec<Option<Route>> {
    let mut route: Vec<Option<Route>> = index
        .entries
        .iter()
        .map(|e| match (e.kind, e.dup_of) {
            (EntryKind::Dir, _) => None,
            (EntryKind::File, Some(_)) => Some(Route::Dup),
            (EntryKind::File, None) => Some(Route::Stored),
        })
        .collect();
    for c in &index.chunks {
        for e in &c.extents {
            if e.entry == DISCARD {
                continue;
            }
            let r = &mut route[e.entry as usize];
            let this = match e.transform {
                Transform::JpegLepton => Route::Jpeg,
                Transform::DeflatePack => Route::Deflate,
                Transform::PcmFlac => Route::Pcm,
                Transform::Pixels => Route::Pixels,
                Transform::BcjX86 | Transform::BcjArm64 => Route::Exec,
                _ if c.codec == Codec::Store => Route::Stored,
                _ => Route::Generic,
            };
            let rank = |r: Route| match r {
                Route::Jpeg | Route::Deflate | Route::Pcm | Route::Pixels => 3,
                Route::Exec => 2,
                Route::Generic => 1,
                _ => 0,
            };
            if r.is_some_and(|cur| rank(this) > rank(cur)) {
                *r = Some(this);
            }
        }
    }
    route
}

fn route_stats(index: &Index, chunk_bytes: &[u64]) -> Vec<RouteStat> {
    let routes = file_routes(index);
    let mut stats =
        Route::ALL.map(|route| RouteStat { route, files: 0, bytes_in: 0, bytes_out: 0 });
    for (c, chunk) in index.chunks.iter().enumerate() {
        let coded = chunk_bytes.get(c).copied().unwrap_or(0);
        for e in &chunk.extents {
            if e.entry == DISCARD {
                continue;
            }
            let share = if e.transform.is_typed() {
                e.enc_len
            } else {
                (u128::from(coded) * u128::from(e.enc_len) / u128::from(chunk.dec_len.max(1)))
                    as u64
            };
            if let Some(route) = routes[e.entry as usize] {
                stats[route as usize].bytes_out += share;
            }
        }
    }
    for (entry, r) in index.entries.iter().zip(routes) {
        if let Some(r) = r {
            let s = &mut stats[r as usize];
            s.files += 1;
            s.bytes_in += entry.size;
        }
    }
    stats.into_iter().filter(|s| s.files > 0).collect()
}
