//! Window tests of compurr.exe (CONTRACTS.md 10 and 11.4). Every test is `#[ignore]` and returns at
//! once unless `COMPURR_GUI_TESTS=1`; each run takes the machine-wide mutex `Local\Compurr.GuiTests`
//! and starts the app in a test namespace of its own, driven through the test hooks only (no real
//! pointer input). Job tests need the `fake-worker` feature and return at once without it.
//!
//! `COMPURR_GUI_TMP` names the folder for generated input files (default: the temp folder).

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use compurr_mascot::{Hit, Mood, Pill, Pose};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HMODULE, HWND, LPARAM, LRESULT, POINT, WAIT_ABANDONED, WAIT_OBJECT_0,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetStockObject, HBRUSH, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, WHITE_BRUSH,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{
    K32EnumProcessModules, K32GetModuleBaseNameW, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_ANY,
    RRF_RT_REG_DWORD, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ,
    ReleaseMutex, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
    GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumChildWindows, EnumWindows, FindWindowW,
    GA_ROOT, GetAncestor, GetClassNameW, GetDlgCtrlID, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetWindowPos,
    ShowWindow, WM_CLOSE, WM_COMMAND, WM_COPYDATA, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_SETTEXT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WindowFromPoint,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

const EXE: &str = env!("CARGO_BIN_EXE_compurr");
const FAKE: bool = cfg!(feature = "fake-worker");

// Test hook (CONTRACTS.md 10).
const OP_QUERY: usize = 1;
const OP_DPI: usize = 2;
const OP_TASKBAR: usize = 3;
const OP_FULLSCREEN: usize = 4;
const REDRAWS: isize = 0;
const TIMER_ARMED: isize = 2;
const FIRST_VISIBLE_US: isize = 3;
const MOOD: isize = 4;
const CANVAS: isize = 5;
const SUSPENDED: isize = 6;
const JOBS: isize = 7;
const VISIBLE: isize = 8;
const LEFT: isize = 9;
const TOP: isize = 10;
const TRAY: isize = 11;
const WORKERS: isize = 12;
const FLAGS: isize = 13;
const WORKER_PID: isize = 14;
const TRAY_ICON_PX: isize = 15;
// Bits of counter 13.
const FAILED: isize = 1;
const SAFE_NOTE: isize = 2;
const WARNINGS: isize = 4;
const CANCELLED: isize = 8;
const TEST_DROP: usize = 0x5452_5550;

// The app's private messages and menu commands (src/app.rs, src/menu.rs).
const WM_APP_TRAY: u32 = 0x8000 + 1;
const NIN_SELECT: isize = 0x400;
const NIN_KEYSELECT: isize = 0x401;
const CMD_RESULT: usize = 100;
const CMD_PAUSE: usize = 110;
const CMD_CANCEL: usize = 111;
const CMD_PINNED: usize = 120;
const CMD_TOPMOST: usize = 121;
const CMD_BALANCED: usize = 130;
const CMD_MEMORY_512: usize = 141;
const CMD_SIZE_128: usize = 152;
const CMD_QUIET_ALWAYS: usize = 161;
const CMD_MOTION_MINIMAL: usize = 172;
const CMD_AUTOSTART: usize = 180;
const CMD_COMPRESS_FILES: usize = 101;
const CMD_ABOUT: usize = 190;
const CMD_EXIT: usize = 191;

fn enabled() -> bool {
    std::env::var("COMPURR_GUI_TESTS").as_deref() == Ok("1")
}

/// Holds `Local\Compurr.GuiTests` (also serialises the tests of this binary, which run on threads).
struct GuiLock(HANDLE);

impl GuiLock {
    fn take() -> GuiLock {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let h = CreateMutexW(None, false, w!(r"Local\Compurr.GuiTests")).expect("GUI mutex");
            let r = WaitForSingleObject(h, 5 * 60 * 1000);
            assert!(
                r == WAIT_OBJECT_0 || r == WAIT_ABANDONED,
                "another GUI run held Local\\Compurr.GuiTests for 5 minutes"
            );
            GuiLock(h)
        }
    }
}

impl Drop for GuiLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

fn unique(tag: &str) -> String {
    let nanos =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    format!("app-{tag}-{:x}", nanos ^ std::process::id())
}

fn reg_root(name: &str) -> String {
    format!(r"Software\Compurr-Test\{name}")
}

fn reg_dword(path: &str, value: &str) -> Option<u32> {
    let mut v = 0u32;
    let mut len = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(value),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut v).cast()),
            Some(&mut len),
        )
    };
    r.is_ok().then_some(v)
}

/// A value of any type exists.
fn reg_value_exists(path: &str, value: &str) -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(value),
            RRF_RT_ANY,
            None,
            None,
            None,
        )
    }
    .is_ok()
}

fn reg_set_dword(path: &str, value: &str, v: u32) {
    unsafe {
        let mut key = HKEY::default();
        let r = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        );
        assert!(r.is_ok());
        let _ = RegSetValueExW(key, &HSTRING::from(value), None, REG_DWORD, Some(&v.to_le_bytes()));
        let _ = RegCloseKey(key);
    }
}

fn reg_key_exists(path: &str) -> bool {
    let mut key = HKEY::default();
    let ok =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut key) }
            .is_ok();
    if ok {
        unsafe {
            let _ = RegCloseKey(key);
        }
    }
    ok
}

/// Deletes `Software\Compurr-Test` when nothing is left in it.
fn delete_test_parent_if_empty() {
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!(r"Software\Compurr-Test"), None, KEY_READ, &mut key)
            .is_err()
        {
            return;
        }
        let (mut subkeys, mut values) = (0u32, 0u32);
        let r = RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut subkeys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        );
        let _ = RegCloseKey(key);
        if r.is_ok() && subkeys == 0 && values == 0 {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, w!(r"Software\Compurr-Test"));
        }
    }
}

fn data_dir(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Compurr-Test").join(name)
}

/// Generated input files with neutral names in a new folder.
fn inputs(tag: &str, count: usize) -> (PathBuf, Vec<PathBuf>) {
    let base = std::env::var_os("COMPURR_GUI_TMP").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = base.join(unique(tag));
    std::fs::create_dir_all(&dir).unwrap();
    let files = (0..count)
        .map(|i| {
            let p = dir.join(format!("sample-{i}.txt"));
            std::fs::write(&p, "compurr gui test\n".repeat(200 + i)).unwrap();
            p
        })
        .collect();
    (dir, files)
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if f() {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// One running compurr.exe in its own test namespace; closed and cleaned up on drop.
struct App {
    name: String,
    child: Child,
    owner: HWND,
    test_msg: u32,
    envs: Vec<(String, String)>,
}

impl App {
    fn start(tag: &str, args: &[&str], envs: &[(&str, &str)], settings: &[(&str, u32)]) -> App {
        let name = unique(tag);
        for (value, v) in settings {
            reg_set_dword(&reg_root(&name), value, *v);
        }
        let envs: Vec<(String, String)> =
            envs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let child = Command::new(EXE)
            .args(args)
            .env("COMPURR_TEST", &name)
            .envs(envs.iter().map(|(k, v)| (k, v)))
            .spawn()
            .expect("start compurr.exe");
        let class = HSTRING::from(format!("CompurrMainTest_{name}"));
        let mut owner = HWND::default();
        let found = wait_until(Duration::from_secs(10), || {
            match unsafe { FindWindowW(&class, PCWSTR::null()) } {
                Ok(h) => {
                    owner = h;
                    true
                }
                Err(_) => false,
            }
        });
        let test_msg = unsafe { RegisterWindowMessageW(w!("Compurr.Test")) };
        let app = App { name, child, owner, test_msg, envs };
        assert!(found, "the owner window did not appear");
        app
    }

    fn op(&self, op: usize, arg: isize) -> isize {
        unsafe { SendMessageW(self.owner, self.test_msg, Some(WPARAM(op)), Some(LPARAM(arg))) }.0
    }

    fn q(&self, id: isize) -> isize {
        self.op(OP_QUERY, id)
    }

    fn command(&self, id: usize) {
        unsafe {
            SendMessageW(self.owner, WM_COMMAND, Some(WPARAM(id)), Some(LPARAM(0)));
        }
    }

    fn loaf(&self) -> HWND {
        unsafe {
            FindWindowW(&HSTRING::from(format!("CompurrLoafTest_{}", self.name)), PCWSTR::null())
        }
        .expect("the Loaf window")
    }

    fn reg(&self, value: &str) -> Option<u32> {
        reg_dword(&reg_root(&self.name), value)
    }

    /// Runs compurr.exe again in the same namespace (a second instance) and returns it.
    fn second(&self, args: &[&Path]) -> Child {
        Command::new(EXE)
            .args(args)
            .env("COMPURR_TEST", &self.name)
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .spawn()
            .expect("start a second compurr.exe")
    }

    fn test_drop(&self, paths: &[PathBuf]) -> isize {
        let mut payload: Vec<u16> = Vec::new();
        for p in paths {
            payload.extend(p.as_os_str().encode_wide_vec());
            payload.push(0);
        }
        payload.push(0);
        let cds = COPYDATASTRUCT {
            dwData: TEST_DROP,
            cbData: (payload.len() * 2) as u32,
            lpData: payload.as_ptr() as *mut _,
        };
        unsafe {
            SendMessageW(
                self.owner,
                WM_COPYDATA,
                Some(WPARAM(0)),
                Some(LPARAM(&raw const cds as isize)),
            )
        }
        .0
    }

    /// Sends a mouse message to Loaf at a screen point (client coordinates from the current
    /// window position, as the hook reports it).
    fn mouse(&self, msg: u32, sx: i32, sy: i32) {
        let (cx, cy) = (sx - self.q(LEFT) as i32, sy - self.q(TOP) as i32);
        let lp = ((cy as u16 as isize) << 16) | (cx as u16 as isize);
        let wp = if msg == WM_LBUTTONUP { 0 } else { 1 };
        unsafe {
            SendMessageW(self.loaf(), msg, Some(WPARAM(wp)), Some(LPARAM(lp)));
        }
    }

    /// Waits for the process to end by itself; true when it did with `code`.
    fn exits_with(&mut self, code: i32, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status.code() == Some(code);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            unsafe {
                let _ = PostMessageW(Some(self.owner), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            let closed =
                wait_until(Duration::from_secs(5), || matches!(self.child.try_wait(), Ok(Some(_))));
            if !closed {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(reg_root(&self.name)));
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(reg_root(&self.name)));
        }
        delete_test_parent_if_empty();
        let _ = std::fs::remove_dir_all(data_dir(&self.name));
    }
}

trait WideVec {
    fn encode_wide_vec(&self) -> Vec<u16>;
}

impl WideVec for std::ffi::OsStr {
    fn encode_wide_vec(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().collect()
    }
}

/// Process ids of the running children of `parent`.
fn children(parent: u32) -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e =
            PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            if e.th32ParentProcessID == parent {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe extern "system" fn plain_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// A plain window of the test's own, covering the square at (`left`, `top`). It is topmost too, so
/// that once placed directly below Loaf no other topmost window can come between the two.
fn backdrop(left: i32, top: i32, size: i32) -> HWND {
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).unwrap();
        let class = w!("CompurrGuiTestBackdrop");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(plain_proc),
            hInstance: module.into(),
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("backdrop"),
            WS_POPUP,
            left,
            top,
            size,
            size,
            None,
            None,
            Some(module.into()),
            None,
        )
        .unwrap();
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        h
    }
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn pinned_loaf_and_the_window_hooks() {
    if !enabled() {
        return;
    }
    let _lock = GuiLock::take();
    // Away from the default corner, where another workstream's test instance may sit.
    let app = App::start("pin", &[], &[], &[("PosCorner", 0), ("PosDx", 320), ("PosDy", 240)]);
    assert!(wait_until(Duration::from_secs(5), || app.q(VISIBLE) == 1), "Loaf is visible");
    assert!(app.q(FIRST_VISIBLE_US) > 0, "counter 3 is set");
    assert!(app.q(REDRAWS) > 0);
    let dpi = unsafe { GetDpiForWindow(app.loaf()) };
    assert_eq!(app.q(CANVAS), compurr_mascot::canvas_px(96, dpi) as isize);
    assert_eq!(app.q(SUSPENDED), 0);
    assert_eq!(app.q(TRAY), 1, "tray icon present");

    // TaskbarCreated: the icon is (re)added, exactly once.
    assert_eq!(app.op(OP_TASKBAR, 0), 1);
    assert_eq!(app.q(TRAY), 1);

    // Full-screen app on Loaf's monitor: hidden and suspended, then back.
    assert_eq!(app.op(OP_FULLSCREEN, 1), 1);
    assert_eq!(app.q(VISIBLE), 0);
    assert_eq!(app.op(OP_FULLSCREEN, 0), 0);
    assert_eq!(app.q(VISIBLE), 1);

    // DPI: canvas follows, top-left stays.
    let (left, top) = (app.q(LEFT), app.q(TOP));
    for new_dpi in [144u32, 192] {
        let n = app.op(OP_DPI, new_dpi as isize);
        assert_eq!(n, compurr_mascot::canvas_px(96, new_dpi) as isize);
        assert_eq!(app.q(CANVAS), n);
        assert_eq!((app.q(LEFT), app.q(TOP)), (left, top), "top-left kept at {new_dpi}");
    }
    assert_eq!(app.op(OP_DPI, dpi as isize), compurr_mascot::canvas_px(96, dpi) as isize);

    // DPI change in the middle of a message-driven drag: Loaf stays under the pointer.
    for new_dpi in [144u32, 192] {
        let n = app.q(CANVAS) as i32;
        let (x0, y0) = (app.q(LEFT) as i32, app.q(TOP) as i32);
        let grab = (x0 + n / 2, y0 + n / 2);
        app.mouse(WM_LBUTTONDOWN, grab.0, grab.1);
        app.mouse(WM_MOUSEMOVE, grab.0 - 30, grab.1 - 20);
        assert_eq!((app.q(LEFT) as i32, app.q(TOP) as i32), (x0 - 30, y0 - 20), "drag moves Loaf");
        let n2 = app.op(OP_DPI, new_dpi as isize) as i32;
        assert_eq!(n2, compurr_mascot::canvas_px(96, new_dpi) as i32);
        let pointer = (grab.0 - 60, grab.1 - 40);
        app.mouse(WM_MOUSEMOVE, pointer.0, pointer.1);
        let (l2, t2) = (app.q(LEFT) as i32, app.q(TOP) as i32);
        let fx = (pointer.0 - l2) as f32 / n2 as f32;
        let fy = (pointer.1 - t2) as f32 / n2 as f32;
        assert!(
            (fx - 0.5).abs() < 0.02 && (fy - 0.5).abs() < 0.02,
            "pointer at ({fx}, {fy}) of Loaf at dpi {new_dpi}"
        );
        app.mouse(WM_LBUTTONUP, pointer.0, pointer.1);
        app.op(OP_DPI, dpi as isize);
    }
    let n = app.q(CANVAS) as i32;

    // Hit area: a canvas corner is the window below, the body is Loaf.
    let (l, t) = (app.q(LEFT) as i32, app.q(TOP) as i32);
    let below = backdrop(l - 40, t - 40, n + 80);
    // Directly under Loaf in the topmost band, so no other window sits between the two.
    unsafe {
        let _ = SetWindowPos(
            below,
            Some(app.loaf()),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    std::thread::sleep(Duration::from_millis(100));
    let at = |x: i32, y: i32| unsafe { WindowFromPoint(POINT { x, y }) };
    let mood = Mood::ALL[app.q(MOOD) as usize];
    let mut px = vec![0u8; (n * n * 4) as usize];
    compurr_mascot::draw(
        &mut px,
        n as u32,
        &Pose::rest(mood),
        compurr_mascot::Channels::BgraPremul,
        true,
    );
    let row = (n / 2) as usize;
    let edge = (0..n as usize)
        .find(|&x| px[(row * n as usize + x) * 4 + 3] != 0)
        .expect("a drawn pixel on the middle row") as i32;
    let corner = unsafe { GetAncestor(at(l + 1, t + 1), GA_ROOT) };
    let body_edge = at(l + edge + 2, t + n / 2);
    let centre = at(l + n / 2, t + n / 2);
    unsafe {
        let _ = DestroyWindow(below);
    }
    assert_eq!(corner, below, "canvas corner passes through (found a {} window)", class_of(corner));
    assert_eq!(body_edge, app.loaf(), "body edge is Loaf");
    assert_eq!(centre, app.loaf());
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn tray_mode_shows_loaf_only_when_asked() {
    if !enabled() {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("tray", &["--tray"], &[], &[("Pinned", 0)]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(app.q(VISIBLE), 0, "no widget at a --tray start");
    assert_eq!(app.q(SUSPENDED), 1);

    // A second `--tray` start (autostart) leaves the running instance as it is.
    let mut again = app.second(&[Path::new("--tray")]);
    assert_eq!(again.wait().unwrap().code(), Some(0));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(app.q(VISIBLE), 0, "a second --tray start shows nothing");

    // A plain second start asks the running instance to show Loaf.
    let mut second = app.second(&[]);
    assert_eq!(second.wait().unwrap().code(), Some(0));
    assert!(wait_until(Duration::from_secs(2), || app.q(VISIBLE) == 1));
    // It leaves 10 s after the last interaction.
    assert!(wait_until(Duration::from_secs(14), || app.q(VISIBLE) == 0), "Loaf left");

    // Tray icon click, then the keyboard.
    unsafe {
        let _ =
            PostMessageW(Some(app.owner), WM_APP_TRAY, WPARAM(0), LPARAM(NIN_SELECT | (1 << 16)));
    }
    assert!(wait_until(Duration::from_secs(2), || app.q(VISIBLE) == 1), "tray click shows Loaf");
    unsafe {
        let _ = PostMessageW(
            Some(app.owner),
            WM_APP_TRAY,
            WPARAM(0),
            LPARAM(NIN_KEYSELECT | (1 << 16)),
        );
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(app.q(VISIBLE), 1);
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn forwarded_paths_within_a_second_become_one_job() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("fwd", &[], &[], &[]);
    let (dir, files) = inputs("fwd", 5);
    let mut seconds: Vec<Child> = files.iter().map(|f| app.second(&[f.as_path()])).collect();
    for s in &mut seconds {
        assert_eq!(s.wait().unwrap().code(), Some(0), "the second instance forwarded");
    }
    let mut most = 0;
    assert!(wait_until(Duration::from_secs(4), || {
        most = most.max(app.q(JOBS));
        most > 0
    }));
    assert!(
        wait_until(Duration::from_secs(20), || {
            most = most.max(app.q(JOBS));
            app.q(JOBS) == 0
        }),
        "the job ended"
    );
    assert_eq!(most, 1, "five forwarded paths made one job");
    assert_eq!(app.reg("AssocDone"), Some(1), "the archive counted as a success");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn test_drop_pause_resume_and_cancel() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("drop", &[], &[], &[]);
    let (dir, files) = inputs("drop", 2);

    assert_eq!(app.test_drop(&files), 1, "drop accepted with a copy effect");
    assert_eq!(app.q(JOBS), 1);
    std::thread::sleep(Duration::from_millis(400));
    app.command(CMD_PAUSE);
    // The fake job takes about 5 s; paused it must still be there after 6.5 s.
    std::thread::sleep(Duration::from_millis(6_500));
    assert_eq!(app.q(JOBS), 1, "paused job still running");
    app.command(CMD_PAUSE);
    assert!(wait_until(Duration::from_secs(15), || app.q(JOBS) == 0), "resumed job ended");
    assert_eq!(app.reg("AssocDone"), Some(1));

    let mood = || Mood::ALL[app.q(MOOD) as usize];
    let working = |m: Mood| matches!(m, Mood::KneadA | Mood::KneadB | Mood::Paused);
    // A cancel while working, then one while paused: each ends the job and Loaf stops working.
    for pause_first in [false, true] {
        assert_eq!(app.test_drop(&files), 1);
        std::thread::sleep(Duration::from_millis(400));
        if pause_first {
            app.command(CMD_PAUSE);
            assert!(
                wait_until(Duration::from_secs(1), || mood() == Mood::Paused),
                "paused: {:?}",
                mood()
            );
        }
        let started = Instant::now();
        app.command(CMD_CANCEL);
        assert!(wait_until(Duration::from_secs(3), || app.q(JOBS) == 0), "cancel ended the job");
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(wait_until(Duration::from_secs(3), || children(app.child.id()).is_empty()));
        assert!(!working(mood()), "Loaf still works after the cancel: {:?}", mood());
    }
    // Asleep costs nothing: once Loaf sleeps (60 s after the cancel), no timer is armed.
    assert!(
        wait_until(Duration::from_secs(75), || mood() == Mood::Sleep && app.q(TIMER_ARMED) == 0),
        "after the cancel: {:?}, timer armed {}",
        mood(),
        app.q(TIMER_ARMED)
    );
    let redraws = app.q(REDRAWS);
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(app.q(REDRAWS), redraws, "no redraw while asleep");
    assert_eq!(app.q(TIMER_ARMED), 0);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn a_worker_that_dies_while_paused_restarts_paused() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("paused-death", &[], &[], &[]);
    let (dir, files) = inputs("paused-death", 1);
    assert_eq!(app.test_drop(&files), 1);
    std::thread::sleep(Duration::from_millis(400));
    app.command(CMD_PAUSE);
    let mood = || Mood::ALL[app.q(MOOD) as usize];
    assert!(wait_until(Duration::from_secs(1), || mood() == Mood::Paused));
    let first = children(app.child.id());
    assert_eq!(first.len(), 1, "one worker");
    kill(first[0]);
    // The safe retry starts and stays paused, as Loaf still shows.
    let mut second = Vec::new();
    assert!(
        wait_until(Duration::from_secs(5), || {
            second = children(app.child.id());
            second.len() == 1 && second[0] != first[0]
        }),
        "a new worker started"
    );
    std::thread::sleep(Duration::from_millis(6_500));
    assert_eq!(app.q(JOBS), 1, "the new worker is paused");
    assert_eq!(mood(), Mood::Paused);
    app.command(CMD_PAUSE);
    assert!(wait_until(Duration::from_secs(15), || app.q(JOBS) == 0), "resumed job ended");
    assert_eq!(app.reg("AssocDone"), Some(1), "the retry made the archive");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

/// Ends a process the way a crash or the memory limit would.
fn kill(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, false, pid).expect("open the worker");
        let _ = TerminateProcess(h, 0xC000_0005);
        let _ = CloseHandle(h);
    }
}

unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> BOOL {
    unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
    BOOL(1)
}

/// The visible dialog of a child process of the app: (its process id, the dialog).
fn helper_dialog(app: &App) -> Option<(u32, HWND)> {
    let mut found = None;
    wait_until(Duration::from_secs(10), || {
        let helpers = children(app.child.id());
        let mut tops: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&raw mut tops as isize));
        }
        found = tops.into_iter().find_map(|h| {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            let visible = unsafe { IsWindowVisible(h) }.as_bool();
            (visible && helpers.contains(&pid) && class_of(h) == "#32770").then_some((pid, h))
        });
        found.is_some()
    });
    found
}

/// A child control of `dialog` by class and id.
fn control(dialog: HWND, class: &str, id: i32) -> Option<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(dialog), Some(collect), LPARAM(&raw mut all as isize));
    }
    all.into_iter().find(|&h| class_of(h) == class && unsafe { GetDlgCtrlID(h) } == id)
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn dialogs_run_in_a_helper_and_a_picked_file_becomes_a_job() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("pick", &[], &[], &[]);
    let (dir, files) = inputs("pick", 1);

    // About: a system dialog in a short-lived child process, never in the app itself.
    app.command(CMD_ABOUT);
    let (pid, dialog) = helper_dialog(&app).expect("the About dialog");
    assert_ne!(pid, app.child.id());
    unsafe {
        let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    assert!(
        wait_until(Duration::from_secs(5), || children(app.child.id()).is_empty()),
        "the dialog's process ended"
    );

    // "Compress files…": the path typed into the picker becomes a job.
    app.command(CMD_COMPRESS_FILES);
    let (pid, dialog) = helper_dialog(&app).expect("the file picker");
    assert_ne!(pid, app.child.id());
    let mut edit = None;
    wait_until(Duration::from_secs(5), || {
        edit = control(dialog, "Edit", 1148);
        edit.is_some()
    });
    let edit = edit.expect("the file name box");
    // The picker takes a plain full path (no `\\?\` prefix, no short names).
    let full = std::fs::canonicalize(&files[0]).unwrap();
    let full = full.to_string_lossy();
    let name = HSTRING::from(full.strip_prefix(r"\\?\").unwrap_or(&full));
    unsafe {
        SendMessageW(edit, WM_SETTEXT, Some(WPARAM(0)), Some(LPARAM(name.as_ptr() as isize)));
        let open = control(dialog, "Button", 1).map_or(0, |h| h.0 as isize);
        let _ = PostMessageW(Some(dialog), WM_COMMAND, WPARAM(1), LPARAM(open));
    }
    assert!(
        wait_until(Duration::from_secs(5), || app.q(JOBS) == 1),
        "the picked file started a job"
    );
    assert!(wait_until(Duration::from_secs(20), || app.q(JOBS) == 0));
    assert_eq!(app.reg("AssocDone"), Some(1));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs one dropped job under `COMPURR_FAKE=script` and returns the worker processes seen and
/// whether it counted as a success.
fn crash_run(script: &str) -> (usize, bool) {
    let app = App::start("crash", &[], &[("COMPURR_FAKE", script)], &[]);
    let (dir, files) = inputs("crash", 1);
    let mut workers = std::collections::BTreeSet::new();
    assert_eq!(app.test_drop(&files), 1);
    let done = wait_until(Duration::from_secs(20), || {
        workers.extend(children(app.child.id()));
        app.q(JOBS) == 0
    });
    assert!(done, "the job ended");
    let ok = app.reg("AssocDone") == Some(1);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
    (workers.len(), ok)
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn a_compress_crash_gets_exactly_one_safe_retry() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    assert_eq!(crash_run("crash-once"), (2, true), "crash, then a --safe retry that succeeds");
    assert_eq!(crash_run("crash"), (2, false), "crash, one retry, then failed");
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn menu_settings_reach_the_test_key_and_unregister_removes_it() {
    if !enabled() {
        return;
    }
    let _lock = GuiLock::take();
    let run_key = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let autostart_before = reg_value_exists(run_key, "Compurr");
    let mut app = App::start("menu", &[], &[], &[]);
    assert!(wait_until(Duration::from_secs(5), || app.q(VISIBLE) == 1));
    assert_eq!(app.reg("SizeDip"), None, "nothing is written before a change");

    app.command(CMD_SIZE_128);
    let dpi = unsafe { GetDpiForWindow(app.loaf()) };
    assert_eq!(app.q(CANVAS), compurr_mascot::canvas_px(128, dpi) as isize);
    app.command(CMD_TOPMOST);
    app.command(CMD_MEMORY_512);
    app.command(CMD_BALANCED);
    app.command(CMD_QUIET_ALWAYS);
    app.command(CMD_MOTION_MINIMAL);
    app.command(CMD_AUTOSTART);
    app.command(CMD_PINNED);
    assert_eq!(app.q(VISIBLE), 0, "unpinned Loaf leaves");
    for (value, want) in [
        ("SizeDip", 128),
        ("Topmost", 0),
        ("BudgetMiB", 512),
        ("Profile", 1),
        ("Quiet", 1),
        ("Motion", 2),
        ("Pinned", 0),
    ] {
        assert_eq!(app.reg(value), Some(want), "{value}");
    }
    let autostart_after = reg_value_exists(run_key, "Compurr");
    assert_eq!(autostart_before, autostart_after, "no real shell entry in a test namespace");

    unsafe {
        let _ = PostMessageW(Some(app.owner), WM_COMMAND, WPARAM(CMD_EXIT), LPARAM(0));
    }
    assert!(app.exits_with(0, Duration::from_secs(5)), "Exit ends the app with 0");

    let root = reg_root(&app.name);
    assert!(reg_key_exists(&root));
    let status =
        Command::new(EXE).arg("--unregister").env("COMPURR_TEST", &app.name).status().unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(!reg_key_exists(&root), "--unregister leaves no test key");
}

fn open_process(pid: u32) -> HANDLE {
    unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) }
        .expect("open the process")
}

/// Lower-case names of the modules loaded in a process.
fn modules(pid: u32) -> std::collections::BTreeSet<String> {
    unsafe {
        let h = open_process(pid);
        let mut list = vec![HMODULE::default(); 1024];
        let mut needed = 0u32;
        let ok = K32EnumProcessModules(
            h,
            list.as_mut_ptr(),
            (list.len() * size_of::<HMODULE>()) as u32,
            &mut needed,
        );
        assert!(ok.as_bool(), "the module list");
        list.truncate(needed as usize / size_of::<HMODULE>());
        let names = list
            .iter()
            .map(|&m| {
                let mut buf = [0u16; 260];
                let n = K32GetModuleBaseNameW(h, Some(m), &mut buf);
                String::from_utf16_lossy(&buf[..n as usize]).to_lowercase()
            })
            .collect();
        let _ = CloseHandle(h);
        names
    }
}

/// Private bytes (the commit charge) of a process.
fn private_bytes(pid: u32) -> usize {
    unsafe {
        let h = open_process(pid);
        let mut c = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let ok = K32GetProcessMemoryInfo(h, (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb);
        let _ = CloseHandle(h);
        assert!(ok.as_bool(), "the memory counters");
        c.PrivateUsage
    }
}

/// The screen point at the middle of Loaf's result pill.
fn pill_point(app: &App) -> (i32, i32) {
    let pose = Pose { pill: Some(Pill::Saved(57)), ..Pose::rest(Mood::ALL[app.q(MOOD) as usize]) };
    let (mut sx, mut sy, mut count) = (0.0f32, 0.0f32, 0.0f32);
    for iy in 0..=64 {
        for ix in 0..=64 {
            let (x, y) = (ix as f32 / 64.0, iy as f32 / 64.0);
            if compurr_mascot::hit(&pose, x, y) == Hit::Pill {
                sx += x;
                sy += y;
                count += 1.0;
            }
        }
    }
    assert!(count > 0.0, "the pose has a pill");
    let n = app.q(CANVAS) as f32;
    (app.q(LEFT) as i32 + (sx / count * n) as i32, app.q(TOP) as i32 + (sy / count * n) as i32)
}

fn click(app: &App, at: (i32, i32)) {
    app.mouse(WM_LBUTTONDOWN, at.0, at.1);
    app.mouse(WM_LBUTTONUP, at.0, at.1);
}

#[test]
#[ignore = "starts compurr.exe; needs COMPURR_GUI_TESTS=1"]
fn the_reveal_helper_starts_and_exits() {
    if !enabled() {
        return;
    }
    let _lock = GuiLock::take();
    // Nothing exists at this path, so no folder window can open; the helper still ends by itself.
    let name = unique("reveal-direct");
    let missing = std::env::temp_dir().join(&name).join("gone.purr");
    let mut helper = Command::new(EXE)
        .arg("--reveal")
        .arg(&missing)
        .env("COMPURR_TEST", &name)
        .spawn()
        .expect("start compurr.exe --reveal");
    let ended = wait_until(Duration::from_secs(10), || matches!(helper.try_wait(), Ok(Some(_))));
    if !ended {
        let _ = helper.kill();
    }
    let code = helper.wait().unwrap().code();
    // A build without the helper would have started the whole app in this namespace.
    let _ = std::fs::remove_dir_all(data_dir(&name));
    assert!(ended, "compurr.exe --reveal did not end by itself");
    assert_eq!(code, Some(1), "nothing to reveal");
    assert!(!reg_key_exists(&reg_root(&name)), "no registry access");
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn a_pill_click_reveals_the_result_from_a_helper_process() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("reveal", &[], &[], &[("PosCorner", 0), ("PosDx", 320), ("PosDy", 240)]);
    let (dir, files) = inputs("reveal", 1);
    // Forwarded, not dropped: the test drop builds a shell data object inside the app, which
    // loads the very DLLs this test looks for.
    let mut second = app.second(&[files[0].as_path()]);
    assert_eq!(second.wait().unwrap().code(), Some(0));
    assert!(wait_until(Duration::from_secs(5), || app.q(JOBS) == 1), "the job started");
    assert!(wait_until(Duration::from_secs(20), || app.q(JOBS) == 0), "the job ended");
    let me = app.child.id();
    assert!(wait_until(Duration::from_secs(3), || children(me).is_empty()));
    std::thread::sleep(Duration::from_millis(500));
    let before = modules(me);

    // The fake worker writes no archive, so the helper finds nothing to select and no folder
    // window opens.
    click(&app, pill_point(&app));
    let helper_seen = !children(me).is_empty();
    assert!(
        wait_until(Duration::from_secs(10), || children(me).is_empty()),
        "the helper ended by itself"
    );
    std::thread::sleep(Duration::from_millis(500));
    let after = modules(me);
    let loaded: Vec<&String> = after.difference(&before).collect();
    assert!(
        helper_seen && loaded.is_empty(),
        "a compurr.exe --reveal child started: {helper_seen}; modules the app loaded for the \
         click: {loaded:?}"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

/// One dropped job under `COMPURR_FAKE=script`: counters 12, 13 and 14 once it has ended.
fn counters_after(script: &str) -> (isize, isize, isize) {
    let app = App::start("count", &[], &[("COMPURR_FAKE", script)], &[]);
    let (dir, files) = inputs("count", 1);
    assert_eq!(app.test_drop(&files), 1);
    assert!(wait_until(Duration::from_secs(20), || app.q(JOBS) == 0), "the {script} job ended");
    let counters = (app.q(WORKERS), app.q(FLAGS), app.q(WORKER_PID));
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
    counters
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn the_job_counters_follow_the_worker() {
    if !enabled() || !FAKE {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("count", &[], &[], &[]);
    let (dir, files) = inputs("count", 1);
    let counters = || (app.q(WORKERS), app.q(FLAGS), app.q(WORKER_PID));
    assert_eq!(counters(), (0, 0, 0), "before any job");

    // A normal job: one worker, whose process id is counter 14 while it runs.
    assert_eq!(app.test_drop(&files), 1);
    let pid = app.q(WORKER_PID);
    assert_eq!(children(app.child.id()), vec![pid as u32], "the worker");
    assert_eq!(app.q(WORKERS), 1);
    assert!(wait_until(Duration::from_secs(20), || app.q(JOBS) == 0));
    assert_eq!(counters(), (1, 0, 0), "after a normal job");

    // A cancelled job.
    assert_eq!(app.test_drop(&files), 1);
    std::thread::sleep(Duration::from_millis(400));
    app.command(CMD_CANCEL);
    assert!(wait_until(Duration::from_secs(3), || app.q(JOBS) == 0));
    assert_eq!(counters(), (1, CANCELLED, 0), "after a cancelled job");

    // A worker killed mid-job: the safe retry is a second worker, and the report says so.
    assert_eq!(app.test_drop(&files), 1);
    std::thread::sleep(Duration::from_millis(400));
    let first = app.q(WORKER_PID);
    assert!(first > 0);
    kill(first as u32);
    assert!(
        wait_until(Duration::from_secs(5), || {
            let now = app.q(WORKER_PID);
            now != 0 && now != first
        }),
        "a second worker started"
    );
    assert_eq!(app.q(WORKERS), 2);
    assert!(wait_until(Duration::from_secs(20), || app.q(JOBS) == 0));
    assert_eq!(counters(), (2, SAFE_NOTE, 0), "after a killed worker");
    drop(app);
    let _ = std::fs::remove_dir_all(dir);

    assert_eq!(counters_after("fail"), (1, FAILED, 0), "a failed job");
    assert_eq!(counters_after("warn"), (1, WARNINGS, 0), "warnings");
    assert_eq!(
        counters_after("crash"),
        (2, FAILED, 0),
        "two dead workers: failed, and no safe-mode note"
    );
}

#[test]
#[ignore = "opens windows; needs COMPURR_GUI_TESTS=1"]
fn the_tray_icon_is_redrawn_when_the_dpi_changes() {
    if !enabled() {
        return;
    }
    let _lock = GuiLock::take();
    let app = App::start("traydpi", &[], &[], &[("PosCorner", 0), ("PosDx", 320), ("PosDy", 240)]);
    assert!(wait_until(Duration::from_secs(5), || app.q(TRAY) == 1));
    let small_icon = |dpi: u32| unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) } as isize;
    // The notification area is on the primary monitor.
    let mut primary = 96u32;
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut dpi_y = 0u32;
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut primary, &mut dpi_y);
    }
    assert_eq!(app.q(TRAY_ICON_PX), small_icon(primary), "at start");
    for dpi in [144u32, 192, 96] {
        app.op(OP_DPI, dpi as isize);
        assert_eq!(app.q(TRAY_ICON_PX), small_icon(dpi), "tray icon at {dpi}");
        assert_eq!(app.q(TRAY), 1, "the icon is still in the tray at {dpi}");
    }
    app.op(OP_DPI, primary as isize);
    assert_eq!(app.q(TRAY_ICON_PX), small_icon(primary));
}

unsafe extern "system" fn collect_folder_windows(h: HWND, out: LPARAM) -> BOOL {
    if class_of(h) == "CabinetWClass" && unsafe { IsWindowVisible(h) }.as_bool() {
        unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
    }
    BOOL(1)
}

/// The visible Explorer folder windows.
fn folder_windows() -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect_folder_windows), LPARAM(&raw mut all as isize));
    }
    all
}

fn title_of(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// PLAN.md 8, "Idle memory after use": private bytes of the app 60 s after a file picker, an About
/// dialog, a finished job, a pill click and a result dialog, on the real engine. Run it on the
/// release build for the numbers that count:
/// `cargo test --release -p compurr-app --test gui -- --ignored --nocapture idle_memory`.
/// The pill click opens a real folder window on the generated input folder; the test closes it
/// when it is a window of its own (never a tab in a window that was already open).
#[test]
#[ignore = "opens windows and takes six minutes; needs COMPURR_GUI_TESTS=1"]
fn idle_memory_after_use() {
    const GATE: usize = 4_000_000;
    const TARGET: usize = 2_500_000;
    if !enabled() || FAKE {
        return;
    }
    // The GUI mutex is held for each step, not across the 60 s waits.
    let lock = GuiLock::take();
    let app = App::start("idle", &[], &[], &[("PosCorner", 0), ("PosDx", 320), ("PosDy", 240)]);
    let me = app.child.id();
    let (dir, files) = inputs("idle", 2);
    assert!(wait_until(Duration::from_secs(5), || app.q(VISIBLE) == 1));
    drop(lock);
    std::thread::sleep(Duration::from_secs(5));
    let mut rows = Vec::new();
    let mut record = |what: &'static str| {
        let bytes = private_bytes(me);
        println!(
            "private bytes {what}: {bytes} B = {:.2} MB (target 2.5 MB: {}, gate 4.0 MB: {})",
            bytes as f64 / 1e6,
            if bytes <= TARGET { "met" } else { "missed" },
            if bytes <= GATE { "passed" } else { "FAILED" },
        );
        rows.push((what, bytes));
    };
    record("5 s after the start");
    let mut settle = |what: &'static str| {
        std::thread::sleep(Duration::from_secs(60));
        record(what);
    };
    let close_dialog = |what: &str| {
        let (pid, dialog) = helper_dialog(&app).unwrap_or_else(|| panic!("the {what} dialog"));
        assert_ne!(pid, me, "{what} runs in a helper");
        std::thread::sleep(Duration::from_secs(1));
        unsafe {
            let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        assert!(
            wait_until(Duration::from_secs(5), || children(me).is_empty()),
            "the {what} helper ended"
        );
    };
    // Jobs are forwarded by a second instance (what "Open with", Send to and the right-click verb
    // do). The test drop would build a shell data object inside the app, which loads eight shell
    // DLLs there and adds 0.6 to 0.8 MB that no real drop costs.
    let job = |file: &PathBuf| {
        let archive = PathBuf::from(format!("{}.purr", file.display()));
        let mut second = app.second(&[file.as_path()]);
        assert_eq!(second.wait().unwrap().code(), Some(0));
        assert!(
            wait_until(Duration::from_secs(30), || archive.is_file() && app.q(JOBS) == 0),
            "the job made {}",
            archive.display()
        );
        assert_eq!(app.q(FLAGS), 0, "a clean job");
    };

    {
        let _lock = GuiLock::take();
        app.command(CMD_COMPRESS_FILES);
        close_dialog("file picker");
    }
    settle("60 s after a file picker");
    {
        let _lock = GuiLock::take();
        app.command(CMD_ABOUT);
        close_dialog("About");
    }
    settle("60 s after an About dialog");
    {
        let _lock = GuiLock::take();
        job(&files[0]);
    }
    settle("60 s after a finished job");
    {
        let _lock = GuiLock::take();
        job(&files[1]);
        std::thread::sleep(Duration::from_millis(500));
        let open_before = folder_windows();
        let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
        click(&app, pill_point(&app));
        let mut shown = None;
        let revealed = wait_until(Duration::from_secs(15), || {
            shown = folder_windows().into_iter().find(|&h| title_of(h).contains(&folder));
            shown.is_some()
        });
        assert!(revealed, "a folder window on {folder} opened");
        assert!(
            wait_until(Duration::from_secs(10), || children(me).is_empty()),
            "the --reveal helper ended"
        );
        match shown {
            Some(h) if !open_before.contains(&h) => unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => println!("the folder opened as a tab of an existing window: left open"),
        }
    }
    settle("60 s after a pill click");
    {
        let _lock = GuiLock::take();
        // A path that is not there fails the job; its result line opens the details dialog.
        let mut second = app.second(&[dir.join("not-there.txt").as_path()]);
        assert_eq!(second.wait().unwrap().code(), Some(0));
        // It fails within milliseconds, so the report is what to wait for, not the job.
        assert!(
            wait_until(Duration::from_secs(30), || app.q(FLAGS) & FAILED == FAILED
                && app.q(JOBS) == 0),
            "the job failed"
        );
        app.command(CMD_RESULT);
        close_dialog("result");
    }
    settle("60 s after a result dialog");

    drop(app);
    let _ = std::fs::remove_dir_all(dir);
    assert!(
        rows.iter().all(|&(_, bytes)| bytes <= GATE),
        "idle memory after use is over the 4.0 MB gate: {rows:?}"
    );
}
