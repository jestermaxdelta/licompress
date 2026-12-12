"""Run one command inside a Windows Job Object with a memory ceiling and a wall-clock timeout,
and say how it ended: its exit code, a hang (the timeout), or a limit kill (the job's memory
ceiling, or an allocation that the program's own limit refused)."""
import ctypes
import ctypes.wintypes as wt
import subprocess
import time

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll")

CREATE_SUSPENDED = 0x4
CREATE_NO_WINDOW = 0x08000000
JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION = 0x400
JOB_OBJECT_LIMIT_JOB_MEMORY = 0x200
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000
EXTENDED_LIMIT_INFORMATION = 9
ASSOCIATE_COMPLETION_PORT_INFORMATION = 7
MSG_PROCESS_MEMORY_LIMIT, MSG_JOB_MEMORY_LIMIT = 9, 10
INVALID_HANDLE = wt.HANDLE(-1).value


class _IoCounters(ctypes.Structure):
    _fields_ = [(n, ctypes.c_ulonglong) for n in ("a", "b", "c", "d", "e", "f")]


class _BasicLimits(ctypes.Structure):
    _fields_ = [("PerProcessUserTimeLimit", ctypes.c_longlong),
                ("PerJobUserTimeLimit", ctypes.c_longlong),
                ("LimitFlags", wt.DWORD),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", wt.DWORD),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", wt.DWORD),
                ("SchedulingClass", wt.DWORD)]


class _ExtendedLimits(ctypes.Structure):
    _fields_ = [("Basic", _BasicLimits),
                ("IoInfo", _IoCounters),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t)]


class _Port(ctypes.Structure):
    _fields_ = [("CompletionKey", ctypes.c_void_p), ("CompletionPort", wt.HANDLE)]


kernel32.CreateJobObjectW.restype = wt.HANDLE
kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wt.LPCWSTR]
kernel32.SetInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD]
kernel32.QueryInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD,
                                               ctypes.c_void_p]
kernel32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
kernel32.TerminateJobObject.argtypes = [wt.HANDLE, wt.UINT]
kernel32.CreateIoCompletionPort.restype = wt.HANDLE
kernel32.CreateIoCompletionPort.argtypes = [wt.HANDLE, wt.HANDLE, ctypes.c_size_t, wt.DWORD]
kernel32.GetQueuedCompletionStatus.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD),
                                               ctypes.POINTER(ctypes.c_size_t),
                                               ctypes.POINTER(ctypes.c_void_p), wt.DWORD]
kernel32.CloseHandle.argtypes = [wt.HANDLE]
kernel32.SetErrorMode.argtypes = [wt.UINT]
ntdll.NtResumeProcess.argtypes = [wt.HANDLE]


def quiet_errors():
    """No crash dialog for this process or the ones it starts (SEM_FAILCRITICALERRORS |
    SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)."""
    kernel32.SetErrorMode(0x8003)


def _must(ok, what):
    if not ok:
        raise ctypes.WinError(ctypes.get_last_error(), what)


class Result:
    """exit: the exit code as an unsigned 32-bit number, or None after a hang. limit: the memory
    ceiling was hit. peak: the most the job committed, in bytes. seconds: how long it ran.
    out, err: decoded output."""

    def __init__(self, exit, hang, limit, peak, seconds, out, err):
        self.exit, self.hang, self.limit, self.peak, self.seconds = exit, hang, limit, peak, seconds
        self.out, self.err = out, err


def run(args, memory_bytes, timeout_s, cwd=None, env=None):
    job = kernel32.CreateJobObjectW(None, None)
    _must(job, "CreateJobObject")
    port = kernel32.CreateIoCompletionPort(INVALID_HANDLE, None, 0, 1)
    _must(port, "CreateIoCompletionPort")
    proc = None
    try:
        limits = _ExtendedLimits()
        limits.Basic.LimitFlags = (JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                                   | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION)
        limits.JobMemoryLimit = memory_bytes
        _must(kernel32.SetInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, ctypes.byref(limits),
                                               ctypes.sizeof(limits)), "SetInformationJobObject")
        assoc = _Port(None, port)
        _must(kernel32.SetInformationJobObject(job, ASSOCIATE_COMPLETION_PORT_INFORMATION,
                                               ctypes.byref(assoc), ctypes.sizeof(assoc)),
              "SetInformationJobObject (port)")
        # Suspended until it is inside the job, so not one instruction runs outside the limits.
        proc = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, cwd=cwd, env=env,
                                creationflags=CREATE_SUSPENDED | CREATE_NO_WINDOW)
        _must(kernel32.AssignProcessToJobObject(job, int(proc._handle)), "AssignProcessToJobObject")
        ntdll.NtResumeProcess(int(proc._handle))
        started = time.monotonic()
        hang = False
        try:
            out, err = proc.communicate(timeout=timeout_s)
        except subprocess.TimeoutExpired:
            hang = True
            kernel32.TerminateJobObject(job, 1)
            out, err = proc.communicate()
        seconds = time.monotonic() - started
        limit = False
        msg, key, overlapped = wt.DWORD(), ctypes.c_size_t(), ctypes.c_void_p()
        while kernel32.GetQueuedCompletionStatus(port, ctypes.byref(msg), ctypes.byref(key),
                                                 ctypes.byref(overlapped), 0):
            limit |= msg.value in (MSG_PROCESS_MEMORY_LIMIT, MSG_JOB_MEMORY_LIMIT)
        kernel32.QueryInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, ctypes.byref(limits),
                                           ctypes.sizeof(limits), None)
        err = err.decode("utf-8", "replace")
        # Rust's message when an allocation fails: the program's own job limit (CONTRACTS 8.4) is
        # nested inside ours and refuses the allocation without telling our port.
        limit |= "memory allocation of" in err
        code = None if hang else proc.returncode & 0xFFFFFFFF
        return Result(code, hang, limit, limits.PeakJobMemoryUsed, seconds,
                      out.decode("utf-8", "replace"), err)
    finally:
        if proc is not None and proc.poll() is None:
            kernel32.TerminateJobObject(job, 1)
            proc.wait()
        kernel32.CloseHandle(port)
        kernel32.CloseHandle(job)
