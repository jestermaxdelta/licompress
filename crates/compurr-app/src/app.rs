//! The UI thread: the hidden owner window, the Loaf widget, the tray icon, the job queue, and the
//! glue between Win32 messages and `compurr_mascot::Anim`. One thread; while Loaf sleeps nothing
//! runs: no timer, no polling.
//!
//! All state lives in one thread-local `App`. A handler borrows it only while it changes state.
//! Calls that may talk to another process or move the widget across monitors (the tray icon, a drag
//! move, a placement) are queued as `Fx` and run by `flush` once the borrow has ended, so a message
//! that re-enters the window procedure meanwhile still finds the state free. The menu and the test
//! drop are likewise run outside any borrow. System dialogs and the folder window of a result run
//! in helper processes (`jobs::helper`, `jobs::reveal`), so none of them blocks or re-enters this
//! thread.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use compurr_mascot::{Anim, Hit, Input, Mood, Motion, Schedule};
use windows::Win32::Foundation::{FILETIME, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropTarget, OleInitialize, RegisterDragDrop,
    RevokeDragDrop,
};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
    SYSTEM_POWER_STATUS,
};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessTimes, SetThreadPriority,
    THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VK_LBUTTON,
};
use windows::Win32::UI::Shell::{
    ABM_NEW, ABM_REMOVE, ABN_FULLSCREENAPP, APPBARDATA, QUNS_BUSY, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN, SHAppBarMessage, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowRect, HICON, HWND_NOTOPMOST,
    HWND_TOPMOST, IDC_ARROW, IsWindowVisible, KillTimer, LoadCursorW, MA_NOACTIVATE, MSG,
    PBT_POWERSETTINGCHANGE, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SET_WINDOW_POS_FLAGS, SM_CXDRAG, SM_CYDRAG, SPI_GETCLIENTAREAANIMATION,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCoalescableTimer, SetTimer, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CLOSE,
    WM_COMMAND, WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_POWERBROADCAST, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{BOOL, HSTRING, PCWSTR};

use crate::drop::Payload;
use crate::instance::{self, Collect, Names};
use crate::jobs::{self, Kind, Msg, Next, Report, Session, Worker};
use crate::menu::{self, Pick};
use crate::settings::{self as cfg, Settings};
use crate::shell::{self, Base, Entry};
use crate::strings::{self, Text, Work};
use crate::tray::{self, Look};
use crate::widget::{self, Rect, Widget};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_JOB: u32 = WM_APP + 2;
pub const WM_APP_APPBAR: u32 = WM_APP + 3;
pub const WM_APP_STARTED: u32 = WM_APP + 4;

const TIMER_ANIM: usize = 1;
const TIMER_COLLECT: usize = 2;
const TIMER_LEAVE: usize = 3;
const TIMER_KILL: usize = 4;

/// Tray mode: Loaf leaves this long after the last interaction.
const TRAY_LEAVE_MS: u32 = 10_000;
/// A cancel the worker has not obeyed by then ends its Job Object.
const CANCEL_KILL_MS: u32 = 2_000;

/// Counters the test hook reads (CONTRACTS.md 10, query ids 0 to 3).
#[derive(Default)]
pub struct Stats {
    pub redraws: Cell<u64>,
    pub timer_arms: Cell<u64>,
    pub timer_armed: Cell<bool>,
    pub first_visible_us: Cell<u64>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static OWNER: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static LOAF: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static MSG_TASKBAR: Cell<u32> = const { Cell::new(0) };
    /// 0 unless `COMPURR_TEST` is set.
    static MSG_TEST: Cell<u32> = const { Cell::new(0) };
    static TARGET: RefCell<Option<IDropTarget>> = const { RefCell::new(None) };
    pub static STATS: Stats = Stats::default();
}

/// Runs `f` on the state, or does nothing when the state is absent or already borrowed further up
/// the stack (a re-entered window procedure).
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

pub fn owner() -> HWND {
    OWNER.with(Cell::get)
}

pub fn loaf() -> HWND {
    LOAF.with(Cell::get)
}

pub fn target() -> Option<IDropTarget> {
    TARGET.with(|t| t.borrow().clone())
}

/// Work that must run after the state borrow has ended.
enum Fx {
    Tray(Box<windows::Win32::UI::Shell::NOTIFYICONDATAW>),
    DestroyIcon(HICON),
    /// Moves the widget (a drag step); its size stays.
    Move(i32, i32),
    /// Moves and resizes the widget, then draws it.
    Place(i32, i32, i32),
    ReleaseCapture,
    /// Asks `SHQueryUserNotificationState` before Loaf is shown or woken.
    WakeCheck,
}

/// Runs queued effects until none are left.
pub fn flush() {
    loop {
        let fx = with(|a| std::mem::take(&mut a.fx)).unwrap_or_default();
        if fx.is_empty() {
            return;
        }
        for f in fx {
            run_fx(f);
        }
    }
}

fn set_pos(hwnd: HWND, after: Option<HWND>, x: i32, y: i32, n: i32, flags: SET_WINDOW_POS_FLAGS) {
    unsafe {
        let _ = SetWindowPos(hwnd, after, x, y, n, n, flags | SWP_NOACTIVATE);
    }
}

fn appbar(owner: HWND, msg: u32, callback: u32) {
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: owner,
        uCallbackMessage: callback,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(msg, &mut abd);
    }
}

fn run_fx(f: Fx) {
    match f {
        Fx::Tray(nid) => {
            tray::modify(&nid);
        }
        Fx::DestroyIcon(icon) => tray::destroy_icon(icon),
        Fx::Move(x, y) => set_pos(loaf(), None, x, y, 0, SWP_NOSIZE | SWP_NOZORDER),
        Fx::Place(x, y, n) => {
            set_pos(loaf(), None, x, y, n, SWP_NOZORDER);
            with(|a| a.redraw());
        }
        Fx::ReleaseCapture => unsafe {
            let _ = ReleaseCapture();
        },
        Fx::WakeCheck => {
            let busy = busy_now();
            with(|a| {
                a.busy = busy;
                a.refresh_visibility();
            });
        }
    }
}

/// Presentation mode, or a full-screen app in front on Loaf's monitor
/// (`SHQueryUserNotificationState`, which does not say which monitor).
fn busy_now() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(QUNS_PRESENTATION_MODE) => true,
        Ok(QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN) => foreground_on_loaf_monitor(),
        _ => false,
    }
}

fn motion_for(setting: u32) -> Motion {
    match setting {
        1 => Motion::Full,
        2 => Motion::Minimal,
        _ if client_area_animation() => Motion::Full,
        _ => Motion::Reduced,
    }
}

fn client_area_animation() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on.as_bool()
}

/// Whether a job runs with `--eco` (CONTRACTS.md 10, "Power"): `quiet` is the `Quiet` setting,
/// 1 always, 2 never, otherwise on battery (`ACLineStatus` 0) and while Windows energy saver is
/// on (`SystemStatusFlag` 1).
fn eco_mode(quiet: u32, power: &SYSTEM_POWER_STATUS) -> bool {
    match quiet {
        1 => true,
        2 => false,
        _ => power.ACLineStatus == 0 || power.SystemStatusFlag == 1,
    }
}

/// The power state now; "unknown" (which is not eco) when Windows cannot say.
fn power_status() -> SYSTEM_POWER_STATUS {
    let mut s = SYSTEM_POWER_STATUS { ACLineStatus: 255, ..Default::default() };
    let _ = unsafe { GetSystemPowerStatus(&mut s) };
    s
}

fn filetime(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

/// Microseconds from process creation to now.
fn micros_since_creation() -> u64 {
    unsafe {
        let (mut c, mut e, mut k, mut u) = Default::default();
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).is_err() {
            return 0;
        }
        filetime(GetSystemTimePreciseAsFileTime()).saturating_sub(filetime(c)) / 10
    }
}

fn xy(v: isize) -> (i32, i32) {
    ((v & 0xFFFF) as i16 as i32, ((v >> 16) & 0xFFFF) as i16 as i32)
}

struct Press {
    /// Pointer minus the window's top-left, in screen pixels.
    offset: (i32, i32),
    start: (i32, i32),
    moving: bool,
    captured: bool,
    hit: Hit,
}

struct Running {
    session: Session,
    worker: Option<Worker>,
    paused: bool,
    /// The Job Object was ended after an ignored cancel.
    terminated: bool,
}

pub struct App {
    test: bool,
    owner: HWND,
    widget: Widget,
    anim: Anim,
    start: Instant,
    settings: Settings,
    /// Shell entries in a test namespace: remembered for the menu ticks, never written.
    sim: [bool; 4],
    tray_icon: HICON,
    tray_look: Option<Look>,
    /// Side of the tray icon in pixels (the small icon size at the taskbar's DPI).
    tray_px: u32,
    tray_tip: String,
    /// Tray mode: Loaf is up after a tray click until 10 s after the last interaction.
    tray_temp: bool,
    /// `ABN_FULLSCREENAPP`: a full-screen window is open on Loaf's monitor.
    fullscreen: bool,
    /// `busy_now()` as asked when Loaf was last shown or woken.
    busy: bool,
    locked: bool,
    display_off: bool,
    suspended: bool,
    press: Option<Press>,
    tracking: bool,
    hover: Option<DROPEFFECT>,
    queue: VecDeque<(Vec<PathBuf>, usize)>,
    running: Option<Running>,
    /// The `--pick` or `--note` process on screen, at most one at a time.
    helper: Option<jobs::Job>,
    /// The last `--reveal` process (it ends by itself once the folder window is open).
    reveal: Option<jobs::Job>,
    /// Test hook counters 12 and 13: workers started for the current or last job, and the flags
    /// of the last report.
    workers_started: u32,
    report_flags: u32,
    next_id: u32,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    collect: Collect,
    report: Option<Report>,
    start_paths: Vec<PathBuf>,
    fx: Vec<Fx>,
}

impl App {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn motion(&self) -> Motion {
        motion_for(self.settings.get(cfg::MOTION))
    }

    fn eco(&self) -> bool {
        eco_mode(self.settings.get(cfg::QUIET), &power_status())
    }

    /// Feeds one input to Loaf and applies the schedule it returns.
    fn feed(&mut self, input: Input) {
        let now = self.now();
        let s = self.anim.input(input, now);
        if s.redraw {
            self.redraw();
        }
        self.arm(s);
        self.sync_tray_icon();
    }

    fn set_timer(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.owner), id, ms, None);
        }
    }

    fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.owner), id);
        }
    }

    /// Exactly one coalescable timer, armed from the schedule or killed when it says None.
    fn arm(&mut self, s: Schedule) {
        STATS.with(|st| unsafe {
            match s.next_tick_ms {
                Some(ms) => {
                    SetCoalescableTimer(
                        Some(self.owner),
                        TIMER_ANIM,
                        ms.max(1),
                        None,
                        s.tolerance_ms,
                    );
                    st.timer_arms.set(st.timer_arms.get() + 1);
                    st.timer_armed.set(true);
                }
                None if st.timer_armed.get() => {
                    self.kill_timer(TIMER_ANIM);
                    st.timer_armed.set(false);
                }
                None => {}
            }
        });
    }

    fn redraw(&mut self) {
        if !self.widget.visible || self.suspended {
            return;
        }
        let pose = self.anim.pose(self.now());
        if self.widget.present(&pose) {
            STATS.with(|st| {
                st.redraws.set(st.redraws.get() + 1);
                if st.first_visible_us.get() == 0 {
                    st.first_visible_us.set(micros_since_creation().max(1));
                }
            });
        }
    }

    /// True when the state changed (and Loaf was told, which redraws it on a wake).
    fn update_suspend(&mut self) -> bool {
        let s = !self.widget.visible || self.locked || self.display_off;
        if s != self.suspended {
            self.suspended = s;
            self.feed(Input::Suspend(s));
            return true;
        }
        false
    }

    fn want_visible(&self) -> bool {
        (self.settings.on(cfg::PINNED) || self.tray_temp) && !self.fullscreen && !self.busy
    }

    fn refresh_visibility(&mut self) {
        let want = self.want_visible();
        if want && !self.widget.visible {
            self.widget.visible = true;
            // `Suspend(false)` already draws; only a first show needs its own frame.
            if !self.update_suspend() {
                self.redraw();
            }
            unsafe {
                let _ = ShowWindow(self.widget.hwnd, SW_SHOWNOACTIVATE);
            }
            self.apply_topmost();
        } else if !want && self.widget.visible {
            self.widget.visible = false;
            unsafe {
                let _ = ShowWindow(self.widget.hwnd, SW_HIDE);
            }
            self.update_suspend();
        }
    }

    fn apply_topmost(&self) {
        let after = if self.settings.on(cfg::TOPMOST) { HWND_TOPMOST } else { HWND_NOTOPMOST };
        set_pos(self.widget.hwnd, Some(after), 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    }

    // Tray icon and tooltip.

    fn tray_data(&self) -> windows::Win32::UI::Shell::NOTIFYICONDATAW {
        tray::data(self.owner, WM_APP_TRAY, self.tray_icon, &self.tray_tip)
    }

    fn sync_tray_icon(&mut self) {
        let (state, progress) = self.anim.tray();
        let look = Look::new(state, progress);
        if self.tray_look == Some(look) {
            return;
        }
        let old = self.tray_icon;
        self.tray_icon = tray::make_icon(look, self.tray_px);
        self.tray_look = Some(look);
        self.fx.push(Fx::Tray(Box::new(self.tray_data())));
        self.fx.push(Fx::DestroyIcon(old));
    }

    /// Draws the tray icon again when the size it should have changed (the taskbar's DPI did).
    fn tray_size(&mut self, px: u32) {
        if px != self.tray_px {
            self.tray_px = px;
            self.tray_look = None;
            self.sync_tray_icon();
        }
    }

    fn set_tip(&mut self, tip: String) {
        if tip != self.tray_tip {
            self.tray_tip = tip;
            self.fx.push(Fx::Tray(Box::new(self.tray_data())));
        }
    }

    // Placement.

    /// Places the widget from the stored monitor, corner and offset at the current size.
    fn place_from_settings(&mut self) {
        let Some(mon) = widget::monitor_named(&self.settings.pos_monitor) else {
            return;
        };
        let n = compurr_mascot::canvas_px(self.settings.get(cfg::SIZE), mon.dpi) as i32;
        let (x, y) = widget::restore(
            mon.work,
            self.settings.get(cfg::POS_CORNER),
            self.settings.get(cfg::POS_DX),
            self.settings.get(cfg::POS_DY),
            mon.dpi,
            n,
        );
        self.move_to(x, y, n, mon.dpi);
        self.feed(Input::Edge(widget::edge(mon.work, x, y, n)));
    }

    fn move_to(&mut self, x: i32, y: i32, n: i32, dpi: u32) {
        let w = &mut self.widget;
        w.x = x;
        w.y = y;
        w.n = n;
        w.dpi = dpi;
        self.fx.push(Fx::Place(x, y, n));
    }

    /// Tray mode: Loaf comes up in the work-area corner nearest the tray icon.
    fn place_near_tray(&mut self, icon: Option<Rect>) {
        let (cx, cy) = match icon {
            Some(r) => ((r.left + r.right) / 2, (r.top + r.bottom) / 2),
            None => match widget::primary_monitor() {
                Some(m) => (m.work.right, m.work.bottom),
                None => return,
            },
        };
        let Some(mon) = widget::monitor_at(cx, cy) else {
            return;
        };
        let n = compurr_mascot::canvas_px(self.settings.get(cfg::SIZE), mon.dpi) as i32;
        let (corner, _, _) = widget::remember(mon.work, cx - n / 2, cy - n / 2, n, mon.dpi);
        let (x, y) = widget::restore(mon.work, corner, 12, 12, mon.dpi, n);
        self.move_to(x, y, n, mon.dpi);
    }

    /// Restarts the tray-mode leave timer after an interaction.
    fn touch(&mut self) {
        if self.tray_temp {
            self.set_timer(TIMER_LEAVE, TRAY_LEAVE_MS);
        }
    }

    /// A tray click or a plain second start. `busy`: `SHQueryUserNotificationState`, asked just before.
    fn show_loaf(&mut self, icon: Option<Rect>, busy: bool) {
        self.busy = busy;
        if !self.settings.on(cfg::PINNED) {
            if !self.tray_temp || !self.widget.visible {
                self.place_near_tray(icon);
            }
            self.tray_temp = true;
            self.touch();
        }
        self.refresh_visibility();
        self.apply_topmost();
    }

    // Pointer on the widget.

    fn feed_pointer(&mut self, sx: i32, sy: i32) {
        let (fx, fy) = self.widget.fraction(sx - self.widget.x, sy - self.widget.y);
        self.feed(Input::PointerMove { x: fx, y: fy });
    }

    fn button_down(&mut self, sx: i32, sy: i32) {
        self.touch();
        let (fx, fy) = self.widget.fraction(sx - self.widget.x, sy - self.widget.y);
        let hit = compurr_mascot::hit(&self.anim.pose(self.now()), fx, fy);
        // Real input holds the button down; a posted test message does not, and must not capture.
        let captured = unsafe { GetKeyState(i32::from(VK_LBUTTON.0)) } < 0;
        if captured {
            unsafe { SetCapture(self.widget.hwnd) };
        }
        self.press = Some(Press {
            offset: (sx - self.widget.x, sy - self.widget.y),
            start: (sx, sy),
            moving: false,
            captured,
            hit,
        });
    }

    fn pointer_move(&mut self, sx: i32, sy: i32) {
        if !self.tracking {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.widget.hwnd,
                dwHoverTime: 0,
            };
            self.tracking = unsafe { TrackMouseEvent(&mut t) }.is_ok();
        }
        let Some(p) = self.press.as_mut() else {
            self.touch();
            self.feed_pointer(sx, sy);
            return;
        };
        let mut started = false;
        if !p.moving {
            let (tx, ty) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
            if (sx - p.start.0).abs() > tx || (sy - p.start.1).abs() > ty {
                p.moving = true;
                started = true;
            }
        }
        if p.moving {
            let (x, y) = (sx - p.offset.0, sy - p.offset.1);
            self.widget.x = x;
            self.widget.y = y;
            self.fx.push(Fx::Move(x, y));
        }
        if started {
            self.feed(Input::DragStart);
        }
    }

    /// True when the pill of a result was clicked (the caller opens the result).
    fn button_up(&mut self) -> bool {
        let Some(p) = self.press.take() else {
            return false;
        };
        if p.captured {
            self.fx.push(Fx::ReleaseCapture);
        }
        self.touch();
        if p.moving {
            self.feed(Input::DragEnd);
            self.settle();
            false
        } else if p.hit == Hit::Pill && self.report.is_some() {
            self.feed(Input::Acknowledge);
            true
        } else {
            self.feed(Input::Click);
            false
        }
    }

    /// The end of a drag: snap, remember the place, tell Loaf about an edge.
    fn settle(&mut self) {
        let n = self.widget.n;
        let Some(mon) = widget::monitor_at(self.widget.x + n / 2, self.widget.y + n / 2) else {
            return;
        };
        let (x, y, side) = widget::snap(mon.work, self.widget.x, self.widget.y, n, mon.dpi);
        self.widget.x = x;
        self.widget.y = y;
        self.fx.push(Fx::Move(x, y));
        if self.settings.on(cfg::PINNED) {
            let (corner, dx, dy) = widget::remember(mon.work, x, y, n, mon.dpi);
            self.settings.set_text(cfg::POS_MONITOR, &mon.name);
            self.settings.set(cfg::POS_CORNER, corner);
            self.settings.set(cfg::POS_DX, dx);
            self.settings.set(cfg::POS_DY, dy);
        }
        self.feed(Input::Edge(side));
    }

    fn capture_lost(&mut self) {
        if self.press.as_ref().is_some_and(|p| p.captured) {
            let moving = self.press.take().is_some_and(|p| p.moving);
            if moving {
                self.feed(Input::DragEnd);
                self.settle();
            }
        }
    }

    fn pointer_leave(&mut self) {
        self.tracking = false;
        if self.press.is_none() {
            self.feed(Input::PointerLeave);
        }
    }

    /// The `WM_DPICHANGED` handler (also run by the test hook). Returns the new canvas side.
    fn dpi_changed(&mut self, dpi: u32, suggested: Rect) -> i32 {
        let old = self.widget.dpi;
        let n = compurr_mascot::canvas_px(self.settings.get(cfg::SIZE), dpi) as i32;
        let w = &mut self.widget;
        w.dpi = dpi;
        w.n = n;
        w.x = suggested.left;
        w.y = suggested.top;
        if let Some(p) = self.press.as_mut() {
            p.offset = widget::scale_offset(p.offset, old, dpi);
        }
        set_pos(self.widget.hwnd, None, suggested.left, suggested.top, n, SWP_NOZORDER);
        self.redraw();
        n
    }

    // Drops.

    fn drag_enter(&mut self, payload: &Payload, sx: i32, sy: i32) -> DROPEFFECT {
        self.touch();
        let (input, effect) = match payload {
            Payload::Files(paths, _) => (
                Input::DropHover {
                    accept: true,
                    count: paths.len() as u32,
                    unpack: Kind::of(paths) == Kind::Extract,
                },
                DROPEFFECT_COPY,
            ),
            // Let a virtual-file drop land, so Loaf can say why it cannot take it.
            Payload::Virtual | Payload::Nothing => (
                Input::DropHover { accept: false, count: 0, unpack: false },
                if matches!(payload, Payload::Virtual) { DROPEFFECT_COPY } else { DROPEFFECT_NONE },
            ),
        };
        self.hover = Some(effect);
        self.feed(input);
        self.feed_pointer(sx, sy);
        effect
    }

    fn drag_over(&mut self, sx: i32, sy: i32) -> DROPEFFECT {
        self.feed_pointer(sx, sy);
        self.hover.unwrap_or(DROPEFFECT_NONE)
    }

    fn drag_leave(&mut self) {
        self.hover = None;
        self.touch();
        self.feed(Input::DropLeave);
    }

    fn drop(&mut self, payload: Payload) -> DROPEFFECT {
        self.hover = None;
        self.touch();
        match payload {
            Payload::Files(paths, skipped) => {
                self.feed(Input::Dropped);
                self.enqueue(paths, skipped);
                DROPEFFECT_COPY
            }
            Payload::Virtual => {
                self.feed(Input::DropLeave);
                self.fail_now(strings::virtual_drop());
                DROPEFFECT_COPY
            }
            Payload::Nothing => {
                self.feed(Input::DropLeave);
                DROPEFFECT_NONE
            }
        }
    }

    /// A failure that needs no worker (a virtual-file drop).
    fn fail_now(&mut self, text: Text) {
        self.set_tip(strings::tip(&text));
        self.report = Some(Report {
            inputs: vec![Input::JobFailed],
            text: Some(text),
            failed: true,
            ..Report::default()
        });
        self.report_flags = 1;
        self.feed(Input::JobFailed);
    }

    // Jobs.

    fn collect_paths(&mut self, paths: Vec<PathBuf>) {
        let due = self.collect.add(self.now(), paths);
        self.set_timer(TIMER_COLLECT, due.max(1) as u32);
    }

    fn collect_due(&mut self) {
        match self.collect.due_in(self.now()) {
            Some(ms) if ms > 0 => self.set_timer(TIMER_COLLECT, ms as u32),
            _ => {
                self.kill_timer(TIMER_COLLECT);
                let paths = self.collect.take();
                self.enqueue(paths, 0);
            }
        }
    }

    fn enqueue(&mut self, paths: Vec<PathBuf>, skipped: usize) {
        if paths.is_empty() {
            return;
        }
        self.queue.push_back((paths, skipped));
        if self.running.is_none() {
            self.start_next();
        } else {
            self.feed(Input::Queue(self.queue.len().min(255) as u8));
        }
    }

    fn start_next(&mut self) {
        let Some((paths, skipped)) = self.queue.pop_front() else {
            return;
        };
        compurr_core::clean_stale_parts();
        self.fx.push(Fx::WakeCheck);
        self.workers_started = 0;
        let mut session = Session::new(Kind::of(&paths), paths);
        session.skipped = skipped;
        let extracting = session.kind == Kind::Extract;
        self.running = Some(Running { session, worker: None, paused: false, terminated: false });
        self.feed(Input::Queue(self.queue.len().min(255) as u8));
        self.feed(Input::JobProgress { fraction: None, verifying: false });
        let work = if extracting { Work::Extracting } else { Work::Compressing };
        self.set_tip(strings::tip_working(work, 0));
        self.spawn();
    }

    /// Wakes the UI thread for the messages a reader thread sent.
    fn waker(&self) -> impl Fn() + Send + 'static {
        let owner = self.owner.0 as isize;
        move || unsafe {
            let _ = PostMessageW(Some(HWND(owner as *mut _)), WM_APP_JOB, WPARAM(0), LPARAM(0));
        }
    }

    /// Opens a system dialog in a helper process, unless one is already open.
    fn open_helper(&mut self, args: &[&str], input: Vec<u8>) {
        if self.helper.is_none() {
            self.helper = jobs::helper(args, input, self.tx.clone(), self.waker()).ok();
        }
    }

    fn spawn(&mut self) {
        let id = self.next_id;
        self.next_id += 1;
        let options = jobs::Options {
            light: self.settings.get(cfg::PROFILE) == 0,
            budget_mib: self.settings.get(cfg::BUDGET),
            eco: self.eco(),
            safe: false,
        };
        let wake = self.waker();
        let Some(r) = self.running.as_mut() else {
            return;
        };
        let options = jobs::Options { safe: r.session.safe, ..options };
        match Worker::spawn(id, r.session.worker_inputs(), &options, self.tx.clone(), wake) {
            Ok(w) => {
                r.worker = Some(w);
                self.workers_started += 1;
            }
            // Treated like a worker that died at once: the exit table decides what is next.
            Err(_) => self.exited(None),
        }
    }

    fn job_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            let current = self.running.as_ref().and_then(|r| r.worker.as_ref()).map(|w| w.id);
            match msg {
                Msg::Ready(id) if Some(id) == current => {
                    if let Some(w) = self.running.as_mut().and_then(|r| r.worker.as_mut()) {
                        w.set_ready();
                    }
                }
                Msg::Event(id, event) if Some(id) == current => {
                    let Some(r) = self.running.as_mut() else {
                        continue;
                    };
                    let prev_tip =
                        r.session.progress.map(|(work, f)| (work, (f * 100.0).floor() as u32));
                    let input = r.session.on_event(&event);
                    let next_tip =
                        r.session.progress.map(|(work, f)| (work, (f * 100.0).floor() as u32));
                    if let Some(input) = input {
                        self.feed(input);
                    }
                    if next_tip != prev_tip
                        && let Some((work, pct)) = next_tip
                    {
                        self.set_tip(strings::tip_working(work, pct));
                    }
                }
                Msg::Exit(id, code) if Some(id) == current => self.exited(code),
                Msg::Helper(paths) => {
                    self.helper = None;
                    self.enqueue(paths, 0);
                }
                _ => {}
            }
        }
    }

    fn exited(&mut self, code: Option<i32>) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        // Closing the Job Object ends anything the worker left behind.
        r.worker = None;
        let (next, clean) = r.session.on_exit(code);
        if clean || r.terminated {
            compurr_core::clean_stale_parts();
        }
        r.terminated = false;
        let paused = r.paused;
        self.kill_timer(TIMER_KILL);
        match next {
            Next::Restart => {
                self.spawn();
                // The new worker keeps the user's pause (Loaf still shows it).
                if paused && let Some(w) = self.running.as_mut().and_then(|r| r.worker.as_mut()) {
                    w.command(b'p');
                }
            }
            Next::Finished => self.finish(),
        }
    }

    fn finish(&mut self) {
        let Some(r) = self.running.take() else {
            return;
        };
        let report = r.session.report();
        self.report_flags = report.flags();
        for &input in &report.inputs {
            self.feed(input);
        }
        if report.archived && !self.settings.on(cfg::ASSOC_DONE) {
            // The one shell entry written without a tick (CONTRACTS.md 11.2), never in a test.
            self.set_shell(Entry::Assoc, Some(true));
        }
        self.set_tip(match &report.text {
            Some(t) => strings::tip(t),
            None => strings::tip_idle(),
        });
        self.report = report.text.is_some().then_some(report);
        self.start_next();
    }

    fn pause_resume(&mut self) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        r.paused = !r.paused;
        let paused = r.paused;
        if let Some(w) = r.worker.as_mut() {
            w.command(if paused { b'p' } else { b'r' });
        }
        self.feed(Input::JobPaused(paused));
    }

    fn cancel(&mut self) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        r.session.cancelled = true;
        if let Some(w) = r.worker.as_mut() {
            w.command(b'c');
        }
        self.set_timer(TIMER_KILL, CANCEL_KILL_MS);
    }

    fn cancel_overdue(&mut self) {
        self.kill_timer(TIMER_KILL);
        if let Some(r) = self.running.as_mut()
            && r.session.cancelled
            && let Some(w) = r.worker.as_ref()
        {
            w.terminate();
            r.terminated = true;
        }
    }

    // Menu.

    /// Sets (`Some`) or toggles (`None`) one shell entry.
    fn set_shell(&mut self, e: Entry, on: Option<bool>) {
        if self.test {
            let slot = &mut self.sim[e as usize];
            *slot = on.unwrap_or(!*slot);
        } else {
            let base = Base::real();
            let on = on.unwrap_or_else(|| !shell::present(&base, e));
            let exe = shell::exe();
            shell::set(&base, e, on, &exe);
            self.settings.set_text(cfg::EXE_PATH, &exe);
        }
        if e == Entry::Assoc {
            self.settings.set(cfg::ASSOC_DONE, 1);
        }
    }

    /// Which shell entries exist, indexed by `Entry` (remembered ones in a test namespace).
    fn shell_entries(&self) -> [bool; 4] {
        if self.test {
            return self.sim;
        }
        let base = Base::real();
        shell::ENTRIES.map(|e| shell::present(&base, e))
    }

    fn menu_model(&self) -> menu::Model {
        let s = &self.settings;
        let shell = self.shell_entries();
        menu::Model {
            result: self.report.as_ref().and_then(|r| r.text.as_ref()).map(strings::line),
            job: self.running.is_some(),
            paused: self.running.as_ref().is_some_and(|r| r.paused),
            pinned: s.on(cfg::PINNED),
            topmost: s.on(cfg::TOPMOST),
            light: s.get(cfg::PROFILE) == 0,
            budget_mib: s.get(cfg::BUDGET),
            size_dip: s.get(cfg::SIZE),
            quiet: s.get(cfg::QUIET),
            motion: s.get(cfg::MOTION),
            autostart: shell[Entry::Autostart as usize],
            sendto: shell[Entry::SendTo as usize],
            verb: shell[Entry::Verb as usize],
            assoc: shell[Entry::Assoc as usize],
        }
    }

    /// A menu command that only changes state.
    fn setting(&mut self, id: u16) {
        let pick = |base: u16| usize::from(id.wrapping_sub(base));
        match id {
            menu::PAUSE => self.pause_resume(),
            menu::CANCEL => self.cancel(),
            menu::PINNED => {
                let on = !self.settings.on(cfg::PINNED);
                self.settings.set(cfg::PINNED, u32::from(on));
                self.tray_temp = false;
                if on {
                    self.place_from_settings();
                }
                self.refresh_visibility();
            }
            menu::TOPMOST => {
                let on = !self.settings.on(cfg::TOPMOST);
                self.settings.set(cfg::TOPMOST, u32::from(on));
                self.apply_topmost();
            }
            menu::BALANCED => self.settings.set(cfg::PROFILE, 1),
            menu::LIGHT => self.settings.set(cfg::PROFILE, 0),
            _ if (menu::MEMORY..menu::MEMORY + menu::MEMORY_MIB.len() as u16).contains(&id) => {
                self.settings.set(cfg::BUDGET, menu::MEMORY_MIB[pick(menu::MEMORY)]);
            }
            _ if (menu::SIZE..menu::SIZE + 3).contains(&id) => {
                self.settings.set(cfg::SIZE, menu::SIZE_DIP[pick(menu::SIZE)]);
                if self.settings.on(cfg::PINNED) {
                    self.place_from_settings();
                } else {
                    self.place_near_tray(None);
                }
            }
            _ if (menu::QUIET..menu::QUIET + 3).contains(&id) => {
                self.settings.set(cfg::QUIET, pick(menu::QUIET) as u32);
            }
            _ if (menu::MOTION..menu::MOTION + 3).contains(&id) => {
                self.settings.set(cfg::MOTION, pick(menu::MOTION) as u32);
                let m = self.motion();
                self.anim.set_motion(m);
            }
            menu::AUTOSTART | menu::SENDTO | menu::VERB | menu::ASSOC => {
                let entries = [Entry::Autostart, Entry::SendTo, Entry::Verb, Entry::Assoc];
                self.set_shell(entries[pick(menu::AUTOSTART)], None);
            }
            _ => {}
        }
    }

    /// Query `id` of the test hook (CONTRACTS.md 10).
    fn query(&self, id: isize) -> isize {
        match id {
            4 => {
                let mood = self.anim.pose(self.now()).mood;
                Mood::ALL.iter().position(|&m| m == mood).map_or(-1, |i| i as isize)
            }
            5 => self.widget.n as isize,
            6 => isize::from(self.suspended),
            7 => (self.queue.len() + usize::from(self.running.is_some())) as isize,
            12 => self.workers_started as isize,
            13 => self.report_flags as isize,
            14 => {
                self.running.as_ref().and_then(|r| r.worker.as_ref()).map_or(0, |w| w.pid as isize)
            }
            15 => self.tray_px as isize,
            _ => -1,
        }
    }
}

// Entry points used by the drop target (drop.rs).

pub fn drag_enter(payload: Payload, sx: i32, sy: i32) -> DROPEFFECT {
    let e = with(|a| a.drag_enter(&payload, sx, sy)).unwrap_or(DROPEFFECT_NONE);
    flush();
    e
}

pub fn drag_over(sx: i32, sy: i32) -> DROPEFFECT {
    let e = with(|a| a.drag_over(sx, sy)).unwrap_or(DROPEFFECT_NONE);
    flush();
    e
}

pub fn drag_leave() {
    with(|a| a.drag_leave());
    flush();
}

pub fn drop(payload: Payload) -> DROPEFFECT {
    let e = with(|a| a.drop(payload)).unwrap_or(DROPEFFECT_NONE);
    flush();
    e
}

// Entry points used by the test hook (testhook.rs).

pub fn query(id: isize) -> isize {
    STATS.with(|st| match id {
        0 => st.redraws.get() as isize,
        1 => st.timer_arms.get() as isize,
        2 => isize::from(st.timer_armed.get()),
        3 => st.first_visible_us.get() as isize,
        8 => isize::from(unsafe { IsWindowVisible(loaf()) }.as_bool()),
        9 | 10 => {
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(loaf(), &mut r) };
            (if id == 9 { r.left } else { r.top }) as isize
        }
        11 => isize::from(tray::present(owner())),
        _ => with(|a| a.query(id)).unwrap_or(-1),
    })
}

pub fn hook_dpi(dpi: u32) -> isize {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(loaf(), &mut r) };
    let n = with(|a| {
        // The hook stands for a change of every monitor's DPI, the taskbar's included.
        a.tray_size(tray::icon_px(dpi));
        a.dpi_changed(dpi, r.into())
    })
    .unwrap_or(-1);
    flush();
    n as isize
}

pub fn taskbar_created() {
    // A new taskbar may come with a new DPI (a sign-in, a changed primary monitor).
    with(|a| a.tray_size(tray::icon_size()));
    flush();
    if let Some(nid) = with(|a| a.tray_data()) {
        tray::add(&nid);
    }
}

/// The foreground window (the full-screen app that just opened) is on Loaf's monitor.
fn foreground_on_loaf_monitor() -> bool {
    unsafe {
        MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST)
            == MonitorFromWindow(loaf(), MONITOR_DEFAULTTONEAREST)
    }
}

/// The `ABN_FULLSCREENAPP` handler. The test hook passes `same_monitor` = true: it stands for a
/// full-screen app on Loaf's monitor whatever window has the focus.
pub fn fullscreen(opened: bool, same_monitor: bool) {
    // Loaf is about to be shown again, one of the moments `SHQueryUserNotificationState` is asked.
    let busy = (!opened).then(busy_now);
    with(|a| {
        if let Some(busy) = busy {
            a.fullscreen = false;
            a.busy = busy;
        } else if same_monitor {
            a.fullscreen = true;
        }
        a.refresh_visibility();
    });
    flush();
}

/// Centre of the canvas in screen pixels.
pub fn loaf_centre() -> (i32, i32) {
    with(|a| (a.widget.x + a.widget.n / 2, a.widget.y + a.widget.n / 2)).unwrap_or_default()
}

// Commands that run outside the state borrow.

fn show_menu(x: i32, y: i32) {
    let Some(model) = with(|a| a.menu_model()) else {
        return;
    };
    let cmd = menu::show(owner(), x, y, &model);
    command(cmd);
}

fn command(id: u16) {
    match id {
        0 => {}
        menu::RESULT => open_result(true),
        menu::COMPRESS_FILES => pick(Pick::Files),
        menu::COMPRESS_FOLDER => pick(Pick::Folder),
        menu::EXTRACT => pick(Pick::Archives),
        menu::ABOUT => {
            with(|a| a.open_helper(&["--note"], menu::note_input(&strings::about(), "")));
        }
        menu::REMOVE => {
            crate::unregister();
            unsafe {
                let _ = DestroyWindow(owner());
            }
        }
        menu::EXIT => unsafe {
            let _ = DestroyWindow(owner());
        },
        _ => {
            with(|a| a.setting(id));
        }
    }
    flush();
}

/// The picker's paths arrive later as `Msg::Helper` and are queued like a drop.
fn pick(what: Pick) {
    with(|a| a.open_helper(&["--pick", what.arg()], Vec::new()));
}

/// The last result: a dialog when there is something to explain, else the folder with the result
/// selected. `from_menu` also acknowledges it (the pill click already did).
fn open_result(from_menu: bool) {
    let Some(Some(report)) = with(|a| a.report.clone()) else {
        return;
    };
    if from_menu {
        with(|a| a.feed(Input::Acknowledge));
        flush();
    }
    if report.failed || report.warning_count > 0 || report.safe_note {
        let main = report.text.as_ref().map(Text::full).unwrap_or_default();
        let mut lines = report.warning_lines();
        if report.safe_note {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(
                if report.warning_count == 0 {
                    strings::SAFE_NOTE
                } else {
                    "Safe mode checked the archive. Review the warnings above."
                }
                .into(),
            );
        }
        with(|a| a.open_helper(&["--note"], menu::note_input(&main, &lines.join("\n"))));
    } else if let Some(path) = report.open {
        with(|a| a.reveal = jobs::reveal(&path).ok());
    }
}

fn reveal_loaf() {
    let icon = tray::rect(owner());
    let busy = busy_now();
    with(|a| a.show_loaf(icon, busy));
}

fn tray_message(event: u32, x: i32, y: i32) {
    match event {
        WM_CONTEXTMENU => show_menu(x, y),
        e if e == windows::Win32::UI::Shell::NIN_SELECT || e == tray::NIN_KEYSELECT => {
            reveal_loaf();
        }
        _ => {}
    }
}

fn copydata(lp: LPARAM) -> LRESULT {
    if lp.0 == 0 {
        return LRESULT(0);
    }
    let cds = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
    let bytes = if cds.lpData.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) }
    };
    match cds.dwData {
        instance::FORWARD => {
            let paths = instance::decode_bytes(bytes);
            if paths.is_empty() {
                reveal_loaf();
            } else {
                with(|a| a.collect_paths(paths));
            }
            LRESULT(1)
        }
        instance::TEST_DROP if MSG_TEST.with(Cell::get) != 0 => {
            LRESULT(crate::testhook::drop(instance::decode_bytes(bytes)))
        }
        _ => LRESULT(0),
    }
}

fn timer(id: usize) {
    match id {
        TIMER_ANIM => {
            with(|a| a.feed(Input::Tick));
        }
        TIMER_COLLECT => {
            with(|a| a.collect_due());
        }
        TIMER_LEAVE => {
            with(|a| {
                a.kill_timer(TIMER_LEAVE);
                if a.press.is_none() && a.hover.is_none() {
                    a.tray_temp = false;
                    a.refresh_visibility();
                }
            });
        }
        TIMER_KILL => {
            with(|a| a.cancel_overdue());
        }
        _ => {}
    }
}

fn power(wp: WPARAM, lp: LPARAM) {
    if wp.0 as u32 != PBT_POWERSETTINGCHANGE || lp.0 == 0 {
        return;
    }
    let setting = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
    if setting.PowerSetting != GUID_CONSOLE_DISPLAY_STATE || setting.DataLength < 4 {
        return;
    }
    let state = unsafe { std::ptr::read_unaligned(setting.Data.as_ptr().cast::<u32>()) };
    with(|a| {
        a.display_off = state == 0;
        a.update_suspend();
    });
}

fn shutdown() {
    let owner = owner();
    tray::delete(owner);
    appbar(owner, ABM_REMOVE, 0);
    unsafe {
        let _ = WTSUnRegisterSessionNotification(owner);
    }
    with(|a| {
        // Dropping the worker closes its Job Object, which ends it.
        a.running = None;
        tray::destroy_icon(a.tray_icon);
        a.tray_icon = HICON::default();
    });
    unsafe { PostQuitMessage(0) };
}

unsafe extern "system" fn owner_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = owner_message(msg, wp, lp);
    flush();
    r.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn owner_message(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_APP_TRAY => {
            let (x, y) = xy(wp.0 as isize);
            tray_message((lp.0 as u32) & 0xFFFF, x, y);
        }
        WM_APP_JOB => {
            with(|a| a.job_messages());
        }
        WM_APP_APPBAR => {
            if wp.0 as u32 == ABN_FULLSCREENAPP {
                fullscreen(lp.0 != 0, foreground_on_loaf_monitor());
            }
        }
        WM_APP_STARTED => {
            compurr_core::clean_stale_parts();
            with(|a| {
                let paths = std::mem::take(&mut a.start_paths);
                if !paths.is_empty() {
                    a.collect_paths(paths);
                }
            });
        }
        WM_COPYDATA => return Some(copydata(lp)),
        WM_TIMER => timer(wp.0),
        WM_COMMAND => command((wp.0 & 0xFFFF) as u16),
        WM_WTSSESSION_CHANGE => {
            let w = wp.0 as u32;
            if w == WTS_SESSION_LOCK || w == WTS_SESSION_UNLOCK {
                with(|a| {
                    a.locked = w == WTS_SESSION_LOCK;
                    a.update_suspend();
                });
            }
        }
        WM_POWERBROADCAST => {
            power(wp, lp);
            return Some(LRESULT(1));
        }
        WM_SETTINGCHANGE => {
            with(|a| {
                let m = a.motion();
                a.anim.set_motion(m);
            });
        }
        WM_DISPLAYCHANGE => {
            with(|a| {
                if a.settings.on(cfg::PINNED) {
                    a.place_from_settings();
                }
                a.tray_size(tray::icon_size());
            });
        }
        // The owner sits at the origin of the primary monitor, the taskbar's.
        WM_DPICHANGED => {
            with(|a| a.tray_size(tray::icon_px((wp.0 & 0xFFFF) as u32)));
        }
        WM_CLOSE => unsafe {
            let _ = DestroyWindow(owner());
        },
        WM_DESTROY => shutdown(),
        m if m != 0 && m == MSG_TASKBAR.with(Cell::get) => taskbar_created(),
        m if m != 0 && m == MSG_TEST.with(Cell::get) => {
            return Some(LRESULT(crate::testhook::handle(wp.0, lp.0)));
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

unsafe extern "system" fn loaf_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = loaf_message(hwnd, msg, wp, lp);
    flush();
    r.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

/// A client point of a mouse message in screen coordinates (from the message, never
/// `GetCursorPos`, so posted messages can drive a drag in tests).
fn screen_point(hwnd: HWND, lp: LPARAM) -> (i32, i32) {
    let (x, y) = xy(lp.0);
    let mut p = windows::Win32::Foundation::POINT { x, y };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p);
    }
    (p.x, p.y)
}

fn loaf_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
        WM_LBUTTONDOWN => {
            let (x, y) = screen_point(hwnd, lp);
            with(|a| a.button_down(x, y));
        }
        WM_MOUSEMOVE => {
            let (x, y) = screen_point(hwnd, lp);
            with(|a| a.pointer_move(x, y));
        }
        WM_LBUTTONUP => {
            if with(|a| a.button_up()) == Some(true) {
                flush();
                open_result(false);
            }
        }
        WM_RBUTTONUP => {
            let (x, y) = screen_point(hwnd, lp);
            show_menu(x, y);
        }
        WM_MOUSELEAVE => {
            with(|a| a.pointer_leave());
        }
        WM_CAPTURECHANGED => {
            if HWND(lp.0 as *mut _) != hwnd {
                with(|a| a.capture_lost());
            }
        }
        WM_DESTROY => unsafe {
            let _ = RevokeDragDrop(hwnd);
        },
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xFFFF) as u32;
            let r = unsafe { *(lp.0 as *const RECT) };
            with(|a| {
                a.dpi_changed(dpi, r.into());
                a.tray_size(tray::icon_size());
            });
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

fn register_class(
    name: &HSTRING,
    proc_: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
    cursor: bool,
) -> bool {
    unsafe {
        let Ok(module) = GetModuleHandleW(PCWSTR::null()) else {
            return false;
        };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW,
            lpfnWndProc: proc_,
            hInstance: module.into(),
            hCursor: if cursor {
                LoadCursorW(None, IDC_ARROW).unwrap_or_default()
            } else {
                Default::default()
            },
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc) != 0
    }
}

/// Starts the app and runs its message loop. Returns the process exit code.
pub fn run(names: Names, start_paths: Vec<PathBuf>, tray_start: bool) -> i32 {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        if OleInitialize(None).is_err() {
            return 1;
        }
        let main_class = HSTRING::from(&names.main_class);
        let loaf_class = HSTRING::from(&names.loaf_class);
        if !register_class(&main_class, Some(owner_proc), false)
            || !register_class(&loaf_class, Some(loaf_proc), true)
        {
            return 1;
        }
        let module = GetModuleHandleW(PCWSTR::null()).ok().map(Into::into);
        let Ok(owner) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            &main_class,
            &HSTRING::from(strings::PRODUCT),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            module,
            None,
        ) else {
            return 1;
        };
        OWNER.with(|c| c.set(owner));
        MSG_TASKBAR.with(|c| c.set(RegisterWindowMessageW(&HSTRING::from("TaskbarCreated"))));
        let test = names.test.is_some();
        if test {
            MSG_TEST.with(|c| c.set(RegisterWindowMessageW(&HSTRING::from("Compurr.Test"))));
        }

        let settings = Settings::load(&names.reg_root);
        let mon = widget::monitor_named(&settings.pos_monitor);
        let dpi = mon.as_ref().map_or(96, |m| m.dpi);
        let n = compurr_mascot::canvas_px(settings.get(cfg::SIZE), dpi) as i32;
        let (x, y) = match &mon {
            Some(m) => widget::restore(
                m.work,
                settings.get(cfg::POS_CORNER),
                settings.get(cfg::POS_DX),
                settings.get(cfg::POS_DY),
                dpi,
                n,
            ),
            None => (0, 0),
        };
        let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if settings.on(cfg::TOPMOST) {
            ex |= WS_EX_TOPMOST;
        }
        let Ok(hwnd) = CreateWindowExW(
            ex,
            &loaf_class,
            &HSTRING::from(strings::MASCOT),
            WS_POPUP,
            x,
            y,
            n,
            n,
            Some(owner),
            None,
            module,
            None,
        ) else {
            return 1;
        };
        LOAF.with(|c| c.set(hwnd));
        let window_dpi = GetDpiForWindow(hwnd).max(96);

        let (tx, rx) = channel();
        let initial_motion = motion_for(settings.get(cfg::MOTION));
        let mut app = App {
            test,
            owner,
            widget: Widget::new(hwnd, window_dpi, n, x, y),
            anim: Anim::new(initial_motion, std::process::id()),
            start: Instant::now(),
            settings,
            sim: [false; 4],
            tray_icon: HICON::default(),
            tray_look: None,
            tray_px: tray::icon_size(),
            tray_tip: strings::tip_idle(),
            tray_temp: false,
            fullscreen: false,
            busy: false,
            locked: false,
            display_off: false,
            suspended: false,
            press: None,
            tracking: false,
            hover: None,
            queue: VecDeque::new(),
            running: None,
            helper: None,
            reveal: None,
            workers_started: 0,
            report_flags: 0,
            next_id: 1,
            tx,
            rx,
            collect: Collect::default(),
            report: None,
            start_paths,
            fx: Vec::new(),
        };
        if app.test {
            app.sim[Entry::Assoc as usize] = app.settings.on(cfg::ASSOC_DONE);
        }
        APP.with(|cell| *cell.borrow_mut() = Some(app));

        // First frame as early as possible; everything else comes after Loaf is visible.
        let busy = busy_now();
        with(|a| {
            if window_dpi != dpi {
                a.place_from_settings();
            }
            a.busy = busy;
            // A plain start in tray mode shows Loaf for a moment; `--tray` does not.
            if !a.settings.on(cfg::PINNED) && !tray_start {
                a.place_near_tray(None);
                a.tray_temp = true;
                a.touch();
            }
            a.refresh_visibility();
            // A hidden start (`--tray`) is suspended from the first input on.
            a.update_suspend();
            let (x, y, n) = (a.widget.x, a.widget.y, a.widget.n);
            if let Some(m) = widget::monitor_at(x + n / 2, y + n / 2) {
                a.feed(Input::Edge(widget::edge(m.work, x, y, n)));
            }
            a.sync_tray_icon();
        });
        flush();

        if let Some(nid) = with(|a| a.tray_data()) {
            // At logon the taskbar may not exist yet: TaskbarCreated adds the icon then.
            tray::add(&nid);
        }
        let target = crate::drop::new_target();
        let _ = RegisterDragDrop(hwnd, &target);
        TARGET.with(|t| *t.borrow_mut() = Some(target));
        appbar(owner, ABM_NEW, WM_APP_APPBAR);
        let _ = WTSRegisterSessionNotification(owner, NOTIFY_FOR_THIS_SESSION);
        let _ = RegisterPowerSettingNotification(
            HANDLE(owner.0),
            &GUID_CONSOLE_DISPLAY_STATE,
            windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_WINDOW_HANDLE,
        );
        if !test {
            with(|a| {
                let exe = shell::exe();
                if !a.settings.exe_path.is_empty() && a.settings.exe_path != exe {
                    shell::repoint(&Base::real(), &exe);
                    a.settings.set_text(cfg::EXE_PATH, &exe);
                }
            });
        }
        let _ = PostMessageW(Some(owner), WM_APP_STARTED, WPARAM(0), LPARAM(0));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        TARGET.with(|t| t.borrow_mut().take());
        APP.with(|cell| cell.borrow_mut().take());
        windows::Win32::System::Ole::OleUninitialize();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn power(ac_line: u8, energy_saver: u8) -> SYSTEM_POWER_STATUS {
        SYSTEM_POWER_STATUS {
            ACLineStatus: ac_line,
            SystemStatusFlag: energy_saver,
            ..Default::default()
        }
    }

    #[test]
    fn eco_follows_the_quiet_setting_the_battery_and_energy_saver() {
        // Quiet 0, the default: on battery, and also plugged in while energy saver is on.
        assert!(!eco_mode(0, &power(1, 0)), "plugged in");
        assert!(eco_mode(0, &power(0, 0)), "on battery");
        assert!(eco_mode(0, &power(1, 1)), "plugged in, energy saver on");
        assert!(eco_mode(0, &power(0, 1)), "on battery, energy saver on");
        assert!(!eco_mode(0, &power(255, 0)), "power state unknown");
        assert!(eco_mode(0, &power(255, 1)), "unknown line, energy saver on");
        // Quiet 1 always, 2 never, whatever the power state.
        for p in [power(1, 0), power(0, 0), power(1, 1), power(0, 1)] {
            assert!(eco_mode(1, &p));
            assert!(!eco_mode(2, &p));
        }
    }
}
