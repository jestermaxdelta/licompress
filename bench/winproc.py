"""Win32 measurement core for the benchmark harness (standard library and ctypes only).

- run(): CreateProcessW a command suspended in the normal priority class, put it in its own Job Object,
  take t0 and ResumeThread its primary thread (benchmarks.md Appendix A), wait, and read wall time, user and kernel CPU,
  cycles, peak working set, peak commit and the process count from the kernel. CPU time, peak
  commit and the process count come from the job and cover children and nested jobs; cycles and
  peak working set are the root process's.
- quiet_gate(): wait until total CPU stays under a threshold for a hold time, or give up and say so.
- Process, Pdh: what the idle probe samples from a live process.
- test-hook helpers for compurr.exe (CONTRACTS.md section 10): find the owner window, query counters,
  send WM_COPYDATA.
"""

import contextlib
import ctypes
import ctypes.wintypes as w
import msvcrt
import os
import struct
import subprocess
import time

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
u32 = ctypes.WinDLL("user32", use_last_error=True)
pdh = ctypes.WinDLL("pdh")

INFINITE = 0xFFFFFFFF
WAIT_TIMEOUT = 0x102
CREATE_SUSPENDED = 0x4
NORMAL_PRIORITY_CLASS = 0x20
CREATE_UNICODE_ENVIRONMENT = 0x400
EXTENDED_STARTUPINFO_PRESENT = 0x80000
CREATE_NO_WINDOW = 0x08000000
STARTF_USESTDHANDLES = 0x100
PROC_THREAD_ATTRIBUTE_HANDLE_LIST = 0x20002
TH32CS_SNAPTHREAD = 0x4
TH32CS_SNAPPROCESS = 0x2
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000
JobObjectBasicAccountingInformation = 1
JobObjectExtendedLimitInformation = 9
JobObjectBasicProcessIdList = 3


class PROCESS_MEMORY_COUNTERS_EX(ctypes.Structure):
    _fields_ = [("cb", w.DWORD), ("PageFaultCount", w.DWORD)] + [(n, ctypes.c_size_t) for n in (
        "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
        "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
        "PrivateUsage")]


class IO_COUNTERS(ctypes.Structure):
    _fields_ = [(n, ctypes.c_ulonglong) for n in (
        "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
        "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]


class JOBOBJECT_BASIC_ACCOUNTING_INFORMATION(ctypes.Structure):
    _fields_ = [("TotalUserTime", ctypes.c_longlong), ("TotalKernelTime", ctypes.c_longlong),
                ("ThisPeriodTotalUserTime", ctypes.c_longlong), ("ThisPeriodTotalKernelTime", ctypes.c_longlong),
                ("TotalPageFaultCount", w.DWORD), ("TotalProcesses", w.DWORD), ("ActiveProcesses", w.DWORD),
                ("TotalTerminatedProcesses", w.DWORD)]


class JOBOBJECT_BASIC_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [("PerProcessUserTimeLimit", ctypes.c_longlong), ("PerJobUserTimeLimit", ctypes.c_longlong),
                ("LimitFlags", w.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", w.DWORD),
                ("Affinity", ctypes.c_size_t), ("PriorityClass", w.DWORD), ("SchedulingClass", w.DWORD)]


class JOBOBJECT_EXTENDED_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [("BasicLimitInformation", JOBOBJECT_BASIC_LIMIT_INFORMATION), ("IoInfo", IO_COUNTERS),
                ("ProcessMemoryLimit", ctypes.c_size_t), ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t), ("PeakJobMemoryUsed", ctypes.c_size_t)]


class THREADENTRY32(ctypes.Structure):
    _fields_ = [("dwSize", w.DWORD), ("cntUsage", w.DWORD), ("th32ThreadID", w.DWORD),
                ("th32OwnerProcessID", w.DWORD), ("tpBasePri", w.LONG), ("tpDeltaPri", w.LONG), ("dwFlags", w.DWORD)]


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("dwSize", w.DWORD), ("cntUsage", w.DWORD), ("th32ProcessID", w.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", w.DWORD), ("cntThreads", w.DWORD),
                ("th32ParentProcessID", w.DWORD), ("pcPriClassBase", w.LONG), ("dwFlags", w.DWORD),
                ("szExeFile", w.WCHAR * 260)]


class FILETIME(ctypes.Structure):
    _fields_ = [("lo", w.DWORD), ("hi", w.DWORD)]

    def value(self):
        return (self.hi << 32) | self.lo


class COPYDATASTRUCT(ctypes.Structure):
    _fields_ = [("dwData", ctypes.c_size_t), ("cbData", w.DWORD), ("lpData", ctypes.c_void_p)]


class STARTUPINFOW(ctypes.Structure):
    _fields_ = [("cb", w.DWORD), ("lpReserved", w.LPWSTR), ("lpDesktop", w.LPWSTR), ("lpTitle", w.LPWSTR),
                ("dwX", w.DWORD), ("dwY", w.DWORD), ("dwXSize", w.DWORD), ("dwYSize", w.DWORD),
                ("dwXCountChars", w.DWORD), ("dwYCountChars", w.DWORD), ("dwFillAttribute", w.DWORD),
                ("dwFlags", w.DWORD), ("wShowWindow", w.WORD), ("cbReserved2", w.WORD),
                ("lpReserved2", ctypes.c_void_p), ("hStdInput", w.HANDLE), ("hStdOutput", w.HANDLE),
                ("hStdError", w.HANDLE)]


class STARTUPINFOEXW(ctypes.Structure):
    _fields_ = [("StartupInfo", STARTUPINFOW), ("lpAttributeList", ctypes.c_void_p)]


class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [("hProcess", w.HANDLE), ("hThread", w.HANDLE), ("dwProcessId", w.DWORD), ("dwThreadId", w.DWORD)]


def _proto(lib, name, res, *args):
    f = getattr(lib, name)
    f.restype = res
    f.argtypes = list(args)
    return f


H = w.HANDLE
_proto(k32, "CreateJobObjectW", H, ctypes.c_void_p, w.LPCWSTR)
_proto(k32, "SetInformationJobObject", w.BOOL, H, ctypes.c_int, ctypes.c_void_p, w.DWORD)
_proto(k32, "QueryInformationJobObject", w.BOOL, H, ctypes.c_int, ctypes.c_void_p, w.DWORD, ctypes.c_void_p)
_proto(k32, "AssignProcessToJobObject", w.BOOL, H, H)
_proto(k32, "TerminateJobObject", w.BOOL, H, w.UINT)
_proto(k32, "OpenProcess", H, w.DWORD, w.BOOL, w.DWORD)
_proto(k32, "CreateProcessW", w.BOOL, w.LPCWSTR, w.LPWSTR, ctypes.c_void_p, ctypes.c_void_p, w.BOOL, w.DWORD,
       ctypes.c_void_p, w.LPCWSTR, ctypes.POINTER(STARTUPINFOEXW), ctypes.POINTER(PROCESS_INFORMATION))
_proto(k32, "InitializeProcThreadAttributeList", w.BOOL, ctypes.c_void_p, w.DWORD, w.DWORD,
       ctypes.POINTER(ctypes.c_size_t))
_proto(k32, "UpdateProcThreadAttribute", w.BOOL, ctypes.c_void_p, w.DWORD, ctypes.c_size_t, ctypes.c_void_p,
       ctypes.c_size_t, ctypes.c_void_p, ctypes.c_void_p)
_proto(k32, "DeleteProcThreadAttributeList", None, ctypes.c_void_p)
_proto(k32, "GetSystemTimePreciseAsFileTime", None, ctypes.POINTER(FILETIME))
_proto(k32, "ResumeThread", w.DWORD, H)
_proto(k32, "WaitForSingleObject", w.DWORD, H, w.DWORD)
_proto(k32, "CloseHandle", w.BOOL, H)
_proto(k32, "GetExitCodeProcess", w.BOOL, H, ctypes.POINTER(w.DWORD))
_proto(k32, "QueryProcessCycleTime", w.BOOL, H, ctypes.POINTER(ctypes.c_ulonglong))
_proto(k32, "GetProcessTimes", w.BOOL, H, *[ctypes.POINTER(FILETIME)] * 4)
_proto(k32, "GetSystemTimes", w.BOOL, *[ctypes.POINTER(FILETIME)] * 3)
_proto(k32, "GetProcessIoCounters", w.BOOL, H, ctypes.POINTER(IO_COUNTERS))
_proto(k32, "GetProcessHandleCount", w.BOOL, H, ctypes.POINTER(w.DWORD))
_proto(k32, "CreateToolhelp32Snapshot", H, w.DWORD, w.DWORD)
_proto(k32, "Thread32First", w.BOOL, H, ctypes.POINTER(THREADENTRY32))
_proto(k32, "Thread32Next", w.BOOL, H, ctypes.POINTER(THREADENTRY32))
_proto(k32, "Process32FirstW", w.BOOL, H, ctypes.POINTER(PROCESSENTRY32W))
_proto(k32, "Process32NextW", w.BOOL, H, ctypes.POINTER(PROCESSENTRY32W))
_proto(psapi, "GetProcessMemoryInfo", w.BOOL, H, ctypes.c_void_p, w.DWORD)
_proto(psapi, "EnumProcessModulesEx", w.BOOL, H, ctypes.POINTER(H), w.DWORD, ctypes.POINTER(w.DWORD), w.DWORD)
_proto(psapi, "GetModuleBaseNameW", w.DWORD, H, H, w.LPWSTR, w.DWORD)
_proto(u32, "RegisterWindowMessageW", w.UINT, w.LPCWSTR)
_proto(u32, "FindWindowW", w.HWND, w.LPCWSTR, w.LPCWSTR)
_proto(u32, "SendMessageTimeoutW", ctypes.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT,
       ctypes.POINTER(ctypes.c_size_t))
_proto(u32, "PostMessageW", w.BOOL, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
_proto(u32, "GetCursorPos", w.BOOL, ctypes.POINTER(w.POINT))
_proto(u32, "SystemParametersInfoW", w.BOOL, w.UINT, w.UINT, ctypes.c_void_p, w.UINT)
_proto(u32, "GetWindowThreadProcessId", w.DWORD, w.HWND, ctypes.POINTER(w.DWORD))

INVALID_HANDLE = H(-1).value


def _check(ok, what):
    if not ok:
        raise OSError(ctypes.get_last_error(), "%s failed: %s" % (what, ctypes.FormatError(ctypes.get_last_error())))


# ---------------------------------------------------------------- jobs and the runner


class Job:
    """A Job Object that kills whatever is left in it when closed."""

    def __init__(self):
        self.h = k32.CreateJobObjectW(None, None)
        _check(self.h, "CreateJobObjectW")
        ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
        ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        _check(k32.SetInformationJobObject(self.h, JobObjectExtendedLimitInformation, ctypes.byref(ext),
                                           ctypes.sizeof(ext)), "SetInformationJobObject")

    def accounting(self):
        a = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION()
        _check(k32.QueryInformationJobObject(self.h, JobObjectBasicAccountingInformation, ctypes.byref(a),
                                             ctypes.sizeof(a), None), "QueryInformationJobObject")
        return a

    def extended(self):
        e = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
        _check(k32.QueryInformationJobObject(self.h, JobObjectExtendedLimitInformation, ctypes.byref(e),
                                             ctypes.sizeof(e), None), "QueryInformationJobObject")
        return e

    def pids(self):
        class LIST(ctypes.Structure):
            _fields_ = [("assigned", w.DWORD), ("in_list", w.DWORD), ("ids", ctypes.c_size_t * 256)]
        lst = LIST()
        if not k32.QueryInformationJobObject(self.h, JobObjectBasicProcessIdList, ctypes.byref(lst),
                                             ctypes.sizeof(lst), None):
            return []
        return [int(lst.ids[i]) for i in range(lst.in_list)]

    def terminate(self):
        k32.TerminateJobObject(self.h, 1)

    def process_handles(self):
        """A wait handle for every process now in the job; wait_gone() waits on them, close_handles() frees them.

        A job counts a killed process out at once (ActiveProcesses 0, the id list empty) while Windows is still
        tearing it down with its files open, so the handles must be taken before the kill.
        """
        if not self.h:  # a null job handle would mean the job of this process
            return []
        return [h for h in (k32.OpenProcess(0x00100000, False, p) for p in self.pids()) if h]  # synchronize

    def end(self, timeout_s):
        """Ends every process in the job and waits up to timeout_s until each one is gone. True when all are."""
        hs = self.process_handles()
        try:
            self.terminate()
            return wait_gone(hs, timeout_s)
        finally:
            close_handles(hs)

    def close(self):
        if self.h:
            k32.CloseHandle(self.h)
            self.h = None


def wait_gone(handles, timeout_s):
    """Waits up to timeout_s, one deadline for all, until every process handle is signalled. True when all are."""
    deadline = time.monotonic() + timeout_s
    return all(k32.WaitForSingleObject(h, max(0, int((deadline - time.monotonic()) * 1000))) != WAIT_TIMEOUT
               for h in handles)


def close_handles(handles):
    for h in handles:
        k32.CloseHandle(h)


def _env_block(env):
    if env is None:
        return None
    text = "".join("%s=%s\0" % kv for kv in sorted(env.items(), key=lambda kv: kv[0].upper())) + "\0"
    return (ctypes.c_wchar * len(text)).from_buffer_copy(text.encode("utf-16-le"))


def now_filetime():
    ft = FILETIME()
    k32.GetSystemTimePreciseAsFileTime(ctypes.byref(ft))
    return ft.value()


def creation_exit_times(hp):
    """(creation, exit) of a process as FILETIME values (100 ns units)."""
    c, e, kt, ut = FILETIME(), FILETIME(), FILETIME(), FILETIME()
    _check(k32.GetProcessTimes(hp, ctypes.byref(c), ctypes.byref(e), ctypes.byref(kt), ctypes.byref(ut)),
           "GetProcessTimes")
    return c.value(), e.value()


def _start_suspended(argv, cwd, env, flags, stdin, stdout, stderr):
    """CreateProcessW with CREATE_SUSPENDED. Only the three standard handles are inherited.

    The class is always NORMAL_PRIORITY_CLASS (PLAN.md 21.9 D4): without a class named, a child inherits the
    below-normal or idle class of the shell that started the harness. stdin, stdout and stderr are open Python
    files. Returns (process handle, thread handle, pid).
    """
    handles = [msvcrt.get_osfhandle(f.fileno()) for f in (stdin, stdout, stderr)]
    uniq = list(dict.fromkeys(handles))
    for h in uniq:
        os.set_handle_inheritable(h, True)
    size = ctypes.c_size_t()
    k32.InitializeProcThreadAttributeList(None, 1, 0, ctypes.byref(size))
    attrs = ctypes.create_string_buffer(size.value)
    _check(k32.InitializeProcThreadAttributeList(attrs, 1, 0, ctypes.byref(size)), "InitializeProcThreadAttributeList")
    try:
        hl = (H * len(uniq))(*uniq)
        _check(k32.UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, hl, ctypes.sizeof(hl),
                                             None, None), "UpdateProcThreadAttribute")
        si = STARTUPINFOEXW()
        si.StartupInfo.cb = ctypes.sizeof(si)
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES
        si.StartupInfo.hStdInput, si.StartupInfo.hStdOutput, si.StartupInfo.hStdError = handles
        si.lpAttributeList = ctypes.cast(attrs, ctypes.c_void_p)
        block = _env_block(env)
        flags |= (CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | NORMAL_PRIORITY_CLASS
                  | (CREATE_UNICODE_ENVIRONMENT if block else 0))
        cmd = ctypes.create_unicode_buffer(subprocess.list2cmdline(argv))
        pi = PROCESS_INFORMATION()
        if not k32.CreateProcessW(None, cmd, None, None, True, flags, block, cwd, ctypes.byref(si), ctypes.byref(pi)):
            err = ctypes.get_last_error()
            raise OSError(err, "CreateProcessW failed for %s: %s" % (argv[0], ctypes.FormatError(err)))
    finally:
        k32.DeleteProcThreadAttributeList(attrs)
        for h in uniq:
            os.set_handle_inheritable(h, False)
    return pi.hProcess, pi.hThread, pi.dwProcessId


def run(argv, cwd=None, env=None, stdout_path=None, stderr_path=None, timeout_s=None, gui=False):
    """Run argv (a list, never through a shell) in its own Job Object; stdin is NUL.

    Returns exit_code, wall_s (from ResumeThread to the exit), cpu_user_s, cpu_kernel_s (whole job),
    cpu_cycles and peak_working_set_bytes (root process), peak_commit_bytes (whole job), processes
    (every process that ran in the job, conhost.exe included), timed_out, busy_during (the fraction of
    all logical processors that everything outside the job kept busy while it ran), and for the
    self-test spawn_gap_s (process creation to resume) and lifetime_s (creation to exit, from the kernel).
    """
    files = [open(os.devnull, "rb"), open(stdout_path or os.devnull, "wb"), open(stderr_path or os.devnull, "wb")]
    job = Job()
    hp = ht = None
    try:
        hp, ht, _ = _start_suspended(argv, cwd, env, 0 if gui else CREATE_NO_WINDOW, *files)
        _check(k32.AssignProcessToJobObject(job.h, hp), "AssignProcessToJobObject")
        sys0 = _system_times()
        t0 = time.perf_counter_ns()
        resumed_ft = now_filetime()
        if k32.ResumeThread(ht) == 0xFFFFFFFF:
            raise OSError(ctypes.get_last_error(), "ResumeThread failed")
        ms = INFINITE if timeout_s is None else int(timeout_s * 1000)
        timed_out = k32.WaitForSingleObject(hp, ms) == WAIT_TIMEOUT
        wall = (time.perf_counter_ns() - t0) / 1e9
        if timed_out:
            job.end(30)  # killed children can hold files of the row open until they are gone
            k32.WaitForSingleObject(hp, 5000)
        # Let helpers such as conhost.exe leave the job so their accounting is final.
        deadline = time.monotonic() + 2.0
        while job.accounting().ActiveProcesses and time.monotonic() < deadline:
            time.sleep(0.02)
        sys1 = _system_times()
        code = w.DWORD()
        k32.GetExitCodeProcess(hp, ctypes.byref(code))
        cyc = ctypes.c_ulonglong()
        k32.QueryProcessCycleTime(hp, ctypes.byref(cyc))
        pmc = PROCESS_MEMORY_COUNTERS_EX()
        pmc.cb = ctypes.sizeof(pmc)
        psapi.GetProcessMemoryInfo(hp, ctypes.byref(pmc), pmc.cb)
        created, exited = creation_exit_times(hp)
        acct = job.accounting()
        ext = job.extended()
        return {"exit_code": code.value, "wall_s": wall, "timed_out": timed_out,
                "busy_during": background_busy(sys0, sys1, acct.TotalUserTime + acct.TotalKernelTime),
                "cpu_user_s": acct.TotalUserTime / 1e7, "cpu_kernel_s": acct.TotalKernelTime / 1e7,
                "cpu_cycles": cyc.value, "processes": acct.TotalProcesses,
                "peak_working_set_bytes": pmc.PeakWorkingSetSize,
                "peak_commit_bytes": ext.PeakJobMemoryUsed,
                "spawn_gap_s": (resumed_ft - created) / 1e7, "lifetime_s": (exited - created) / 1e7}
    finally:
        job.terminate()
        job.close()
        for h in (ht, hp):
            if h:
                k32.CloseHandle(h)
        for f in files:
            f.close()


class Spawned:
    """A long-running program (the app under the idle probe) inside its own Job Object.

    Started like run(): CreateProcessW suspended, assigned to the job, then its primary thread resumed,
    so the app's own creation-to-visible counter carries no harness overhead beyond that.
    """

    def __init__(self, argv, env=None, cwd=None):
        self.job = Job()
        self.h = None
        files = [open(os.devnull, "rb"), open(os.devnull, "wb"), open(os.devnull, "wb")]
        try:
            self.h, ht, self.pid = _start_suspended(argv, cwd, env, 0, *files)
            try:
                _check(k32.AssignProcessToJobObject(self.job.h, self.h), "AssignProcessToJobObject")
                self.resumed_ft = now_filetime()
                if k32.ResumeThread(ht) == 0xFFFFFFFF:
                    raise OSError(ctypes.get_last_error(), "ResumeThread failed")
            finally:
                k32.CloseHandle(ht)
        except BaseException:
            self.close()
            raise
        finally:
            for f in files:
                f.close()

    def spawn_gap_s(self):
        return (self.resumed_ft - creation_exit_times(self.h)[0]) / 1e7

    def alive(self):
        return k32.WaitForSingleObject(self.h, 0) == WAIT_TIMEOUT

    def wait(self, timeout_s):
        return k32.WaitForSingleObject(self.h, int(timeout_s * 1000)) != WAIT_TIMEOUT

    def close(self):
        """Ends every process in the job, waits up to 30 s for them to be gone, and releases the handles."""
        if self.job.h:
            self.job.end(30)  # a killed worker can outlive the app and holds its files until it is gone
            self.job.close()
        if self.h:
            k32.WaitForSingleObject(self.h, 10000)
            k32.CloseHandle(self.h)
            self.h = None


# ---------------------------------------------------------------- quiet-machine gate


def _system_times():
    idle, kern, user = FILETIME(), FILETIME(), FILETIME()
    _check(k32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kern), ctypes.byref(user)), "GetSystemTimes")
    return idle.value(), kern.value(), user.value()


def total_cpu_busy(interval_s=1.0):
    """Fraction of all logical CPUs busy over interval_s (kernel time includes idle time)."""
    i0, k0, u0 = _system_times()
    time.sleep(interval_s)
    i1, k1, u1 = _system_times()
    total = (k1 - k0) + (u1 - u0)
    return 0.0 if total <= 0 else max(0.0, 1.0 - (i1 - i0) / total)


def background_busy(before, after, job_cpu):
    """Fraction of all logical CPUs that something other than a job kept busy between two _system_times()
    readings; job_cpu is the job's user plus kernel time over that span, in the same 100 ns units."""
    (i0, k0, u0), (i1, k1, u1) = before, after
    total = (k1 - k0) + (u1 - u0)
    if total <= 0:
        return 0.0
    return min(1.0, max(0.0, (total - (i1 - i0) - job_cpu) / total))


def quiet_gate(threshold=0.125, hold_s=1, timeout_s=60, step_s=1.0):
    """Wait until total CPU stays at or under threshold for hold_s seconds (the quiet hold).

    Returns {"quiet": bool, "waited_s": float, "last_busy": float}, "quiet" true when the hold came;
    never waits much past timeout_s.
    """
    t0 = time.monotonic()
    calm = 0.0
    busy = 1.0
    while True:
        busy = total_cpu_busy(step_s)
        calm = calm + step_s if busy <= threshold else 0.0
        waited = time.monotonic() - t0
        if calm >= hold_s:
            return {"quiet": True, "waited_s": round(waited, 2), "last_busy": round(busy, 4)}
        if waited >= timeout_s:
            return {"quiet": False, "waited_s": round(waited, 2), "last_busy": round(busy, 4)}


# ---------------------------------------------------------------- live process sampling


def process_list():
    """[(pid, parent pid, exe name)] for every process."""
    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    _check(snap and snap != INVALID_HANDLE, "CreateToolhelp32Snapshot")
    out = []
    try:
        pe = PROCESSENTRY32W()
        pe.dwSize = ctypes.sizeof(pe)
        ok = k32.Process32FirstW(snap, ctypes.byref(pe))
        while ok:
            out.append((pe.th32ProcessID, pe.th32ParentProcessID, pe.szExeFile))
            ok = k32.Process32NextW(snap, ctypes.byref(pe))
    finally:
        k32.CloseHandle(snap)
    return out


def thread_count(pid):
    snap = k32.CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
    _check(snap and snap != INVALID_HANDLE, "CreateToolhelp32Snapshot")
    n = 0
    try:
        te = THREADENTRY32()
        te.dwSize = ctypes.sizeof(te)
        ok = k32.Thread32First(snap, ctypes.byref(te))
        while ok:
            n += te.th32OwnerProcessID == pid
            ok = k32.Thread32Next(snap, ctypes.byref(te))
    finally:
        k32.CloseHandle(snap)
    return n


class Process:
    """A handle to a live process for snapshots of its counters."""

    def __init__(self, pid):
        self.pid = pid
        self.h = k32.OpenProcess(0x0400 | 0x0010 | 0x00100000, False, pid)  # query, vm read, synchronize
        _check(self.h, "OpenProcess")

    def close(self):
        if self.h:
            k32.CloseHandle(self.h)
            self.h = None

    def alive(self):
        return k32.WaitForSingleObject(self.h, 0) == WAIT_TIMEOUT

    def snapshot(self):
        pmc = PROCESS_MEMORY_COUNTERS_EX()
        pmc.cb = ctypes.sizeof(pmc)
        _check(psapi.GetProcessMemoryInfo(self.h, ctypes.byref(pmc), pmc.cb), "GetProcessMemoryInfo")
        c, e, kt, ut = FILETIME(), FILETIME(), FILETIME(), FILETIME()
        _check(k32.GetProcessTimes(self.h, ctypes.byref(c), ctypes.byref(e), ctypes.byref(kt), ctypes.byref(ut)),
               "GetProcessTimes")
        cyc = ctypes.c_ulonglong()
        k32.QueryProcessCycleTime(self.h, ctypes.byref(cyc))
        io = IO_COUNTERS()
        k32.GetProcessIoCounters(self.h, ctypes.byref(io))
        hc = w.DWORD()
        k32.GetProcessHandleCount(self.h, ctypes.byref(hc))
        return {"t": time.monotonic(), "working_set_bytes": pmc.WorkingSetSize, "private_bytes": pmc.PrivateUsage,
                "cpu_seconds": (kt.value() + ut.value()) / 1e7, "cpu_cycles": cyc.value,
                "io_write_bytes": io.WriteTransferCount, "handles": hc.value, "threads": thread_count(self.pid)}

    def modules(self):
        need = w.DWORD()
        arr = (H * 1024)()
        if not psapi.EnumProcessModulesEx(self.h, arr, ctypes.sizeof(arr), ctypes.byref(need), 3):
            return []
        names = []
        buf = ctypes.create_unicode_buffer(260)
        for i in range(min(need.value // ctypes.sizeof(H), 1024)):
            if psapi.GetModuleBaseNameW(self.h, arr[i], buf, 260):
                names.append(buf.value.lower())
        return sorted(set(names))


GPU_MODULE_PREFIXES = ("d3d", "dxgi", "d2d1", "dcomp", "opengl32", "vulkan")


def gpu_modules(modules):
    return [m for m in modules if m.startswith(GPU_MODULE_PREFIXES)]


# ---------------------------------------------------------------- performance counters (PDH)


class PDH_FMT_COUNTERVALUE(ctypes.Structure):
    _fields_ = [("CStatus", w.DWORD), ("pad", w.DWORD), ("doubleValue", ctypes.c_double)]


class PDH_FMT_COUNTERVALUE_ITEM_W(ctypes.Structure):
    _fields_ = [("szName", w.LPWSTR), ("FmtValue", PDH_FMT_COUNTERVALUE)]


PDH_FMT_DOUBLE = 0x200
PDH_FMT_NOCAP100 = 0x8000
PDH_MORE_DATA = 0x800007D2

_proto(pdh, "PdhOpenQueryW", w.LONG, w.LPCWSTR, ctypes.c_size_t, ctypes.POINTER(H))
_proto(pdh, "PdhAddEnglishCounterW", w.LONG, H, w.LPCWSTR, ctypes.c_size_t, ctypes.POINTER(H))
_proto(pdh, "PdhCollectQueryData", w.LONG, H)
_proto(pdh, "PdhGetFormattedCounterArrayW", w.LONG, H, w.DWORD, ctypes.POINTER(w.DWORD), ctypes.POINTER(w.DWORD),
       ctypes.c_void_p)
_proto(pdh, "PdhCloseQuery", w.LONG, H)


class Pdh:
    """English-named performance counters (works on any Windows display language).

    Each added path may hold a wildcard; value() sums every matching instance.
    """

    def __init__(self, paths):
        self.q = H()
        if pdh.PdhOpenQueryW(None, 0, ctypes.byref(self.q)) != 0:
            raise OSError("PdhOpenQuery failed")
        self.counters = {}
        for key, path in paths.items():
            c = H()
            status = pdh.PdhAddEnglishCounterW(self.q, path, 0, ctypes.byref(c))
            self.counters[key] = c if status == 0 else None
        pdh.PdhCollectQueryData(self.q)

    def collect(self):
        pdh.PdhCollectQueryData(self.q)
        return {k: self._value(c) for k, c in self.counters.items()}

    @staticmethod
    def _value(c):
        if c is None:
            return 0.0
        size, count = w.DWORD(0), w.DWORD(0)
        status = pdh.PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, ctypes.byref(size),
                                                  ctypes.byref(count), None)
        if (status & 0xFFFFFFFF) != PDH_MORE_DATA or size.value == 0:
            return 0.0
        buf = ctypes.create_string_buffer(size.value)
        status = pdh.PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, ctypes.byref(size),
                                                  ctypes.byref(count), buf)
        if status != 0:
            return 0.0
        items = ctypes.cast(buf, ctypes.POINTER(PDH_FMT_COUNTERVALUE_ITEM_W))
        return sum(items[i].FmtValue.doubleValue for i in range(count.value) if items[i].FmtValue.CStatus in (0, 1))

    def close(self):
        if self.q:
            pdh.PdhCloseQuery(self.q)
            self.q = None


# ---------------------------------------------------------------- PE imports (network check)

NETWORK_DLLS = ("ws2_32.dll", "wsock32.dll", "mswsock.dll", "winhttp.dll", "wininet.dll", "urlmon.dll",
                "iphlpapi.dll", "dnsapi.dll", "websocket.dll", "webio.dll", "netapi32.dll")


def pe_imports(path):
    """[(dll, function)] from the import and delay-import tables of a PE file."""
    with open(path, "rb") as f:
        data = f.read()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    nsec, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    pe32plus = struct.unpack_from("<H", data, opt)[0] == 0x20B
    dirs = opt + (112 if pe32plus else 96)
    sections = []
    for i in range(nsec):
        s = opt + opt_size + 40 * i
        vsize, va, rsize, raw = struct.unpack_from("<IIII", data, s + 8)
        sections.append((va, max(vsize, rsize), raw))

    def off(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return raw + rva - va
        raise ValueError("rva outside sections")

    def cstr(rva):
        o = off(rva)
        return data[o:data.index(b"\0", o)].decode("ascii", "replace")

    thunk = 8 if pe32plus else 4
    ordinal_bit = 1 << (63 if pe32plus else 31)
    out = []

    def walk(table_rva, desc_size, name_at, thunk_at):
        if not table_rva:
            return
        o = off(table_rva)
        while True:
            desc = data[o:o + desc_size]
            if len(desc) < desc_size or not any(desc):
                break
            name_rva = struct.unpack_from("<I", desc, name_at)[0]
            t_rva = struct.unpack_from("<I", desc, thunk_at[0])[0] or struct.unpack_from("<I", desc, thunk_at[1])[0]
            dll = cstr(name_rva).lower()
            t = off(t_rva)
            while True:
                v = struct.unpack_from("<Q" if pe32plus else "<I", data, t)[0]
                if not v:
                    break
                out.append((dll, "#%d" % (v & 0xFFFF) if v & ordinal_bit else cstr((v & 0x7FFFFFFF) + 2)))
                t += thunk
            o += desc_size

    imp_rva = struct.unpack_from("<I", data, dirs + 8 * 1)[0]
    walk(imp_rva, 20, 12, (0, 16))
    delay_rva = struct.unpack_from("<I", data, dirs + 8 * 13)[0]
    walk(delay_rva, 32, 4, (16, 12))
    return out


def network_imports(path):
    return sorted("%s!%s" % (d, fn) for d, fn in pe_imports(path) if d in NETWORK_DLLS)


# ---------------------------------------------------------------- compurr.exe test hook

WM_CLOSE = 0x0010
WM_COPYDATA = 0x004A
SMTO_ABORTIFHUNG = 0x2
COPYDATA_DROP = 0x54525550     # test hook: drive the app's own IDropTarget
COPYDATA_FORWARD = 0x52525550  # second-instance forwarding: queue these paths as a job

COUNTERS = {"redraws": 0, "timer_arms": 1, "timer_armed": 2, "us_to_visible": 3, "mood": 4, "canvas_px": 5,
            "suspended": 6, "jobs": 7, "visible": 8, "left": 9, "top": 10, "tray_icon": 11,
            "workers_started": 12, "report_flags": 13, "worker_pid": 14}


def test_message():
    return u32.RegisterWindowMessageW("Compurr.Test")


def find_owner(test_name):
    return u32.FindWindowW("CompurrMainTest_" + test_name, None) or None


def window_pid(hwnd):
    pid = w.DWORD()
    u32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return pid.value


def send(hwnd, msg, wparam, lparam, timeout_ms=2000):
    result = ctypes.c_size_t()
    if not u32.SendMessageTimeoutW(hwnd, msg, wparam, lparam, SMTO_ABORTIFHUNG, timeout_ms, ctypes.byref(result)):
        raise OSError("the window did not answer within %d ms" % timeout_ms)
    return result.value


def query(hwnd, counter):
    """One counter of the Compurr.Test hook (wParam 1 = query)."""
    cid = COUNTERS[counter] if isinstance(counter, str) else counter
    return send(hwnd, test_message(), 1, cid)


def send_paths(hwnd, paths, kind=COPYDATA_FORWARD):
    payload = "".join(p + "\0" for p in paths) + "\0"
    raw = payload.encode("utf-16-le")
    buf = ctypes.create_string_buffer(raw, len(raw))
    cds = COPYDATASTRUCT(kind, len(raw), ctypes.cast(buf, ctypes.c_void_p))
    return send(hwnd, WM_COPYDATA, 0, ctypes.addressof(cds), 5000)


def post_close(hwnd):
    return bool(u32.PostMessageW(hwnd, WM_CLOSE, 0, 0))


def cursor_pos():
    pt = w.POINT()
    u32.GetCursorPos(ctypes.byref(pt))
    return pt.x, pt.y


def work_area():
    r = w.RECT()
    u32.SystemParametersInfoW(0x0030, 0, ctypes.byref(r), 0)  # SPI_GETWORKAREA, primary monitor
    return r.left, r.top, r.right, r.bottom


def far_corner(cursor, area):
    """Index of the work-area corner farthest from the pointer (0 TL, 1 TR, 2 BL, 3 BR)."""
    l, t, r, b = area
    corners = [(l, t), (r, t), (l, b), (r, b)]
    x, y = cursor
    return max(range(4), key=lambda i: (corners[i][0] - x) ** 2 + (corners[i][1] - y) ** 2)


def pid_exists(pid):
    h = k32.OpenProcess(0x1000 | 0x00100000, False, pid)  # query limited, synchronize
    if not h:
        return False
    alive = k32.WaitForSingleObject(h, 0) == WAIT_TIMEOUT
    k32.CloseHandle(h)
    return alive


def short_path(path):
    """8.3 form of a path, or the path itself when the volume has no short names."""
    buf = ctypes.create_unicode_buffer(1024)
    n = k32.GetShortPathNameW(path, buf, 1024)
    return buf.value if 0 < n < 1024 else path


_proto(k32, "GetShortPathNameW", w.DWORD, w.LPCWSTR, w.LPWSTR, w.DWORD)


_proto(k32, "CreateMutexW", H, ctypes.c_void_p, w.BOOL, w.LPCWSTR)
_proto(k32, "ReleaseMutex", w.BOOL, H)


GUI_MUTEX = r"Local\Compurr.GuiTests"


@contextlib.contextmanager
def gui_lock(timeout_s=300):
    """The machine-wide mutex of CONTRACTS.md 11.4: one run at a time opens Compurr's windows, so a
    probe never shares the screen with another workstream's GUI test."""
    h = k32.CreateMutexW(None, False, GUI_MUTEX)
    _check(h, "CreateMutexW")
    try:
        if k32.WaitForSingleObject(h, int(timeout_s * 1000)) == WAIT_TIMEOUT:
            raise RuntimeError("another GUI run held %s for over %d s" % (GUI_MUTEX, timeout_s))
        try:
            yield
        finally:
            k32.ReleaseMutex(h)
    finally:
        k32.CloseHandle(h)


def env_with(**extra):
    env = dict(os.environ)
    env.update({k: str(v) for k, v in extra.items()})
    return env
