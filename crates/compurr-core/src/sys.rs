//! The few Win32 calls the standard library does not cover: thread priority and EcoQoS, a rename
//! that never replaces, attributes, modification times, the Downloads folder.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    SetFileAttributesW, SetFileTime,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadInformation, SetThreadPriority,
    THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
    THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_BELOW_NORMAL, ThreadPowerThrottling,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath};

use crate::Job;

pub(crate) const ERROR_DISK_FULL: i32 = 112;
pub(crate) const ERROR_HANDLE_DISK_FULL: i32 = 39;

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Every engine thread calls this first. Priority follows the kind of job (section 7, "Threads"):
/// the workers of a compress job, its verify pass included, run below normal; the workers of an
/// extract, test or salvage job keep the priority they start with. With `eco` every worker also
/// gets EcoQoS.
pub(crate) fn worker_thread(job: &Job) {
    // SAFETY: plain calls on the current thread's pseudo handle with a valid struct.
    unsafe {
        let thread = GetCurrentThread();
        if job.compress {
            SetThreadPriority(thread, THREAD_PRIORITY_BELOW_NORMAL);
        }
        if job.eco {
            let state = THREAD_POWER_THROTTLING_STATE {
                Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
                StateMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            };
            SetThreadInformation(
                thread,
                ThreadPowerThrottling,
                (&raw const state).cast(),
                size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
            );
        }
    }
    #[cfg(test)]
    tests::record(job);
}

/// `MoveFileExW(from, to, MOVEFILE_WRITE_THROUGH)`: fails when `to` exists, never replaces.
pub(crate) fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both strings are NUL-terminated and live across the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(crate) fn set_attributes(path: &Path, attrs: u32) -> io::Result<()> {
    let path = wide(path);
    // SAFETY: NUL-terminated string.
    if unsafe { SetFileAttributesW(path.as_ptr(), attrs) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Sets the last write time (a FILETIME value) of a file or folder.
pub(crate) fn set_mtime(path: &Path, filetime: u64) -> io::Result<()> {
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let ft = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    // SAFETY: a valid handle owned by `file`; null pointers leave the other times unchanged.
    let ok = unsafe {
        SetFileTime(file.as_raw_handle(), std::ptr::null(), std::ptr::null(), &raw const ft)
    };
    if ok != 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Bytes of memory Windows can use, or 0 when it does not say.
pub(crate) fn physical_memory() -> u64 {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a valid struct that states its own size.
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 { status.ullTotalPhys } else { 0 }
}

/// The user's Downloads folder (`FOLDERID_Downloads`).
pub(crate) fn downloads_dir() -> Option<PathBuf> {
    let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: the out pointer is valid; the returned buffer is freed with CoTaskMemFree.
    unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut raw);
        let path = if hr >= 0 && !raw.is_null() {
            let mut len = 0;
            while *raw.add(len) != 0 {
                len += 1;
            }
            let units = std::slice::from_raw_parts(raw, len);
            Some(PathBuf::from(OsString::from_wide(units)))
        } else {
            None
        };
        CoTaskMemFree(raw.cast());
        path
    }
}

/// Opens a source file read-only with full sharing.
pub(crate) fn open_source(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path)
}

/// The Win32 error code of an I/O error, or 0 when it has none.
pub(crate) fn code(e: &io::Error) -> u32 {
    e.raw_os_error().map_or(0, |c| c as u32)
}

pub(crate) fn is_disk_full(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;

    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadInformation, GetThreadPriority,
        THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_BELOW_NORMAL as BELOW,
        THREAD_PRIORITY_NORMAL as NORMAL, ThreadPowerThrottling,
    };

    use crate::{Control, Dest, Job, Options, PHASE_PACKING};

    /// What every worker had in force when `worker_thread` returned, read back from Windows: the
    /// address of its job's `Control`, the job's phase, the thread priority, EcoQoS on.
    static SEEN: Mutex<Vec<(usize, u8, i32, bool)>> = Mutex::new(Vec::new());

    pub(super) fn record(job: &Job) {
        let mut state = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: 0,
            StateMask: 0,
        };
        // SAFETY: the current thread's pseudo handle and a valid struct of the stated size.
        let (priority, eco) = unsafe {
            let thread = GetCurrentThread();
            let ok = GetThreadInformation(
                thread,
                ThreadPowerThrottling,
                (&raw mut state).cast(),
                size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
            );
            let eco = ok != 0 && state.StateMask & THREAD_POWER_THROTTLING_EXECUTION_SPEED != 0;
            (GetThreadPriority(thread), eco)
        };
        let ctl = std::ptr::from_ref(job.ctl) as usize;
        let phase = job.ctl.phase.load(Ordering::Relaxed);
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        seen.push((ctl, phase, priority, eco));
    }

    /// Section 7, "Threads": the workers of a compress job run below normal; the workers of an extract, test or salvage job keep the normal priority they start
    /// with. With `eco` every one of them also has EcoQoS.
    #[test]
    fn priority_follows_the_kind_of_job() {
        // Statics: no other test's `Control` can ever have one of these addresses.
        static CTL: [Control; 8] = [const { Control::new() }; 8];
        let golden =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/golden/v1/wavs.purr");
        let dir = std::env::temp_dir().join(format!("compurr-core-prio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (i, eco) in [false, true].into_iter().enumerate() {
            let [extract, compress, test, salvage] = [0, 1, 2, 3].map(|k| &CTL[4 * i + k]);
            let opts = Options { eco, ..Options::default() };
            // Eight typed WAV extents in one STORE chunk: typed units in the pack phase, the
            // typed decode pool beside the chunk threads, the per-chunk decoder in salvage.
            let files = dir.join(format!("files{i}"));
            let archive = dir.join(format!("{i}.purr"));
            crate::extract(&golden, &Dest::Dir(files.clone()), &opts, extract).unwrap();
            crate::compress(&[files], &Dest::File(archive.clone()), &opts, compress).unwrap();
            crate::test(&archive, &opts, test).unwrap();
            let out = Dest::Dir(dir.join(format!("salvage{i}")));
            crate::salvage(&archive, &out, &opts, salvage).unwrap();

            let seen = SEEN.lock().unwrap().clone();
            let of = |ctl: &Control, phase: Option<u8>| {
                let ctl = std::ptr::from_ref(ctl) as usize;
                seen.iter()
                    .filter(|s| s.0 == ctl && phase.is_none_or(|p| s.1 == p))
                    .map(|s| (s.2, s.3))
                    .collect::<Vec<_>>()
            };
            let jobs = [
                ("compress, pack phase", of(compress, Some(PHASE_PACKING)), BELOW),
                ("compress, every worker", of(compress, None), BELOW),
                ("extract", of(extract, None), NORMAL),
                ("test", of(test, None), NORMAL),
                ("salvage", of(salvage, None), NORMAL),
            ];
            for (what, got, want) in jobs {
                let kinds: BTreeSet<(i32, bool)> = got.iter().copied().collect();
                println!(
                    "eco {eco}, {what}: {} workers, (priority, EcoQoS) seen {kinds:?}",
                    got.len()
                );
                assert!(!got.is_empty(), "eco {eco}, {what}: no worker seen");
                assert_eq!(kinds, BTreeSet::from([(want, eco)]), "eco {eco}, {what}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
