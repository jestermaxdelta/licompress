"""Shared helpers of the end-to-end runs: the GUI mutex, one compurr.exe in a test namespace of its
own, the test hook, process helpers, generated test data and tree comparison.

Python standard library only. Every app or purr process started here runs with
COMPURR_TEST=integration-<unique> (CONTRACTS.md 11.4), is never elevated, and is closed and cleaned
up by `App.close` / `cleanup_namespace`.
"""
import ctypes
import ctypes.wintypes as wt
import hashlib
import io
import os
import random
import secrets
import shutil
import struct
import subprocess
import time
import wave
import winreg
import zipfile
import zlib

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)

# Physical pixels everywhere, like the app (PerMonitorV2).
user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

LRESULT = ctypes.c_ssize_t
user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
user32.FindWindowW.restype = wt.HWND
user32.RegisterWindowMessageW.argtypes = [wt.LPCWSTR]
user32.RegisterWindowMessageW.restype = wt.UINT
user32.SendMessageTimeoutW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM, wt.UINT, wt.UINT,
                                       ctypes.POINTER(ctypes.c_size_t)]
user32.SendMessageTimeoutW.restype = LRESULT
user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.GetCursorPos.argtypes = [ctypes.POINTER(wt.POINT)]
user32.WindowFromPoint.argtypes = [wt.POINT]
user32.WindowFromPoint.restype = wt.HWND
user32.GetAncestor.argtypes = [wt.HWND, wt.UINT]
user32.GetAncestor.restype = wt.HWND
user32.SetWindowPos.argtypes = [wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                ctypes.c_int, wt.UINT]
user32.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
user32.GetDpiForWindow.argtypes = [wt.HWND]
user32.GetDpiForWindow.restype = wt.UINT
user32.IsWindow.argtypes = [wt.HWND]
user32.SystemParametersInfoW.argtypes = [wt.UINT, wt.UINT, ctypes.c_void_p, wt.UINT]
kernel32.CreateMutexW.argtypes = [ctypes.c_void_p, wt.BOOL, wt.LPCWSTR]
kernel32.CreateMutexW.restype = wt.HANDLE
kernel32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
kernel32.ReleaseMutex.argtypes = [wt.HANDLE]
kernel32.CloseHandle.argtypes = [wt.HANDLE]
kernel32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
kernel32.OpenProcess.restype = wt.HANDLE
kernel32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
kernel32.GetExitCodeProcess.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD)]
kernel32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
kernel32.CreateToolhelp32Snapshot.restype = wt.HANDLE
kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wt.LPCWSTR]
kernel32.CreateJobObjectW.restype = wt.HANDLE
kernel32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
kernel32.SetInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD]

WM_CLOSE, WM_COMMAND, WM_COPYDATA = 0x0010, 0x0111, 0x004A
WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP = 0x0200, 0x0201, 0x0202
WM_APP_TRAY = 0x8000 + 1
NIN_SELECT = 0x400
SMTO_ABORTIFHUNG = 0x0002
TEST_DROP = 0x54525550
TEST_MSG = user32.RegisterWindowMessageW("Compurr.Test")
TEST_ROOT = r"Software\Compurr-Test"

# Test hook operations and counters (CONTRACTS.md 10; 15 is the tray icon side in px).
OP_QUERY, OP_DPI, OP_TASKBAR, OP_FULLSCREEN = 1, 2, 3, 4
REDRAWS, TIMER_ARMS, TIMER_ARMED, FIRST_VISIBLE_US, MOOD, CANVAS, SUSPENDED, JOBS, VISIBLE = range(9)
LEFT, TOP, TRAY, WORKERS, FLAGS, WORKER_PID, TRAY_PX = 9, 10, 11, 12, 13, 14, 15
F_FAILED, F_SAFE_NOTE, F_WARNINGS, F_CANCELLED = 1, 2, 4, 8
MOODS = ["sleep", "sit", "blink", "alert", "refuse", "gulp", "knead-a", "knead-b", "paused",
         "loaf", "shrug", "sad", "carried", "petted"]

# Menu commands (crates/compurr-app/src/menu.rs).
CMD_RESULT, CMD_PAUSE, CMD_CANCEL = 100, 110, 111


class CheckFailed(Exception):
    """A check of an end-to-end run did not hold."""


def check(cond, what):
    if not cond:
        raise CheckFailed(what)


def wait_until(cond, timeout, step=0.02, tick=None):
    """Polls `cond` until it is true or `timeout` seconds passed; `tick` runs between polls."""
    end = time.monotonic() + timeout
    while True:
        if cond():
            return True
        if time.monotonic() > end:
            return False
        if tick:
            tick()
        time.sleep(step)


class GuiLock:
    """The machine-wide mutex that lets only one GUI run exist at a time (CONTRACTS.md 11.4)."""

    def __enter__(self):
        self.h = kernel32.CreateMutexW(None, False, r"Local\Compurr.GuiTests")
        r = kernel32.WaitForSingleObject(self.h, 5 * 60 * 1000)
        if r not in (0, 0x80):
            raise SystemExit("another GUI run held Local\\Compurr.GuiTests for 5 minutes")
        return self

    def __exit__(self, *exc):
        kernel32.ReleaseMutex(self.h)
        kernel32.CloseHandle(self.h)


def namespace(tag):
    """A test namespace of this run's own: integration-<tag>-<6 hex> (at most 32 characters)."""
    name = f"integration-{tag[:12]}-{secrets.token_hex(3)}"
    log = os.environ.get("COMPURR_E2E_NAMES")  # run.py checks afterwards that none is left
    if log:
        with open(log, "a", encoding="utf-8") as f:
            print(name, file=f)
    return name


def cleanup_namespace(name):
    """Deletes the registry key and the data folder of one test namespace."""
    def drop(path):
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as k:
                while True:
                    try:
                        drop(path + "\\" + winreg.EnumKey(k, 0))
                    except OSError:
                        break
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, path)
        except OSError:
            pass

    drop(TEST_ROOT + "\\" + name)
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, TEST_ROOT) as k:
            subkeys, values, _ = winreg.QueryInfoKey(k)
        if subkeys == 0 and values == 0:
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, TEST_ROOT)
    except OSError:
        pass
    base = os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test")
    shutil.rmtree(os.path.join(base, name), ignore_errors=True)
    try:
        os.rmdir(base)  # only when nothing of anyone's is left in it
    except OSError:
        pass


class COPYDATASTRUCT(ctypes.Structure):
    _fields_ = [("dwData", ctypes.c_size_t), ("cbData", wt.DWORD), ("lpData", ctypes.c_void_p)]


def send(hwnd, msg, wparam=0, lparam=0, timeout_ms=10000):
    """SendMessageTimeoutW with SMTO_ABORTIFHUNG: a hung app fails a check instead of hanging it.
    The timeout is only that liveness limit, generous because a busy machine can delay an answer
    by seconds; the cases measure their timing promises themselves."""
    result = ctypes.c_size_t(0)
    ok = user32.SendMessageTimeoutW(hwnd, msg, wparam, lparam, SMTO_ABORTIFHUNG, timeout_ms,
                                    ctypes.byref(result))
    if not ok:
        if not user32.IsWindow(hwnd):
            raise CheckFailed("the app's window is gone")
        raise CheckFailed(f"the app did not answer message 0x{msg:X} within {timeout_ms} ms")
    return ctypes.c_ssize_t(result.value).value


class App:
    """One running compurr.exe in its own test namespace."""

    def __init__(self, exe, tag, settings=None, args=(), env=None):
        self.exe = exe
        self.name = namespace(tag)
        self.root = TEST_ROOT + "\\" + self.name
        if settings:
            with winreg.CreateKey(winreg.HKEY_CURRENT_USER, self.root) as k:
                for value, data in settings.items():
                    winreg.SetValueEx(k, value, 0, winreg.REG_DWORD, data)
        self.env = dict(os.environ, COMPURR_TEST=self.name)
        self.env.update(env or {})
        self.proc = subprocess.Popen([exe, *map(str, args)], env=self.env)
        self.owner = None
        try:
            ok = wait_until(self._find_owner, 10)
            check(ok, "the owner window did not appear within 10 s")
        except BaseException:
            self.close()
            raise

    def _find_owner(self):
        self.owner = user32.FindWindowW(f"CompurrMainTest_{self.name}", None)
        return bool(self.owner)

    @property
    def loaf(self):
        return user32.FindWindowW(f"CompurrLoafTest_{self.name}", None)

    def op(self, op, arg=0):
        return send(self.owner, TEST_MSG, op, arg)

    def q(self, counter):
        return self.op(OP_QUERY, counter)

    def mood(self):
        i = self.q(MOOD)
        return MOODS[i] if 0 <= i < len(MOODS) else str(i)

    def command(self, cmd):
        send(self.owner, WM_COMMAND, cmd, 0, 5000)

    def rect(self):
        """(left, top, side) of Loaf's canvas in screen pixels."""
        return self.q(LEFT), self.q(TOP), self.q(CANVAS)

    def reg(self, value):
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, self.root) as k:
                return winreg.QueryValueEx(k, value)[0]
        except OSError:
            return None

    def test_drop(self, paths):
        """Drives the app's own IDropTarget with a shell data object for `paths` (the test hook).
        Returns the drop effect: 1 copy, 0 refused, -1 the drop could not be run."""
        data = ("\0".join(map(str, paths)) + "\0\0").encode("utf-16-le")
        buf = ctypes.create_string_buffer(data, len(data))
        cds = COPYDATASTRUCT(TEST_DROP, len(data), ctypes.cast(buf, ctypes.c_void_p))
        return send(self.owner, WM_COPYDATA, 0, ctypes.addressof(cds), 15000)

    def second(self, *args):
        """Starts compurr.exe again in the same namespace (a second instance)."""
        return subprocess.Popen([self.exe, *map(str, args)], env=self.env)

    def tray_click(self):
        user32.PostMessageW(self.owner, WM_APP_TRAY, 0, NIN_SELECT | (1 << 16))

    def mouse(self, msg, sx, sy):
        """Sends one mouse message to Loaf at a screen point (no real pointer is involved)."""
        cx, cy = sx - self.q(LEFT), sy - self.q(TOP)
        lp = ((cy & 0xFFFF) << 16) | (cx & 0xFFFF)
        send(self.loaf, msg, 0 if msg == WM_LBUTTONUP else 1, lp)

    def wait_job_started(self, timeout=10, tick=None):
        return wait_until(lambda: self.q(JOBS) > 0, timeout, 0.01, tick)

    def wait_idle(self, timeout, tick=None):
        """Waits until no job is queued or running."""
        return wait_until(lambda: self.q(JOBS) == 0, timeout, 0.05, tick)

    def children(self):
        return child_pids(self.proc.pid)

    def close(self):
        if self.proc.poll() is None:
            if self.owner:
                user32.PostMessageW(self.owner, WM_CLOSE, 0, 0)
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        cleanup_namespace(self.name)


# Processes.

class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("dwSize", wt.DWORD), ("cntUsage", wt.DWORD), ("th32ProcessID", wt.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", wt.DWORD),
                ("cntThreads", wt.DWORD), ("th32ParentProcessID", wt.DWORD),
                ("pcPriClassBase", wt.LONG), ("dwFlags", wt.DWORD), ("szExeFile", wt.WCHAR * 260)]


def processes():
    """[(pid, parent pid, exe name)] of every process."""
    out = []
    snap = kernel32.CreateToolhelp32Snapshot(0x2, 0)
    e = PROCESSENTRY32W()
    e.dwSize = ctypes.sizeof(e)
    ok = kernel32.Process32FirstW(snap, ctypes.byref(e))
    while ok:
        out.append((e.th32ProcessID, e.th32ParentProcessID, e.szExeFile))
        ok = kernel32.Process32NextW(snap, ctypes.byref(e))
    kernel32.CloseHandle(snap)
    return out


def child_pids(parent):
    return [pid for pid, ppid, _ in processes() if ppid == parent]


def pid_alive(pid):
    h = kernel32.OpenProcess(0x1000 | 0x00100000, False, pid)  # QUERY_LIMITED | SYNCHRONIZE
    if not h:
        return False
    alive = kernel32.WaitForSingleObject(h, 0) == 0x102
    kernel32.CloseHandle(h)
    return alive


def kill_pid(pid, code=0xC0000005):
    """Ends a process of this user the way a crash would (exit code of an access violation)."""
    h = kernel32.OpenProcess(0x0001, False, pid)  # PROCESS_TERMINATE
    check(h, f"could not open process {pid} to end it")
    kernel32.TerminateProcess(h, code)
    kernel32.CloseHandle(h)


class PROCESS_MEMORY_COUNTERS_EX(ctypes.Structure):
    _fields_ = [("cb", wt.DWORD), ("PageFaultCount", wt.DWORD)] + [
        (n, ctypes.c_size_t) for n in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
            "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage",
            "PagefileUsage", "PeakPagefileUsage", "PrivateUsage")]


class PeakWatch:
    """Keeps a handle on a process so its peak commit can be read, also after it has ended."""

    def __init__(self, pid):
        self.pid = pid
        self.h = kernel32.OpenProcess(0x1000 | 0x00100000, False, pid)
        self.peak = 0

    def sample(self):
        if not self.h:
            return self.peak
        c = PROCESS_MEMORY_COUNTERS_EX()
        c.cb = ctypes.sizeof(c)
        if psapi.GetProcessMemoryInfo(self.h, ctypes.byref(c), c.cb):
            self.peak = max(self.peak, c.PeakPagefileUsage)
        return self.peak

    def close(self):
        if self.h:
            kernel32.CloseHandle(self.h)
            self.h = None


class _BASIC(ctypes.Structure):
    _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", wt.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wt.DWORD),
                ("Affinity", ctypes.c_size_t), ("PriorityClass", wt.DWORD),
                ("SchedulingClass", wt.DWORD)]


class _EXTENDED(ctypes.Structure):
    _fields_ = [("BasicLimitInformation", _BASIC), ("IoInfo", ctypes.c_uint64 * 6),
                ("ProcessMemoryLimit", ctypes.c_size_t), ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t), ("PeakJobMemoryUsed", ctypes.c_size_t)]


def cap_memory(pid, limit_bytes):
    """Puts a running process into one more (nested) Job Object with a memory limit, which is what
    a worker that outgrows its own limit meets. Returns the job handle (close it afterwards)."""
    job = kernel32.CreateJobObjectW(None, None)
    info = _EXTENDED()
    info.BasicLimitInformation.LimitFlags = 0x200  # JOB_OBJECT_LIMIT_JOB_MEMORY
    info.JobMemoryLimit = limit_bytes
    check(kernel32.SetInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info)),
          "SetInformationJobObject failed")
    h = kernel32.OpenProcess(0x0100 | 0x0001, False, pid)  # SET_QUOTA | TERMINATE
    check(h, f"could not open worker {pid}")
    ok = kernel32.AssignProcessToJobObject(job, h)
    err = ctypes.get_last_error()
    kernel32.CloseHandle(h)
    check(ok, f"AssignProcessToJobObject failed with error {err}")
    return job


# The console program.

def purr(bin_dir, args, name, timeout=1800):
    """Runs purr.exe in the test namespace `name`. Returns the CompletedProcess."""
    env = dict(os.environ, COMPURR_TEST=name)
    return subprocess.run([os.path.join(bin_dir, "purr.exe"), *map(str, args)], env=env,
                          capture_output=True, text=True, encoding="utf-8", errors="replace",
                          timeout=timeout)


# Files.

def parts_in(folder):
    """Part files and part folders (`<name>.part-<8 hex>`) directly inside `folder`."""
    out = []
    try:
        names = os.listdir(folder)
    except OSError:
        return out
    for n in names:
        head, sep, tail = n.rpartition(".part-")
        if sep and len(tail) == 8 and all(c in "0123456789abcdef" for c in tail):
            out.append(os.path.join(folder, n))
    return out


def file_hash(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            block = f.read(1 << 20)
            if not block:
                break
            h.update(block)
    return h.hexdigest()


def tree(root):
    """{relative path: sha256 of a file, or None for a folder} of everything under `root`."""
    out = {}
    if os.path.isfile(root):
        return {"": file_hash(root)}
    for base, dirs, files in os.walk(root):
        rel = os.path.relpath(base, root)
        rel = "" if rel == "." else rel
        for d in dirs:
            out[os.path.join(rel, d)] = None
        for f in files:
            out[os.path.join(rel, f)] = file_hash(os.path.join(base, f))
    return out


def same_tree(a, b, skip=()):
    """Compares two trees file by file by hash. Returns a list of differences (empty: equal).
    `skip` holds relative paths of `a` that `b` is expected not to have."""
    ta, tb = tree(a), tree(b)
    for s in skip:
        for k in [k for k in ta if k == s or k.startswith(s + os.sep)]:
            del ta[k]
    diffs = []
    for k in sorted(set(ta) | set(tb)):
        if k not in tb:
            diffs.append(f"missing in the copy: {k}")
        elif k not in ta:
            diffs.append(f"only in the copy: {k}")
        elif ta[k] != tb[k]:
            diffs.append(f"different content: {k}")
    return diffs


def rmtree(path):
    """Removes a folder of this run, read-only files and junctions included (a junction is
    unlinked, never followed)."""
    def onerror(func, p, _exc):
        try:
            os.chmod(p, 0o700)
            func(p)
        except OSError:
            pass

    if os.path.isdir(path):
        shutil.rmtree(path, onerror=onerror)


# Generated data. Everything is seeded, so two runs make the same bytes.

_SYLL = ["ba", "do", "ki", "lu", "me", "na", "po", "ri", "su", "te", "va", "zo", "an", "el", "in",
         "or", "ut", "sh", "th", "qu"]


def _words(rng, n=1800):
    return ["".join(rng.choice(_SYLL) for _ in range(rng.randint(1, 4))) for _ in range(n)]


def text_bytes(seed, size):
    """Pseudo-language text: compresses like prose, with no real word in it."""
    rng = random.Random(seed)
    words = _words(rng)
    weights = [1.0 / (i + 1) for i in range(len(words))]
    out = io.BytesIO()
    while out.tell() < size:
        line = " ".join(rng.choices(words, weights, k=200_000))
        out.write(line.encode("ascii"))
        out.write(b".\n")
    return out.getvalue()[:size]


def binary_bytes(seed, size):
    """Record-like binary data: a counter, a few slowly changing fields, some noise."""
    rng = random.Random(seed)
    out = bytearray()
    a, b = rng.randrange(1 << 20), rng.randrange(1 << 12)
    i = 0
    while len(out) < size:
        a += rng.choice((0, 0, 1, 4))
        b ^= rng.choice((0, 0, 0, 1 << rng.randrange(12)))
        out += struct.pack("<IIHH4s", i, a, b, i % 17, rng.randbytes(2) + b"\0\0")
        i += 1
    return bytes(out[:size])


def noise_bytes(seed, size):
    return random.Random(seed).randbytes(size)


def wav_bytes(seed, frames=22050):
    """16-bit stereo PCM: a few tones and a little noise."""
    import math
    rng = random.Random(seed)
    f1, f2 = rng.uniform(180, 420), rng.uniform(500, 900)
    data = bytearray()
    for n in range(frames):
        t = n / 44100
        left = int(9000 * math.sin(2 * math.pi * f1 * t) + rng.randint(-40, 40))
        right = int(7000 * math.sin(2 * math.pi * f2 * t) + rng.randint(-40, 40))
        data += struct.pack("<hh", left, right)
    out = io.BytesIO()
    with wave.open(out, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(44100)
        w.writeframes(bytes(data))
    return out.getvalue()


def bmp_bytes(seed, width=160, height=120):
    """A 24-bit BMP with smooth gradients and a few flat boxes."""
    rng = random.Random(seed)
    boxes = [(rng.randrange(width), rng.randrange(height), rng.randrange(8, 60),
              rng.randrange(8, 40), rng.randbytes(3)) for _ in range(6)]
    pad = (4 - width * 3 % 4) % 4
    rows = bytearray()
    for y in range(height):
        for x in range(width):
            px = bytes(((x * 2) & 255, (y * 2) & 255, (x + y) & 255))
            for bx, by, bw, bh, colour in boxes:
                if bx <= x < bx + bw and by <= y < by + bh:
                    px = colour
            rows += px
        rows += b"\0" * pad
    header = struct.pack("<2sIHHI", b"BM", 54 + len(rows), 0, 0, 54)
    info = struct.pack("<IiiHHIIiiII", 40, width, height, 1, 24, 0, len(rows), 2835, 2835, 0, 0)
    return header + info + bytes(rows)


def png_bytes(seed, width=200, height=140):
    """A valid RGB PNG that looks like a flat user interface: big areas of one colour."""
    rng = random.Random(seed)
    colours = [rng.randbytes(3) for _ in range(5)]
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            raw += colours[(x // 40 + y // 35) % len(colours)]

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(
            ">I", zlib.crc32(kind + body))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b""))


def zip_bytes(seed, members=3, member_size=60_000):
    """A ZIP whose members are Deflate streams of text."""
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as z:
        for i in range(members):
            info = zipfile.ZipInfo(f"part-{i}.txt", date_time=(2024, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, text_bytes(seed * 100 + i, member_size))
    return out.getvalue()


def write(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    return path


REPO = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
FIXTURES = ["jpeg_444_q95.jpg", "jpeg_progressive.jpg", "office.docx", "office.xlsx",
            "pdf_flate.pdf", "gz_named.gz", "wav_s24_stereo.wav", "png_idat_split.png",
            "ppm_p6.ppm"]


def mixed_folder(root, seed=1):
    """A folder with one of everything: text, binary, stored data, the typed kinds (generated and
    from testdata/fixtures when they exist), an empty file, an empty folder, nested folders, odd
    but valid names, and duplicates. Names are neutral. Returns `root`."""
    os.makedirs(root)
    write(os.path.join(root, "notes.txt"), text_bytes(seed, 300_000))
    write(os.path.join(root, "table.bin"), binary_bytes(seed + 1, 200_000))
    write(os.path.join(root, "noise.dat"), noise_bytes(seed + 2, 150_000))
    write(os.path.join(root, "tone.wav"), wav_bytes(seed + 3))
    write(os.path.join(root, "picture.bmp"), bmp_bytes(seed + 4))
    write(os.path.join(root, "screen.png"), png_bytes(seed + 5))
    write(os.path.join(root, "bundle.zip"), zip_bytes(seed + 6))
    write(os.path.join(root, "empty.txt"), b"")
    os.makedirs(os.path.join(root, "empty folder"))
    deep = os.path.join(root, "a", "b", "c")
    write(os.path.join(deep, "deep.txt"), text_bytes(seed + 7, 40_000))
    write(os.path.join(root, "a", "copy of notes.txt"), text_bytes(seed, 300_000))
    write(os.path.join(root, "a", "b", "second copy.txt"), text_bytes(seed, 300_000))
    write(os.path.join(root, "names", "with space & (brackets).txt"), text_bytes(seed + 8, 9_000))
    write(os.path.join(root, "names", "ünïcödé naïve.txt"), text_bytes(seed + 9, 9_000))
    write(os.path.join(root, "names", ".leading-dot"), b"x" * 100)
    fixtures = os.path.join(REPO, "testdata", "fixtures")
    for name in FIXTURES:
        src = os.path.join(fixtures, name)
        if os.path.isfile(src):
            shutil.copyfile(src, os.path.join(root, "names", name))
    return root


def big_text(seed, size):
    """Text of any size made quickly: rotations of 4 MiB of `text_bytes`."""
    base = text_bytes(seed, 4 << 20)
    out = bytearray(b"seed %d\n" % seed)
    turn = 0
    while len(out) < size:
        off = (seed * 977_531 + turn * 1_299_709) % len(base)
        out += base[off:] + base[:off]
        turn += 1
    return bytes(out[:size])


# Windows of the run's own, the screen, dialogs.

user32.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.DefWindowProcW.restype = LRESULT
user32.CreateWindowExW.argtypes = [wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD, ctypes.c_int,
                                   ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.HWND, wt.HANDLE,
                                   wt.HANDLE, ctypes.c_void_p]
user32.CreateWindowExW.restype = wt.HWND
user32.ShowWindow.argtypes = [wt.HWND, ctypes.c_int]
user32.GetMessageW.argtypes = [ctypes.c_void_p, wt.HWND, wt.UINT, wt.UINT]
user32.TranslateMessage.argtypes = [ctypes.c_void_p]
user32.DispatchMessageW.argtypes = [ctypes.c_void_p]
user32.DispatchMessageW.restype = LRESULT
user32.UnregisterClassW.argtypes = [wt.LPCWSTR, wt.HANDLE]
user32.IsWindowVisible.argtypes = [wt.HWND]
user32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
user32.MonitorFromPoint.argtypes = [wt.POINT, wt.DWORD]
user32.MonitorFromPoint.restype = wt.HANDLE
user32.GetMonitorInfoW.argtypes = [wt.HANDLE, ctypes.c_void_p]
user32.GetDC.argtypes = [wt.HWND]
user32.GetDC.restype = wt.HANDLE
user32.ReleaseDC.argtypes = [wt.HWND, wt.HANDLE]
kernel32.GetModuleHandleW.argtypes = [wt.LPCWSTR]
kernel32.GetModuleHandleW.restype = wt.HANDLE
kernel32.GetProcessTimes.argtypes = [wt.HANDLE] + [ctypes.POINTER(ctypes.c_uint64)] * 4
gdi32.CreateSolidBrush.argtypes = [wt.DWORD]
gdi32.CreateSolidBrush.restype = wt.HANDLE
gdi32.CreateCompatibleDC.argtypes = [wt.HANDLE]
gdi32.CreateCompatibleDC.restype = wt.HANDLE
gdi32.CreateCompatibleBitmap.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_int]
gdi32.CreateCompatibleBitmap.restype = wt.HANDLE
gdi32.SelectObject.argtypes = [wt.HANDLE, wt.HANDLE]
gdi32.SelectObject.restype = wt.HANDLE
gdi32.BitBlt.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                         wt.HANDLE, ctypes.c_int, ctypes.c_int, wt.DWORD]
gdi32.GetDIBits.argtypes = [wt.HANDLE, wt.HANDLE, wt.UINT, wt.UINT, ctypes.c_void_p,
                            ctypes.c_void_p, wt.UINT]
gdi32.DeleteObject.argtypes = [wt.HANDLE]
gdi32.DeleteDC.argtypes = [wt.HANDLE]

WNDPROC = ctypes.WINFUNCTYPE(LRESULT, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)
ENUMPROC = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
user32.EnumWindows.argtypes = [ENUMPROC, wt.LPARAM]
SWP_QUIET = 0x0001 | 0x0002 | 0x0010  # NOSIZE | NOMOVE | NOACTIVATE


class WNDCLASSEXW(ctypes.Structure):
    _fields_ = [("cbSize", wt.UINT), ("style", wt.UINT), ("lpfnWndProc", WNDPROC),
                ("cbClsExtra", ctypes.c_int), ("cbWndExtra", ctypes.c_int),
                ("hInstance", wt.HANDLE), ("hIcon", wt.HANDLE), ("hCursor", wt.HANDLE),
                ("hbrBackground", wt.HANDLE), ("lpszMenuName", wt.LPCWSTR),
                ("lpszClassName", wt.LPCWSTR), ("hIconSm", wt.HANDLE)]


class MONITORINFO(ctypes.Structure):
    _fields_ = [("cbSize", wt.DWORD), ("rcMonitor", wt.RECT), ("rcWork", wt.RECT),
                ("dwFlags", wt.DWORD)]


def monitor_at(x, y):
    """((left, top, right, bottom) of the monitor, the same of its work area) nearest a point."""
    mi = MONITORINFO()
    mi.cbSize = ctypes.sizeof(mi)
    user32.GetMonitorInfoW(user32.MonitorFromPoint(wt.POINT(x, y), 2), ctypes.byref(mi))
    m, w = mi.rcMonitor, mi.rcWork
    return (m.left, m.top, m.right, m.bottom), (w.left, w.top, w.right, w.bottom)


class Backdrop:
    """A plain window of the run's own in one colour, with its own message loop. It is topmost,
    so that once placed directly below Loaf no other window can come between the two; a capture
    copies only this window's rectangle from the screen."""

    def __init__(self, left, top, width, height, colour=(255, 255, 255)):
        import threading
        self.rect = (left, top, width, height)
        self.colour = tuple(colour)
        self.hwnd = None
        self._ready = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()
        check(self._ready.wait(5) and self.hwnd, "the backdrop window could not be made")

    @classmethod
    def around(cls, app, margin, colour=(255, 255, 255)):
        """A backdrop `margin` pixels larger than Loaf's canvas on every side, kept inside the
        monitor's work area, directly below Loaf."""
        left, top, n = app.rect()
        _, (wl, wtop, wr, wb) = monitor_at(left + n // 2, top + n // 2)
        l, t = max(wl, left - margin), max(wtop, top - margin)
        r, b = min(wr, left + n + margin), min(wb, top + n + margin)
        back = cls(l, t, r - l, b - t, colour)
        back.below(app.loaf)
        return back

    def _run(self):
        def proc(hwnd, msg, wp, lp):
            if msg == 0x0002:  # WM_DESTROY
                user32.PostQuitMessage(0)
                return 0
            return user32.DefWindowProcW(hwnd, msg, wp, lp)

        self._proc = WNDPROC(proc)
        module = kernel32.GetModuleHandleW(None)
        r, g, b = self.colour
        brush = gdi32.CreateSolidBrush(r | g << 8 | b << 16)
        name = "CompurrE2eBackdrop" + secrets.token_hex(4)
        wc = WNDCLASSEXW(cbSize=ctypes.sizeof(WNDCLASSEXW), lpfnWndProc=self._proc,
                         hInstance=module, hbrBackground=brush, lpszClassName=name)
        user32.RegisterClassExW(ctypes.byref(wc))
        left, top, width, height = self.rect
        # TOPMOST | TOOLWINDOW | NOACTIVATE, a popup: no taskbar button, never takes the focus.
        self.hwnd = user32.CreateWindowExW(0x8 | 0x80 | 0x08000000, name, "backdrop", 0x80000000,
                                           left, top, width, height, None, None, module, None)
        if self.hwnd:
            user32.ShowWindow(self.hwnd, 4)  # SW_SHOWNOACTIVATE
        self._ready.set()
        msg = wt.MSG()
        while self.hwnd and user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
            user32.TranslateMessage(ctypes.byref(msg))
            user32.DispatchMessageW(ctypes.byref(msg))
        user32.UnregisterClassW(name, module)
        gdi32.DeleteObject(brush)

    def below(self, hwnd):
        """Puts the backdrop directly below `hwnd` in the window order."""
        user32.SetWindowPos(self.hwnd, hwnd, 0, 0, 0, 0, SWP_QUIET)
        time.sleep(0.15)

    def close(self):
        if self.hwnd:
            user32.PostMessageW(self.hwnd, WM_CLOSE, 0, 0)
            self._thread.join(3)
            self.hwnd = None


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [("biSize", wt.DWORD), ("biWidth", wt.LONG), ("biHeight", wt.LONG),
                ("biPlanes", wt.WORD), ("biBitCount", wt.WORD), ("biCompression", wt.DWORD),
                ("biSizeImage", wt.DWORD), ("biXPelsPerMeter", wt.LONG),
                ("biYPelsPerMeter", wt.LONG), ("biClrUsed", wt.DWORD),
                ("biClrImportant", wt.DWORD)]


class Picture:
    """RGB pixels, rows from the top."""

    def __init__(self, width, height, rgb):
        self.width, self.height, self.rgb = width, height, rgb

    def at(self, x, y):
        i = (y * self.width + x) * 3
        return tuple(self.rgb[i:i + 3])

    def save(self, path):
        """Writes a PNG (standard library only)."""
        def chunk(kind, body):
            return (struct.pack(">I", len(body)) + kind + body
                    + struct.pack(">I", zlib.crc32(kind + body)))

        stride = self.width * 3
        raw = b"".join(b"\0" + self.rgb[y * stride:(y + 1) * stride] for y in range(self.height))
        os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        with open(path, "wb") as f:
            f.write(b"\x89PNG\r\n\x1a\n"
                    + chunk(b"IHDR", struct.pack(">IIBBBBB", self.width, self.height, 8, 2, 0, 0, 0))
                    + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))
        return path


def grab(left, top, width, height):
    """The pixels of one rectangle of the screen, layered windows included."""
    screen = user32.GetDC(None)
    mem = gdi32.CreateCompatibleDC(screen)
    bmp = gdi32.CreateCompatibleBitmap(screen, width, height)
    old = gdi32.SelectObject(mem, bmp)
    ok = gdi32.BitBlt(mem, 0, 0, width, height, screen, left, top, 0x00CC0020 | 0x40000000)
    gdi32.SelectObject(mem, old)
    head = BITMAPINFOHEADER(biSize=40, biWidth=width, biHeight=-height, biPlanes=1, biBitCount=32)
    buf = ctypes.create_string_buffer(width * height * 4)
    lines = gdi32.GetDIBits(mem, bmp, 0, height, buf, ctypes.byref(head), 0)
    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mem)
    user32.ReleaseDC(None, screen)
    check(ok and lines == height, "the screen rectangle could not be copied")
    bgra = buf.raw
    rgb = bytearray(width * height * 3)
    rgb[0::3], rgb[1::3], rgb[2::3] = bgra[2::4], bgra[1::4], bgra[0::4]
    return Picture(width, height, bytes(rgb))


def capture(app, back):
    """Copies the backdrop's rectangle from the screen. Everything outside Loaf's canvas must be
    the backdrop's own colour, so nothing but the backdrop and Loaf can be in the picture."""
    left, top, width, height = back.rect
    pic = grab(left, top, width, height)
    ll, lt, n = app.rect()
    ll, lt = ll - left, lt - top
    stride = width * 3
    plain = bytes(back.colour)
    for y in range(height):
        row = pic.rgb[y * stride:(y + 1) * stride]
        if lt <= y < lt + n:
            row = row[:max(0, ll) * 3] + row[max(0, min(width, ll + n)) * 3:]
        check(row == plain * (len(row) // 3),
              "something other than the backdrop and Loaf is inside the backdrop's rectangle")
    return pic


def cpu_seconds(pid):
    """Kernel plus user time a process has used so far (0 when it cannot be opened)."""
    h = kernel32.OpenProcess(0x1000, False, pid)
    if not h:
        return 0.0
    t = [ctypes.c_uint64() for _ in range(4)]
    kernel32.GetProcessTimes(h, *map(ctypes.byref, t))
    kernel32.CloseHandle(h)
    return (t[2].value + t[3].value) / 1e7


def class_of(hwnd):
    buf = ctypes.create_unicode_buffer(128)
    user32.GetClassNameW(hwnd, buf, 128)
    return buf.value


def helper_dialog(app, timeout=10):
    """The visible dialog of a child process of the app (a report or About note), or None."""
    found = []

    def look():
        helpers = set(app.children())

        def each(hwnd, _):
            pid = wt.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if pid.value in helpers and user32.IsWindowVisible(hwnd) and class_of(hwnd) == "#32770":
                found.append(hwnd)
            return True

        user32.EnumWindows(ENUMPROC(each), 0)
        return bool(found)

    wait_until(look, timeout, 0.1)
    return found[0] if found else None


_READ_DIALOG = (
    "[Console]::OutputEncoding=[Text.Encoding]::UTF8;"
    "Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes;"
    "$e=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd});"
    "$all=$e.FindAll([System.Windows.Automation.TreeScope]::Descendants,"
    "[System.Windows.Automation.Condition]::TrueCondition);"
    "foreach($x in $all){{if($x.Current.Name){{$x.Current.Name}}}}")


def report_text(app):
    """Opens the last result's note (what a click on the pill or the menu line opens), reads its
    text through UI Automation, and closes it. Returns the text, or None when no note opened."""
    app.command(CMD_RESULT)
    hwnd = helper_dialog(app)
    if not hwnd:
        return None
    try:
        r = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command",
                            _READ_DIALOG.format(hwnd=hwnd)], capture_output=True, timeout=60)
        return r.stdout.decode("utf-8", "replace").replace("\r", "")
    finally:
        user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
        wait_until(lambda: not user32.IsWindow(hwnd), 5, 0.05)


# One script of the run: arguments, a work folder, cases.

PLACE = {"PosCorner": 0, "PosDx": 320, "PosDy": 240}  # away from the default corner


def arguments(description, extra=None):
    import argparse
    p = argparse.ArgumentParser(description=description)
    p.add_argument("--bin-dir", default=os.environ.get("COMPURR_BIN_DIR")
                   or os.path.join(REPO, "target", "release"),
                   help="folder with compurr.exe and purr.exe (default: COMPURR_BIN_DIR, "
                        "else target/release)")
    p.add_argument("--work-root", default=None,
                   help="folder for the run's work folder (default: the system temp folder)")
    p.add_argument("--only", default="", help="comma-separated case names")
    p.add_argument("--keep", action="store_true", help="keep the work folder")
    if extra:
        extra(p)
    a = p.parse_args()
    a.bin_dir = os.path.abspath(a.bin_dir)
    a.exe = os.path.join(a.bin_dir, "compurr.exe")
    if not os.path.isfile(a.exe) or not os.path.isfile(os.path.join(a.bin_dir, "purr.exe")):
        raise SystemExit(f"compurr.exe and purr.exe are not both in {a.bin_dir}")
    return a


class Work:
    """A new work folder of this run under the work root, removed at the end unless kept."""

    def __init__(self, args, tag):
        import tempfile
        root = os.path.abspath(args.work_root or tempfile.gettempdir())
        self.path = os.path.join(root, f"compurr-e2e-{tag}-{secrets.token_hex(3)}")
        self.keep = args.keep
        os.makedirs(self.path)

    def sub(self, name):
        path = os.path.join(self.path, name)
        os.makedirs(path)
        return path

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        if not self.keep:
            rmtree(self.path)


class Cases:
    """Runs named cases, prints one line each and a summary."""

    def __init__(self, title, only=""):
        self.title = title
        self.only = {n for n in only.split(",") if n}
        self.rows = []

    def _row(self, status, name, seconds, note):
        self.rows.append((status, name))
        tail = f": {note}" if note else ""
        print(f"{status} {self.title}/{name} ({seconds:.1f} s){tail}", flush=True)

    def run(self, name, fn):
        if self.only and name not in self.only:
            return
        start = time.monotonic()
        try:
            note = fn()
            status = "PASS"
        except CheckFailed as e:
            status, note = "FAIL", str(e)
        except Exception as e:  # a broken case is a failed case, with where it broke
            import traceback
            where = traceback.extract_tb(e.__traceback__)[-1]
            status, note = "FAIL", f"{type(e).__name__}: {e} (line {where.lineno})"
        self._row(status, name, time.monotonic() - start, note)

    def skip(self, name, why):
        if not self.only or name in self.only:
            self._row("SKIP", name, 0.0, why)

    def finish(self):
        count = {s: sum(1 for r in self.rows if r[0] == s) for s in ("PASS", "FAIL", "SKIP")}
        print(f"{self.title}: {count['PASS']} passed, {count['FAIL']} failed, "
              f"{count['SKIP']} not run", flush=True)
        return 1 if count["FAIL"] else 0


def left_overs(names):
    """The registry keys and data folders of the test namespaces `names` that still exist."""
    out = []
    for name in names:
        try:
            winreg.CloseKey(winreg.OpenKey(winreg.HKEY_CURRENT_USER, TEST_ROOT + "\\" + name))
            out.append("HKCU\\" + TEST_ROOT + "\\" + name)
        except OSError:
            pass
        folder = os.path.join(os.environ["LOCALAPPDATA"], "Compurr-Test", name)
        if os.path.exists(folder):
            out.append(folder)
    return out


def running_from(folder):
    """[(pid, exe path)] of the processes whose program file is in `folder` or below it."""
    kernel32.QueryFullProcessImageNameW.argtypes = [wt.HANDLE, wt.DWORD, wt.LPWSTR,
                                                    ctypes.POINTER(wt.DWORD)]
    root = os.path.normcase(os.path.realpath(folder)) + os.sep
    out = []
    for pid, _, _ in processes():
        h = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not h:
            continue
        buf = ctypes.create_unicode_buffer(1024)
        size = wt.DWORD(len(buf))
        if kernel32.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(size)):
            if os.path.normcase(os.path.realpath(buf.value)).startswith(root):
                out.append((pid, buf.value))
        kernel32.CloseHandle(h)
    return out
