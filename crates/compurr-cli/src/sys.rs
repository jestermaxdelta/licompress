//! The process-wide pieces of `purr.exe`: its Job Object (section 8.4), the Ctrl+C flag, the
//! priority raise after a cancel and the peak commit for `--json`.

use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass,
};

/// Set by the console control handler; the ticker copies it into `Control::cancel`.
pub(crate) static CTRL_C: AtomicBool = AtomicBool::new(false);

/// The Job Object `run_process` put this process into; null when there is none.
static JOB: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Set by `run_process`: the process is `purr.exe` or a worker, not a test calling `run`.
pub(crate) static OWN_PROCESS: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(kind: u32) -> windows_sys::core::BOOL {
    let again = CTRL_C.swap(true, Ordering::Relaxed);
    match kind {
        // Console closed, log-off, shut-down: Windows ends the process when this returns, so wait
        // here (it allows about 5 s) while the ticker cancels and the part file goes. The process
        // exits on its own as soon as the job has stopped.
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
            std::thread::sleep(std::time::Duration::from_secs(4));
            1
        }
        // A second Ctrl+C or Ctrl+Break goes on to the default handler, which ends the process.
        _ => i32::from(!again),
    }
}

pub(crate) fn install_ctrl_c() {
    // SAFETY: the handler only stores into a static atomic. The first call undoes an "ignore
    // Ctrl+C" a parent process may have passed on, so Ctrl+C reaches the handler.
    unsafe {
        SetConsoleCtrlHandler(None, 0);
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
}

/// Creates a Job Object and puts this process into it. False when that fails.
pub(crate) fn enter_job() -> bool {
    // SAFETY: plain calls; the handle is kept for the life of the process.
    unsafe {
        let job: HANDLE = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return false;
        }
        if AssignProcessToJobObject(job, GetCurrentProcess()) == 0 {
            return false;
        }
        JOB.store(job, Ordering::Relaxed);
        true
    }
}

/// Sets the job memory limit in bytes; does nothing when the process has no job of its own (a
/// test calling `run` in-process).
pub(crate) fn set_job_limit(bytes: u64) {
    let job = JOB.load(Ordering::Relaxed);
    if job.is_null() {
        return;
    }
    // SAFETY: an all-zero JOBOBJECT_EXTENDED_LIMIT_INFORMATION is valid; the pointer and size
    // describe it exactly.
    unsafe {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.JobMemoryLimit = usize::try_from(bytes).unwrap_or(usize::MAX);
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
    }
}

/// After a cancel: lifts the process above other normal-priority work, so the engine's
/// below-normal workers are not starved on a busy machine and reach their next cancel check at
/// once (CONTRACTS 7, 2 s). The process ends after a cancelled job, so it is never lowered again.
/// Does nothing in a test calling `run` in-process.
pub(crate) fn hurry() {
    if !OWN_PROCESS.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: a plain call on the current process's pseudo handle.
    unsafe {
        SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
    }
}

/// `PeakPagefileUsage` of this process: its peak commit, in bytes.
pub(crate) fn peak_commit() -> u64 {
    // SAFETY: the struct is plain data and its size is passed.
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            pmc.PeakPagefileUsage as u64
        } else {
            0
        }
    }
}
