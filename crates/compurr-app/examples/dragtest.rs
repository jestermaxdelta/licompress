//! The single real-drop check (CONTRACTS.md 11.4): one OLE drag of temp files onto Loaf, driven by
//! real (synthetic) pointer input.
//!
//! `COMPURR_TEST=<name> dragtest [--hover-ms N] FILE...` finds the Loaf window of that test
//! namespace, presses the left button on a small window of its own beside Loaf, carries the shell's
//! data object for FILE... onto Loaf's centre and releases it there. It prints `hover` when the
//! pointer rests on Loaf, then one result line.
//!
//! Safeguards: FILE... must be inside the temp folder; the cursor position is recorded first and
//! restored at the end; every step checks that the cursor is where this program put it and aborts
//! (releasing the button) if not; the button is released on every exit path, a panic included;
//! the whole drag ends within 3 s.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, LPARAM, LRESULT, POINT,
    RECT, S_OK, WPARAM,
};
use windows::Win32::Graphics::Gdi::{GetStockObject, HBRUSH, LTGRAY_BRUSH};
use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DoDragDrop, IDropSource,
    IDropSource_Impl, OleInitialize, OleUninitialize,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK,
    MOUSEINPUT, SendInput, VK_LBUTTON,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos,
    GetSystemMetrics, GetWindowRect, HWND_TOPMOST, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassExW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetCursorPos, SetWindowPos, ShowWindow,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WindowFromPoint,
};
use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, Result, implement, w};

/// The whole drag, from the button press to the release.
const LIMIT: Duration = Duration::from_millis(2_800);
const STEPS: i32 = 20;
const STEP: Duration = Duration::from_millis(12);
/// The cursor may be this far from where it was put (absolute-coordinate rounding).
const SLACK: i32 = 1;

static PRESSED: AtomicBool = AtomicBool::new(false);
static ABORT: AtomicBool = AtomicBool::new(false);
static DEADLINE: OnceLock<Instant> = OnceLock::new();

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32) -> bool {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    };
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) == 1 }
}

fn press() -> bool {
    PRESSED.store(true, Ordering::SeqCst);
    mouse(MOUSEEVENTF_LEFTDOWN, 0, 0)
}

/// Releases the button if this program pressed it and has not released it yet.
fn release() {
    if PRESSED.swap(false, Ordering::SeqCst) {
        mouse(MOUSEEVENTF_LEFTUP, 0, 0);
    }
}

fn abort(why: &str) {
    if !ABORT.swap(true, Ordering::SeqCst) {
        eprintln!("dragtest: abort: {why}");
    }
    release();
}

fn overdue() -> bool {
    DEADLINE.get().is_some_and(|d| Instant::now() > *d)
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

fn near(a: POINT, b: POINT) -> bool {
    (a.x - b.x).abs() <= SLACK && (a.y - b.y).abs() <= SLACK
}

/// Moves the pointer to a screen pixel with one absolute input event.
fn move_to(p: POINT) -> bool {
    unsafe {
        let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (vw, vh) = (
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        );
        let nx = ((f64::from(p.x - vx) + 0.5) * 65_536.0 / f64::from(vw)) as i32;
        let ny = ((f64::from(p.y - vy) + 0.5) * 65_536.0 / f64::from(vh)) as i32;
        mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, nx, ny)
    }
}

/// Restores the cursor and releases the button however `main` ends.
struct Guard {
    original: POINT,
}

impl Drop for Guard {
    fn drop(&mut self) {
        release();
        let _ = unsafe { SetCursorPos(self.original.x, self.original.y) };
    }
}

#[implement(IDropSource)]
struct Source;

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if overdue() {
            abort("took longer than 3 s");
        }
        if ABORT.load(Ordering::SeqCst) || escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Carries the pointer from `from` to `to`, rests there, then releases the button over Loaf.
fn carry(from: POINT, to: POINT, loaf: isize, hover: Duration) {
    std::thread::sleep(Duration::from_millis(60));
    for i in 1..=STEPS {
        if ABORT.load(Ordering::SeqCst) {
            return;
        }
        let p = POINT {
            x: from.x + (to.x - from.x) * i / STEPS,
            y: from.y + (to.y - from.y) * i / STEPS,
        };
        if !move_to(p) {
            return abort("input was blocked");
        }
        std::thread::sleep(STEP);
        if !near(cursor(), p) {
            return abort("the cursor moved");
        }
        if overdue() {
            return abort("took longer than 3 s");
        }
    }
    println!("hover");
    let _ = std::io::stdout().flush();
    let rest = Instant::now();
    while rest.elapsed() < hover {
        std::thread::sleep(Duration::from_millis(20));
        if !near(cursor(), to) {
            return abort("the cursor moved");
        }
        if overdue() {
            return abort("took longer than 3 s");
        }
    }
    if unsafe { WindowFromPoint(to) }.0 as isize != loaf {
        return abort("Loaf is not under the pointer");
    }
    release();
}

fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    let mut pidls: Vec<*const ITEMIDLIST> = Vec::new();
    let result = (|| unsafe {
        for p in paths {
            let mut pidl = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(p.as_path()), None, &mut pidl, 0, None)?;
            pidls.push(pidl);
        }
        SHCreateShellItemArrayFromIDLists(&pidls)?
            .BindToHandler::<_, IDataObject>(None, &BHID_DataObject)
    })();
    for p in pidls {
        unsafe { CoTaskMemFree(Some(p.cast())) };
    }
    result
}

unsafe extern "system" fn source_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// A small window of this program's own under the press point, so the press lands on nothing else.
fn source_window(centre: POINT) -> Option<HWND> {
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).ok()?;
        let class = w!("CompurrDragtestSource");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(source_proc),
            hInstance: module.into(),
            hbrBackground: HBRUSH(GetStockObject(LTGRAY_BRUSH).0),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("dragtest"),
            WS_POPUP,
            centre.x - 24,
            centre.y - 24,
            48,
            48,
            None,
            None,
            Some(module.into()),
            None,
        )
        .ok()?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
        );
        pump();
        Some(hwnd)
    }
}

fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

fn fail(why: &str) -> ! {
    eprintln!("dragtest: {why}");
    std::process::exit(1);
}

fn main() {
    let started = Instant::now();
    let mut args = std::env::args_os().skip(1).peekable();
    let mut hover = Duration::ZERO;
    if args.peek().is_some_and(|a| a == "--hover-ms") {
        args.next();
        let ms: u64 = args
            .next()
            .and_then(|a| a.to_str()?.parse().ok())
            .unwrap_or_else(|| fail("--hover-ms needs a number"));
        hover = Duration::from_millis(ms.min(2_000));
    }
    let temp = std::env::temp_dir().canonicalize().unwrap_or_else(|_| fail("no temp folder"));
    let paths: Vec<PathBuf> = args
        .map(|a| {
            let p =
                PathBuf::from(&a).canonicalize().unwrap_or_else(|_| fail("a file does not exist"));
            if !p.starts_with(&temp) {
                fail("only files inside the temp folder may be dragged");
            }
            // The shell does not parse the `\\?\` form that `canonicalize` returns.
            let s = p.to_string_lossy();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
        })
        .collect();
    if paths.is_empty() {
        fail("usage: dragtest [--hover-ms N] FILE...");
    }
    let name = std::env::var("COMPURR_TEST")
        .ok()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fail("COMPURR_TEST must name the app's test namespace"));

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            fail("the mouse buttons are swapped");
        }
        if OleInitialize(None).is_err() {
            fail("OleInitialize failed");
        }
    }
    let loaf =
        unsafe { FindWindowW(&HSTRING::from(format!("CompurrLoafTest_{name}")), PCWSTR::null()) }
            .ok()
            .filter(|h| unsafe { IsWindowVisible(*h) }.as_bool())
            .unwrap_or_else(|| fail("Loaf is not visible"));
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(loaf, &mut r) };
    let to = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    let left_room = unsafe { to.x - 200 > GetSystemMetrics(SM_XVIRTUALSCREEN) + 24 };
    let from = POINT { x: if left_room { r.left - 120 } else { r.right + 120 }, y: to.y };
    let data = data_object(&paths).unwrap_or_else(|_| fail("no shell data object for the files"));
    let source = source_window(from).unwrap_or_else(|| fail("no source window"));
    if unsafe { WindowFromPoint(from) } != source {
        unsafe {
            let _ = DestroyWindow(source);
        }
        fail("the source window is covered");
    }

    let original = cursor();
    let guard = Guard { original };
    unsafe {
        let _ = SetCursorPos(from.x, from.y);
    }
    pump();
    if !near(cursor(), from) {
        drop(guard);
        fail("the cursor did not go to the start");
    }
    let _ = DEADLINE.set(Instant::now() + LIMIT);
    if !press() {
        abort("input was blocked");
    }
    // OLE reads the button from this thread's key state, which changes only when the thread takes
    // the press out of its queue.
    std::thread::sleep(Duration::from_millis(30));
    pump();
    if unsafe { GetKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
        abort("the button is not down");
    }

    let loaf_id = loaf.0 as isize;
    let mover = std::thread::spawn(move || carry(from, to, loaf_id, hover));
    let mut effect = DROPEFFECT(0);
    let source_object: IDropSource = Source.into();
    let hr = if ABORT.load(Ordering::SeqCst) {
        DRAGDROP_S_CANCEL
    } else {
        unsafe {
            DoDragDrop(
                &data,
                &source_object,
                DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                &mut effect,
            )
        }
    };
    let _ = mover.join();
    drop(guard);
    pump();
    let restored = near(cursor(), original);
    unsafe {
        let _ = DestroyWindow(source);
        OleUninitialize();
    }
    let aborted = ABORT.load(Ordering::SeqCst);
    let dropped = hr == DRAGDROP_S_DROP && effect.0 & DROPEFFECT_COPY.0 != 0;
    println!(
        "dropped={dropped} hr={:#x} effect={} aborted={aborted} cursor_restored={restored} ms={}",
        hr.0,
        effect.0,
        started.elapsed().as_millis()
    );
    std::process::exit(if dropped && !aborted && restored { 0 } else { 2 });
}
