"""Stand-in for compurr.exe that implements only the test hook of CONTRACTS.md section 10.

Used by the unit tests and by `bench.py idle|startup --app bench/fake_app.py` while no real build
with the hook exists. It opens a hidden owner window of class CompurrMainTest_<COMPURR_TEST>,
answers the Compurr.Test query message, takes WM_COPYDATA forwards as a 5 s pretend job, and
exits on WM_CLOSE. It draws nothing. With FAKE_WAKES=1 it pretends to redraw twice a second, so a
probe must reject its asleep samples. With FAKE_WORKER=1 it starts a worker holding 64 MiB in a kill-on-close
job of its own, as the real app runs its worker, so its own exit ends a worker that is slower to die than it.
"""

import ctypes
import ctypes.wintypes as w
import os
import re
import subprocess
import sys
import winreg

u32 = ctypes.WinDLL("user32", use_last_error=True)
k32 = ctypes.WinDLL("kernel32", use_last_error=True)

LRESULT = ctypes.c_ssize_t
WNDPROC = ctypes.WINFUNCTYPE(LRESULT, w.HWND, w.UINT, w.WPARAM, w.LPARAM)


class WNDCLASSW(ctypes.Structure):
    _fields_ = [("style", w.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                ("cbWndExtra", ctypes.c_int), ("hInstance", w.HINSTANCE), ("hIcon", w.HICON),
                ("hCursor", w.HANDLE), ("hbrBackground", w.HBRUSH), ("lpszMenuName", w.LPCWSTR),
                ("lpszClassName", w.LPCWSTR)]


class FILETIME(ctypes.Structure):
    _fields_ = [("lo", w.DWORD), ("hi", w.DWORD)]


u32.DefWindowProcW.restype = LRESULT
u32.DefWindowProcW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
u32.RegisterClassW.argtypes = [ctypes.POINTER(WNDCLASSW)]
u32.RegisterClassW.restype = w.ATOM
u32.CreateWindowExW.restype = w.HWND
u32.CreateWindowExW.argtypes = [w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                ctypes.c_int, w.HWND, w.HMENU, w.HINSTANCE, w.LPVOID]
u32.SetTimer.restype = ctypes.c_size_t
u32.SetTimer.argtypes = [w.HWND, ctypes.c_size_t, w.UINT, ctypes.c_void_p]
u32.KillTimer.argtypes = [w.HWND, ctypes.c_size_t]
u32.DestroyWindow.argtypes = [w.HWND]
u32.GetMessageW.argtypes = [ctypes.POINTER(w.MSG), w.HWND, w.UINT, w.UINT]
u32.DispatchMessageW.argtypes = [ctypes.POINTER(w.MSG)]
k32.GetCurrentProcess.restype = w.HANDLE
k32.GetProcessTimes.argtypes = [w.HANDLE] + [ctypes.POINTER(FILETIME)] * 4
k32.GetSystemTimePreciseAsFileTime.argtypes = [ctypes.POINTER(FILETIME)]

WM_DESTROY, WM_CLOSE, WM_TIMER, WM_COPYDATA = 0x0002, 0x0010, 0x0113, 0x004A
JOB_TIMER, WAKE_TIMER = 1, 2


def ft(f):
    return (f.hi << 32) | f.lo


def main():
    name = re.sub(r"[^A-Za-z0-9_-]", "_", os.environ.get("COMPURR_TEST", ""))[:32]
    if not name:
        return 2
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Compurr-Test\\" + name) as k:
            pinned = winreg.QueryValueEx(k, "Pinned")[0]
    except OSError:
        pinned = 1
    counters = {i: 0 for i in range(12)}
    counters[5] = 171
    counters[8] = 1 if pinned else 0
    counters[11] = 1
    test_msg = u32.RegisterWindowMessageW("Compurr.Test")

    def proc(hwnd, msg, wp, lp):
        if msg == test_msg and wp == 1:
            return counters.get(lp, 0)
        if msg == WM_COPYDATA:
            counters[7] += 1
            u32.SetTimer(hwnd, JOB_TIMER, 5000, None)
            counters[1] += 1
            return 1
        if msg == WM_TIMER:
            if wp == JOB_TIMER:
                counters[7] = 0
                u32.KillTimer(hwnd, JOB_TIMER)
            else:
                counters[0] += 1
            return 0
        if msg == WM_CLOSE:
            u32.DestroyWindow(hwnd)
            return 0
        if msg == WM_DESTROY:
            u32.PostQuitMessage(0)
            return 0
        return u32.DefWindowProcW(hwnd, msg, wp, lp)

    wndproc = WNDPROC(proc)
    wc = WNDCLASSW()
    wc.lpfnWndProc = wndproc
    wc.lpszClassName = "CompurrMainTest_" + name
    wc.hInstance = k32.GetModuleHandleW(None)
    if not u32.RegisterClassW(ctypes.byref(wc)):
        return 3
    hwnd = u32.CreateWindowExW(0, wc.lpszClassName, "Compurr", 0, 0, 0, 0, 0, None, None, wc.hInstance, None)
    if not hwnd:
        return 4
    created, exited, kt, ut, now = FILETIME(), FILETIME(), FILETIME(), FILETIME(), FILETIME()
    k32.GetProcessTimes(k32.GetCurrentProcess(), ctypes.byref(created), ctypes.byref(exited), ctypes.byref(kt),
                        ctypes.byref(ut))
    k32.GetSystemTimePreciseAsFileTime(ctypes.byref(now))
    counters[3] = max(1, (ft(now) - ft(created)) // 10)
    counters[0] = 1
    if os.environ.get("FAKE_WAKES") == "1":
        u32.SetTimer(hwnd, WAKE_TIMER, 500, None)
        counters[1] += 1
        counters[2] = 1
    if os.environ.get("FAKE_WORKER") == "1":  # the job stays open until this process exits, which ends the worker
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import winproc
        worker_job = winproc.Job()
        worker = subprocess.Popen([sys.executable, "-I", "-c",
                                   "b = bytearray(b'x') * (64 << 20); import time; time.sleep(600)"])
        winproc.k32.AssignProcessToJobObject(worker_job.h, int(worker._handle))
    msg = w.MSG()
    while u32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
        u32.TranslateMessage(ctypes.byref(msg))
        u32.DispatchMessageW(ctypes.byref(msg))
    return 0


if __name__ == "__main__":
    sys.exit(main())
