//! The tray icon: `Shell_NotifyIconW` with window + id 1, `NOTIFYICON_VERSION_4` and `NIF_SHOWTIP`.
//! Icons come from `compurr_mascot::draw_tray` at the exact metric size (straight alpha, which is
//! what `CreateIconIndirect` wants).

use compurr_mascot::TrayState;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, DeleteObject, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICONINFO, SM_CXSMICON,
};
use windows::core::BOOL;

pub const ID: u32 = 1;
/// A macro in shellapi.h, absent from the bindings (feasibility-ui.md, gotcha 1).
pub const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

/// What the icon currently shows; the icon is rebuilt only when this changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub state: TrayState,
    /// Progress in eighths, so a job redraws the icon at most eight times.
    pub eighths: Option<u8>,
}

impl Look {
    pub fn new(state: TrayState, progress: Option<f32>) -> Look {
        Look { state, eighths: progress.map(|p| (p.clamp(0.0, 1.0) * 8.0) as u8) }
    }
}

/// Side of the small icon in pixels at `dpi`.
pub fn icon_px(dpi: u32) -> u32 {
    unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.clamp(16, 64) as u32
}

/// Side of the small icon in pixels for the taskbar's (primary) monitor.
pub fn icon_size() -> u32 {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        icon_px(dx)
    }
}

/// Builds a `size` px icon for `look` (the caller destroys it).
pub fn make_icon(look: Look, size: u32) -> HICON {
    let size = size.clamp(16, 64);
    let mut px = vec![0u8; (size * size * 4) as usize];
    let progress = look.eighths.map(|e| f32::from(e) / 8.0);
    compurr_mascot::draw_tray(&mut px, size, look.state, progress);
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    // A 1-bit mask at the largest supported tray size, 64 by 64.
    static MASK: [u8; 512] = [0; 512];
    unsafe {
        let color = CreateBitmap(size as i32, size as i32, 1, 32, Some(px.as_ptr().cast()));
        let mono = CreateBitmap(size as i32, size as i32, 1, 1, Some(MASK.as_ptr().cast()));
        let info =
            ICONINFO { fIcon: BOOL(1), xHotspot: 0, yHotspot: 0, hbmMask: mono, hbmColor: color };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mono.into());
        icon
    }
}

pub fn destroy_icon(icon: HICON) {
    if !icon.is_invalid() {
        unsafe {
            let _ = DestroyIcon(icon);
        }
    }
}

pub fn data(owner: HWND, callback: u32, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: owner,
        uID: ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: callback,
        hIcon: icon,
        ..Default::default()
    };
    for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
        *dst = src;
    }
    nid
}

/// `NIM_ADD` then `NIM_SETVERSION`; if the icon is still there, `NIM_MODIFY` then
/// `NIM_SETVERSION` (CONTRACTS.md 10). True when the icon is in place afterwards.
pub fn add(nid: &NOTIFYICONDATAW) -> bool {
    unsafe {
        let ok = Shell_NotifyIconW(NIM_ADD, nid).as_bool()
            || Shell_NotifyIconW(NIM_MODIFY, nid).as_bool();
        let mut v = *nid;
        v.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &v);
        ok
    }
}

pub fn modify(nid: &NOTIFYICONDATAW) -> bool {
    unsafe { Shell_NotifyIconW(NIM_MODIFY, nid).as_bool() }
}

pub fn delete(owner: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: owner,
        uID: ID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn identifier(owner: HWND) -> NOTIFYICONIDENTIFIER {
    NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: owner,
        uID: ID,
        ..Default::default()
    }
}

/// The icon's rectangle (the overflow chevron while the icon is hidden there).
pub fn rect(owner: HWND) -> Option<crate::widget::Rect> {
    unsafe { Shell_NotifyIconGetRect(&identifier(owner)) }.ok().map(Into::into)
}

/// Counter 11: the icon is present.
pub fn present(owner: HWND) -> bool {
    rect(owner).is_some()
}
