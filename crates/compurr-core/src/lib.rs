//! The Compurr engine (docs/plan/CONTRACTS.md section 7).
//!
//! Every function blocks the calling thread until the operation ends and spawns its own worker
//! threads for its duration. Nothing persists after it returns: no thread, no cache, no global.

mod codec;
mod decode;
mod extract;
mod fail;
mod journal;
mod mem;
mod pack;
mod paths;
mod scan;
mod source;
mod sys;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

pub use compurr_format as format;
pub use pack::file_routes;
pub use paths::{data_dir, decode_path, default_output_name, display, encode_path};

pub const PRODUCT: &str = "Compurr";
pub const EXTENSION: &str = "purr";

/// Fixed overhead of a job in bytes (`FIXED` in section 7, "Memory").
const FIXED: u64 = 32 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    /// Smaller than ZIP in a fraction of its time. The command line and the app start with it.
    Fast,
    /// Smallest result; takes several times longer.
    Balanced,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Default Balanced.
    pub profile: Profile,
    /// Default 0: a sixteenth of the PC's memory, within 256..=1024. Else clamped to 128..=4096.
    pub budget_mib: u32,
    /// 0 = clamp(logical processors - 1, 1, 16).
    pub threads: u32,
    /// Default false; EcoQoS on workers and half the workers.
    pub eco: bool,
    /// Default true; the app never sets it to false.
    pub verify: bool,
    /// Default true; false = generic lane only (safe mode, benchmark ablation).
    pub typed: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            profile: Profile::Balanced,
            budget_mib: 0,
            threads: 0,
            eco: false,
            verify: true,
            typed: true,
        }
    }
}

pub const PHASE_SCANNING: u8 = 0;
pub const PHASE_PACKING: u8 = 1;
pub const PHASE_VERIFYING: u8 = 2;
pub const PHASE_PUBLISHING: u8 = 3;
pub const PHASE_EXTRACTING: u8 = 4;

/// Shared between the caller and a running operation. The caller reads the counters whenever it
/// likes; the engine never calls back.
pub struct Control {
    pub cancel: AtomicBool,
    pub paused: AtomicBool,
    /// PHASE_*
    pub phase: AtomicU8,
    /// Source bytes in the job (grows while scanning).
    pub total: AtomicU64,
    /// Source bytes consumed by the pack or extract pass.
    pub packed: AtomicU64,
    /// Source bytes confirmed by the verify pass.
    pub verified: AtomicU64,
    /// Archive bytes written (compress) or file bytes written (extract).
    pub written: AtomicU64,
    /// File entries found so far.
    pub files: AtomicU64,
    /// Directory entries found so far.
    pub dirs: AtomicU64,
}

impl Control {
    pub const fn new() -> Self {
        Control {
            cancel: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            phase: AtomicU8::new(PHASE_SCANNING),
            total: AtomicU64::new(0),
            packed: AtomicU64::new(0),
            verified: AtomicU64::new(0),
            written: AtomicU64::new(0),
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
        }
    }

    /// Start a new job or retry while preserving cancellation and pause requests.
    pub fn reset_progress(&self) {
        for c in [&self.total, &self.packed, &self.verified, &self.written, &self.files, &self.dirs]
        {
            c.store(0, Ordering::Relaxed);
        }
        self.phase.store(PHASE_SCANNING, Ordering::Relaxed);
    }

    /// Err(Error::Cancelled) once `cancel` is set. While `paused` is set it sleeps in 50 ms steps.
    /// The engine calls it at least once per 64 KiB read and once per frame.
    pub fn checkpoint(&self) -> Result<(), Error> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if !self.paused.load(Ordering::Relaxed) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

impl Default for Control {
    fn default() -> Self {
        Control::new()
    }
}

#[derive(Clone, Debug)]
pub enum Dest {
    /// Section 12.
    Auto,
    /// Compress: this output path; a taken name still gets " (2)".
    File(PathBuf),
    /// Extract: parent folder for the result. Compress: folder for the automatically named output.
    Dir(PathBuf),
}

/// Packs `inputs` (files and folders, any mix) into one archive.
pub fn compress(
    inputs: &[PathBuf],
    dest: &Dest,
    opts: &Options,
    ctl: &Control,
) -> Result<Summary, Error> {
    guarded(|| pack::compress(inputs, dest, opts, ctl))
}

/// Extracts a whole archive. All-or-nothing.
pub fn extract(
    archive: &Path,
    dest: &Dest,
    opts: &Options,
    ctl: &Control,
) -> Result<Summary, Error> {
    Archive::open(archive)?.extract(dest, opts, ctl, false)
}

/// Extracts every file of a damaged archive whose extents all pass their checks, into a folder
/// named `<archive name without .purr> salvaged` (section 12). Each file that could not be
/// rebuilt is a `Damaged` warning. Needs an intact trailer and index. Used by `purr x --salvage` only.
pub fn salvage(
    archive: &Path,
    dest: &Dest,
    opts: &Options,
    ctl: &Control,
) -> Result<Summary, Error> {
    Archive::open(archive)?.extract(dest, opts, ctl, true)
}

/// Decodes everything and checks every hash, writing nothing.
pub fn test(archive: &Path, opts: &Options, ctl: &Control) -> Result<Summary, Error> {
    Archive::open(archive)?.test(opts, ctl)
}

/// Header, trailer and index only.
pub fn list(archive: &Path) -> Result<format::Index, Error> {
    Ok(Archive::open(archive)?.0.index)
}

/// Profile ID and minimum decode budget in bytes, without serializing the file table again.
pub fn archive_requirements(archive: &Path) -> Result<(u8, u64), Error> {
    Ok(Archive::open(archive)?.requirements())
}

/// Validated file table, shared by memory admission and the following decode.
/// The table stays private so callers cannot modify it after validation.
pub struct Archive(decode::Archive);

impl Archive {
    pub fn open(path: &Path) -> Result<Self, Error> {
        guarded(|| extract::open_archive(path).map(Self))
    }

    pub fn requirements(&self) -> (u8, u64) {
        let ar = &self.0;
        (
            ar.index.info.profile,
            FIXED + 4 * ar.raw_index_len + u64::from(ar.index.info.max_unit_mem_kib) * 1024,
        )
    }

    pub fn test(self, opts: &Options, ctl: &Control) -> Result<Summary, Error> {
        guarded(|| extract::test(self.0, opts, ctl))
    }

    pub fn extract(
        self,
        dest: &Dest,
        opts: &Options,
        ctl: &Control,
        salvage: bool,
    ) -> Result<Summary, Error> {
        guarded(|| extract::extract(self.0, dest, opts, ctl, salvage))
    }
}

fn io_error(op: &'static str, path: &Path, e: &std::io::Error) -> Error {
    if crate::sys::is_disk_full(e) {
        Error::DiskFull { path: paths::display(path) }
    } else {
        Error::Io { op, path: paths::display(path), code: crate::sys::code(e) }
    }
}

fn guarded<T>(f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or(Err(Error::Internal("a panic inside the engine")))
}

/// The job budget in bytes: `budget_mib` clamped to 128..=4096 MiB, or with 0 a sixteenth of the
/// PC's memory, at least 256 MiB and at most 1 GiB.
pub fn budget_bytes(opts: &Options) -> u64 {
    match opts.budget_mib {
        0 => ((sys::physical_memory() / 16) >> 20).clamp(256, 1024) << 20,
        mib => u64::from(mib.clamp(128, 4096)) << 20,
    }
}

/// Worker threads: `threads`, or clamp(logical processors - 1, 1, 16); halved with `eco`.
pub fn workers(opts: &Options) -> usize {
    let n = if opts.threads == 0 {
        let logical = std::thread::available_parallelism().map_or(1, |n| n.get());
        logical.saturating_sub(1).clamp(1, 16)
    } else {
        opts.threads as usize
    };
    if opts.eco { (n / 2).max(1) } else { n }
}

/// One running operation: the caller's `Control` plus a private stop flag and the first error a
/// worker met, so every thread of the job stops when one of them fails.
pub(crate) struct Job<'a> {
    pub ctl: &'a Control,
    pub eco: bool,
    /// A compress job: with `eco` its workers run below normal priority (section 7, "Threads").
    pub compress: bool,
    abort: AtomicBool,
    error: Mutex<Option<Error>>,
}

impl<'a> Job<'a> {
    pub(crate) fn new(ctl: &'a Control, eco: bool) -> Self {
        Job { ctl, eco, compress: false, abort: AtomicBool::new(false), error: Mutex::new(None) }
    }

    /// Err once the job is stopped (cancel or a failed worker); sleeps while paused.
    pub(crate) fn check(&self) -> Result<(), Error> {
        loop {
            if self.stopped() {
                return Err(Error::Cancelled);
            }
            if !self.ctl.paused.load(Ordering::Relaxed) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    pub(crate) fn stopped(&self) -> bool {
        self.abort.load(Ordering::Relaxed) || self.ctl.cancel.load(Ordering::Relaxed)
    }

    /// Records the first real error and stops every thread of the job.
    pub(crate) fn fail(&self, e: Error) {
        if matches!(e, Error::Cancelled) {
            return;
        }
        let mut slot = self.error.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(e);
        }
        self.abort.store(true, Ordering::Relaxed);
    }

    /// `r`, unless the job recorded a real error and `r` is only the `Cancelled` it caused.
    pub(crate) fn merge<T>(&self, r: Result<T, Error>) -> Result<T, Error> {
        match (r, self.result()) {
            (Ok(v), Ok(())) => Ok(v),
            (Err(Error::Cancelled), Err(e)) | (Ok(_), Err(e)) => Err(e),
            (Err(e), _) => Err(e),
        }
    }

    /// The recorded error (handed out once), else `Cancelled` after a stop, else Ok.
    pub(crate) fn result(&self) -> Result<(), Error> {
        let mut slot = self.error.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = slot.take() {
            self.abort.store(true, Ordering::Relaxed);
            return Err(e);
        }
        if self.stopped() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

/// Warnings of one operation: all counted, the first 1,000 kept.
pub(crate) struct Warnings {
    list: Mutex<Vec<Warning>>,
    count: AtomicU64,
}

impl Warnings {
    pub(crate) fn new() -> Self {
        Warnings { list: Mutex::new(Vec::new()), count: AtomicU64::new(0) }
    }

    pub(crate) fn push(&self, path: &Path, kind: WarningKind) {
        self.count.fetch_add(1, Ordering::Relaxed);
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if list.len() < 1000 {
            list.push(Warning { path: paths::display(path), kind });
        }
    }

    /// A warning about an archive entry. Its full path is built only when the warning is kept,
    /// so an archive with millions of bad names never has more than 1,000 paths in memory.
    pub(crate) fn push_entry(&self, index: &format::Index, entry: u32, kind: WarningKind) {
        self.count.fetch_add(1, Ordering::Relaxed);
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if list.len() < 1000 {
            list.push(Warning { path: paths::display(Path::new(&index.entry_path(entry))), kind });
        }
    }

    pub(crate) fn into_parts(self) -> (Vec<Warning>, u64) {
        (self.list.into_inner().unwrap_or_else(|e| e.into_inner()), self.count.into_inner())
    }
}

/// Bytes of memory extraction or testing of this archive needs: the fixed overhead, the index and
/// the largest single chunk (the formula under "Memory" in section 7). The caller sizes its job limit from it.
pub fn decode_need(index: &format::Index) -> u64 {
    let raw_index_len = index.encode().len() as u64;
    FIXED + 4 * raw_index_len + u64::from(index.info.max_unit_mem_kib) * 1024
}

/// True when the file starts with the archive magic. Reads 8 bytes.
pub fn is_archive(path: &Path) -> bool {
    use std::io::Read;
    let mut first8 = [0u8; 8];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut first8))
        .is_ok_and(|()| format::looks_like_archive(&first8))
}

/// Deletes part files and part folders left by dead Compurr processes (section 11.3). Returns how many.
pub fn clean_stale_parts() -> u32 {
    journal::clean_in(&data_dir().join("pending"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Route {
    Generic = 0,
    Stored = 1,
    Exec = 2,
    Jpeg = 3,
    Deflate = 4,
    Pcm = 5,
    Pixels = 6,
    Dup = 7,
}

impl Route {
    pub const ALL: [Route; 8] = [
        Route::Generic,
        Route::Stored,
        Route::Exec,
        Route::Jpeg,
        Route::Deflate,
        Route::Pcm,
        Route::Pixels,
        Route::Dup,
    ];

    /// "generic", "stored", "exec", "jpeg", "deflate", "pcm", "pixels", "dup".
    pub fn name(self) -> &'static str {
        match self {
            Route::Generic => "generic",
            Route::Stored => "stored",
            Route::Exec => "exec",
            Route::Jpeg => "jpeg",
            Route::Deflate => "deflate",
            Route::Pcm => "pcm",
            Route::Pixels => "pixels",
            Route::Dup => "dup",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RouteStat {
    pub route: Route,
    pub files: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

#[derive(Debug)]
pub struct Summary {
    /// Archive (compress), extracted file or folder (extract), archive (test).
    pub output: PathBuf,
    pub files: u64,
    pub dirs: u64,
    /// Compress: source bytes packed. Extract/test: archive bytes.
    pub bytes_in: u64,
    /// Compress: archive bytes. Extract/test: file bytes produced.
    pub bytes_out: u64,
    /// The first 1,000.
    pub warnings: Vec<Warning>,
    pub warning_count: u64,
    /// Typed units that were tried and went generic.
    pub fallbacks: u64,
    /// The verify pass failed in typed extents and the job was redone for them.
    pub retried_without_typed: bool,
    /// Compress only; one row per route with files > 0.
    pub routes: Vec<RouteStat>,
    pub pack_ms: u64,
    pub verify_ms: u64,
    pub elapsed_ms: u64,
    /// Compress only: the longest single typed `encode` call of the job in milliseconds, rounded
    /// up (so 0 means no typed unit ran). A cancel can wait this long for a worker to stop.
    pub typed_unit_max_ms: u64,
}

impl Summary {
    /// floor((1 - bytes_out / bytes_in) x 100); 0 when nothing was saved or `bytes_in` is 0.
    /// Meaningful for compress only.
    pub fn saved_percent(&self) -> u8 {
        if self.bytes_in == 0 || self.bytes_out >= self.bytes_in {
            return 0;
        }
        let saved = u128::from(self.bytes_in - self.bytes_out);
        (saved * 100 / u128::from(self.bytes_in)) as u8
    }
}

#[derive(Clone, Debug)]
pub struct Warning {
    pub path: PathBuf,
    pub kind: WarningKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WarningKind {
    /// Win32 error code; the file was left out (also when the read failed halfway).
    Unreadable(u32),
    /// Included as read; size, mtime or content moved between scan and the end of the read.
    ChangedWhileReading,
    /// A symlink, junction or mount point (name-surrogate tag); not followed, not stored.
    ReparsePointSkipped,
    /// Two inputs with the same top-level name; the later one got " (2)".
    DuplicateName,
    /// Extract: a name Windows cannot hold was changed.
    NameSanitised,
    /// Extract: mtime or attributes could not be set.
    MetadataNotApplied(u32),
    /// The job's own output or part file was inside an input folder.
    OutputSkipped,
    /// Salvage: this file could not be rebuilt and was left out.
    Damaged,
}

impl WarningKind {
    /// (kind 1..=8 in the order above, Win32 code or 0).
    pub fn code(self) -> (u8, u32) {
        match self {
            WarningKind::Unreadable(code) => (1, code),
            WarningKind::ChangedWhileReading => (2, 0),
            WarningKind::ReparsePointSkipped => (3, 0),
            WarningKind::DuplicateName => (4, 0),
            WarningKind::NameSanitised => (5, 0),
            WarningKind::MetadataNotApplied(code) => (6, code),
            WarningKind::OutputSkipped => (7, 0),
            WarningKind::Damaged => (8, 0),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Cancelled,
    /// No readable input.
    NothingToDo,
    /// `code` is a Win32 error code.
    Io {
        op: &'static str,
        path: PathBuf,
        code: u32,
    },
    DiskFull {
        path: PathBuf,
    },
    NotAnArchive(PathBuf),
    Corrupt {
        archive: PathBuf,
        entries: Vec<String>,
        cause: format::FormatError,
    },
    /// Newer major version, unknown feature bit, built without a feature.
    Unsupported {
        what: &'static str,
    },
    VerifyFailed {
        entries: Vec<String>,
    },
    /// A bug or a caught panic.
    Internal(&'static str),
    /// Compress: the entry table passed half the budget.
    TooManyFiles {
        files: u64,
    },
}

impl Error {
    /// 3 Io, 4 DiskFull, 5 NotAnArchive or Corrupt, 6 VerifyFailed, 7 Cancelled, 8 Unsupported, 9 Internal,
    /// 10 NothingToDo, 11 TooManyFiles.
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::Io { .. } => 3,
            Error::DiskFull { .. } => 4,
            Error::NotAnArchive(_) | Error::Corrupt { .. } => 5,
            Error::VerifyFailed { .. } => 6,
            Error::Cancelled => 7,
            Error::Unsupported { .. } => 8,
            Error::Internal(_) => 9,
            Error::NothingToDo => 10,
            Error::TooManyFiles { .. } => 11,
        }
    }

    /// The path the error is about, for the `E` line (section 8.2): the file or folder for `Io`, the
    /// destination for `DiskFull`, the archive for `NotAnArchive` and `Corrupt`. None otherwise; the
    /// CLI then uses the operation's first input.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Error::Io { path, .. } | Error::DiskFull { path } | Error::NotAnArchive(path) => {
                Some(path)
            }
            Error::Corrupt { archive, .. } => Some(archive),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Cancelled => f.write_str("cancelled"),
            Error::NothingToDo => f.write_str("nothing to do: no input could be read"),
            Error::Io { op, path, code } => {
                write!(f, "could not {op} {} (Windows error {code})", path.display())
            }
            Error::DiskFull { path } => write!(f, "not enough space for {}", path.display()),
            // The app tells NotAnArchive from Corrupt by this prefix (section 15).
            Error::NotAnArchive(path) => write!(f, "not an archive: {}", path.display()),
            Error::Corrupt { archive, entries, cause } => write!(
                f,
                "{} is damaged ({cause}); {} entries affected",
                archive.display(),
                entries.len()
            ),
            Error::Unsupported { what } => write!(f, "unsupported archive: {what}"),
            Error::VerifyFailed { entries } => {
                write!(f, "the new archive did not pass its check ({} entries)", entries.len())
            }
            Error::Internal(what) => write!(f, "internal error: {what}"),
            Error::TooManyFiles { files } => {
                write!(f, "too many files for the memory limit ({files})")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Corrupt { cause, .. } => Some(cause),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_default_to_the_contract() {
        let o = Options::default();
        assert_eq!(o.profile, Profile::Balanced);
        assert_eq!((o.budget_mib, o.threads), (0, 0));
        let auto = budget_bytes(&o) >> 20;
        assert!((256..=1024).contains(&auto), "{auto} MiB");
        assert!(!o.eco && o.verify && o.typed);
    }

    #[test]
    fn checkpoint_follows_cancel_and_pause() {
        static CTL: Control = Control::new();
        assert!(CTL.checkpoint().is_ok());
        assert_eq!(CTL.phase.load(Ordering::Relaxed), PHASE_SCANNING);

        let ctl = Control::default();
        ctl.paused.store(true, Ordering::Relaxed);
        std::thread::scope(|s| {
            let waiter = s.spawn(|| ctl.checkpoint());
            std::thread::sleep(std::time::Duration::from_millis(120));
            assert!(!waiter.is_finished());
            // Cancel wins over pause.
            ctl.cancel.store(true, Ordering::Relaxed);
            assert!(matches!(waiter.join().unwrap(), Err(Error::Cancelled)));
        });
        assert!(matches!(ctl.checkpoint(), Err(Error::Cancelled)));
    }

    #[test]
    fn exit_codes_and_paths() {
        let p = PathBuf::from(r"C:\x\y");
        let io = Error::Io { op: "read", path: p.clone(), code: 5 };
        let corrupt = Error::Corrupt {
            archive: p.clone(),
            entries: vec!["a".into()],
            cause: format::FormatError::Truncated,
        };
        let cases = [
            (io, 3, true),
            (Error::DiskFull { path: p.clone() }, 4, true),
            (Error::NotAnArchive(p.clone()), 5, true),
            (corrupt, 5, true),
            (Error::VerifyFailed { entries: vec![] }, 6, false),
            (Error::Cancelled, 7, false),
            (Error::Unsupported { what: "newer" }, 8, false),
            (Error::Internal("bug"), 9, false),
            (Error::NothingToDo, 10, false),
            (Error::TooManyFiles { files: 9 }, 11, false),
        ];
        for (error, code, has_path) in cases {
            assert_eq!(error.exit_code(), code, "{error}");
            assert_eq!(error.path(), has_path.then_some(p.as_path()), "{error}");
            assert!(!error.to_string().is_empty());
        }
        assert!(Error::NotAnArchive(p).to_string().starts_with("not an archive"));
    }

    #[test]
    fn warning_codes_run_one_to_eight() {
        let kinds = [
            WarningKind::Unreadable(32),
            WarningKind::ChangedWhileReading,
            WarningKind::ReparsePointSkipped,
            WarningKind::DuplicateName,
            WarningKind::NameSanitised,
            WarningKind::MetadataNotApplied(5),
            WarningKind::OutputSkipped,
            WarningKind::Damaged,
        ];
        let codes: Vec<_> = kinds.iter().map(|k| k.code()).collect();
        assert_eq!(codes, [(1, 32), (2, 0), (3, 0), (4, 0), (5, 0), (6, 5), (7, 0), (8, 0)]);
    }

    #[test]
    fn routes() {
        let names: Vec<_> = Route::ALL.iter().map(|r| r.name()).collect();
        assert_eq!(names, ["generic", "stored", "exec", "jpeg", "deflate", "pcm", "pixels", "dup"]);
        for (i, route) in Route::ALL.iter().enumerate() {
            assert_eq!(*route as usize, i);
        }
    }

    #[test]
    fn saved_percent_floors_and_never_goes_negative() {
        let summary = |bytes_in, bytes_out| Summary {
            output: PathBuf::new(),
            files: 0,
            dirs: 0,
            bytes_in,
            bytes_out,
            warnings: Vec::new(),
            warning_count: 0,
            fallbacks: 0,
            retried_without_typed: false,
            routes: Vec::new(),
            pack_ms: 0,
            verify_ms: 0,
            elapsed_ms: 0,
            typed_unit_max_ms: 0,
        };
        assert_eq!(summary(0, 0).saved_percent(), 0);
        assert_eq!(summary(0, 10).saved_percent(), 0);
        assert_eq!(summary(100, 100).saved_percent(), 0);
        assert_eq!(summary(100, 150).saved_percent(), 0);
        assert_eq!(summary(1_000, 371).saved_percent(), 62);
        assert_eq!(summary(1_000, 1).saved_percent(), 99);
        assert_eq!(summary(u64::MAX, 0).saved_percent(), 100);
    }

    #[test]
    fn decode_need_is_the_contract_formula() {
        let index = format::Index {
            info: format::ArchiveInfo {
                writer: (0, 1, 0),
                profile: 1,
                max_unit_mem_kib: 7_168,
                max_open_mem_kib: 7_168,
            },
            entries: Vec::new(),
            chunks: Vec::new(),
        };
        let raw_index_len = index.encode().len() as u64;
        assert_eq!(decode_need(&index), (32 << 20) + 4 * raw_index_len + 7_168 * 1024);
    }

    #[test]
    fn is_archive_reads_the_magic() {
        let dir = std::env::temp_dir().join(format!("compurr-core-skel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let yes = dir.join("yes.purr");
        let no = dir.join("no.purr");
        let short = dir.join("short.purr");
        std::fs::write(&yes, [&format::MAGIC[..], b"rest"].concat()).unwrap();
        std::fs::write(&no, b"PK\x03\x04 not ours").unwrap();
        std::fs::write(&short, &format::MAGIC[..7]).unwrap();
        assert!(is_archive(&yes));
        assert!(!is_archive(&no));
        assert!(!is_archive(&short));
        assert!(!is_archive(&dir.join("missing.purr")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
