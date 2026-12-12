//! The Loaf widget: a layered tool window showing a premultiplied BGRA DIB that
//! `compurr_mascot::draw(.., halo = true)` fills. The app changes no pixel itself, so only Loaf and
//! its halo take the pointer and drops; the rest of the square lets clicks through.
//!
//! The placement maths (restore, remember, snap, DPI scaling) are pure functions at the top.

use compurr_mascot::{Channels, Pose, Side};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW,
    MonitorFromPoint, SelectObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::BOOL;

/// Snap distance to a work-area edge.
pub const SNAP_DIP: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Rect {
        Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
}

pub fn dip_to_px(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi) + 48).div_euclid(96)) as i32
}

pub fn px_to_dip(px: i32, dpi: u32) -> i32 {
    let dpi = i64::from(dpi.max(1));
    ((i64::from(px) * 96 + dpi / 2).div_euclid(dpi)) as i32
}

/// Keeps a canvas of `n` px inside `work` (top-left wins when it does not fit).
fn clamp_into(work: Rect, x: i32, y: i32, n: i32) -> (i32, i32) {
    (x.min(work.right - n).max(work.left), y.min(work.bottom - n).max(work.top))
}

/// Top-left of the canvas from a stored corner (0 top-left, 1 top-right, 2 bottom-left,
/// 3 bottom-right) and an offset in DIP from that corner of `work`, kept inside `work`.
pub fn restore(work: Rect, corner: u32, dx: u32, dy: u32, dpi: u32, n: i32) -> (i32, i32) {
    let dx = dip_to_px(dx.min(100_000) as i32, dpi);
    let dy = dip_to_px(dy.min(100_000) as i32, dpi);
    let x = if corner & 1 == 1 { work.right - dx - n } else { work.left + dx };
    let y = if corner & 2 == 2 { work.bottom - dy - n } else { work.top + dy };
    clamp_into(work, x, y, n)
}

/// The corner of `work` nearest to the canvas centre and the canvas's offset from it in DIP.
pub fn remember(work: Rect, x: i32, y: i32, n: i32, dpi: u32) -> (u32, u32, u32) {
    let right = 2 * x + n > work.left + work.right;
    let bottom = 2 * y + n > work.top + work.bottom;
    let dx = if right { work.right - (x + n) } else { x - work.left };
    let dy = if bottom { work.bottom - (y + n) } else { y - work.top };
    let corner = u32::from(right) | (u32::from(bottom) << 1);
    (corner, px_to_dip(dx.max(0), dpi) as u32, px_to_dip(dy.max(0), dpi) as u32)
}

/// Where a dragged canvas comes to rest: inside `work`, pulled flush to any edge within 12 DIP.
/// Also the edge it now rests against (left or right before top or bottom), for `Input::Edge`.
pub fn snap(work: Rect, x: i32, y: i32, n: i32, dpi: u32) -> (i32, i32, Option<Side>) {
    let (mut x, mut y) = clamp_into(work, x, y, n);
    let th = dip_to_px(SNAP_DIP, dpi);
    if x - work.left <= th {
        x = work.left;
    } else if work.right - (x + n) <= th {
        x = work.right - n;
    }
    if y - work.top <= th {
        y = work.top;
    } else if work.bottom - (y + n) <= th {
        y = work.bottom - n;
    }
    (x, y, edge(work, x, y, n))
}

/// The work-area edge a canvas rests flush against, if any.
pub fn edge(work: Rect, x: i32, y: i32, n: i32) -> Option<Side> {
    if x == work.left {
        Some(Side::Left)
    } else if x + n == work.right {
        Some(Side::Right)
    } else if y == work.top {
        Some(Side::Top)
    } else if y + n == work.bottom {
        Some(Side::Bottom)
    } else {
        None
    }
}

/// The grab offset of a drag in progress after a DPI change: scaled by new / old so Loaf stays
/// under the pointer.
pub fn scale_offset(offset: (i32, i32), old_dpi: u32, new_dpi: u32) -> (i32, i32) {
    let old = i64::from(old_dpi.max(1));
    let s = |v: i32| ((i64::from(v) * i64::from(new_dpi) * 2 + old).div_euclid(2 * old)) as i32;
    (s(offset.0), s(offset.1))
}

/// A monitor's identity, work area and DPI.
#[derive(Clone, Debug)]
pub struct Monitor {
    pub name: String,
    pub work: Rect,
    pub dpi: u32,
}

pub fn monitor_info(h: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        if !GetMonitorInfoW(h, (&raw mut info).cast::<MONITORINFO>()).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
        Some(Monitor {
            name: String::from_utf16_lossy(&info.szDevice[..len]),
            work: info.monitorInfo.rcWork.into(),
            dpi: dx,
        })
    }
}

pub fn monitor_at(x: i32, y: i32) -> Option<Monitor> {
    monitor_info(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

pub fn primary_monitor() -> Option<Monitor> {
    monitor_info(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) })
}

/// The monitor with this device name, or the primary one if it is gone.
pub fn monitor_named(name: &str) -> Option<Monitor> {
    unsafe extern "system" fn each(
        h: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: windows::Win32::Foundation::LPARAM,
    ) -> BOOL {
        let found = unsafe { &mut *(data.0 as *mut (&str, Option<Monitor>)) };
        match monitor_info(h) {
            Some(m) if m.name == found.0 => {
                found.1 = Some(m);
                BOOL(0)
            }
            _ => BOOL(1),
        }
    }
    let mut found: (&str, Option<Monitor>) = (name, None);
    if !name.is_empty() {
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(each),
                windows::Win32::Foundation::LPARAM((&raw mut found) as isize),
            );
        }
    }
    found.1.or_else(primary_monitor)
}

/// The window and its pixels.
pub struct Widget {
    pub hwnd: HWND,
    pub dpi: u32,
    /// Canvas side in device pixels.
    pub n: i32,
    pub x: i32,
    pub y: i32,
    pub visible: bool,
    memdc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    dib_n: i32,
}

impl Widget {
    pub fn new(hwnd: HWND, dpi: u32, n: i32, x: i32, y: i32) -> Widget {
        Widget {
            hwnd,
            dpi,
            n,
            x,
            y,
            visible: false,
            memdc: HDC::default(),
            dib: HBITMAP::default(),
            old: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            dib_n: 0,
        }
    }

    /// Allocates the DIB for the current size (once per size; released by `release`).
    fn ensure_dib(&mut self) -> bool {
        if !self.bits.is_null() && self.dib_n == self.n {
            return true;
        }
        self.release();
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.n,
                biHeight: -self.n,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let memdc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(Some(memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(memdc);
                return false;
            };
            self.old = SelectObject(memdc, dib.into());
            self.memdc = memdc;
            self.dib = dib;
            self.bits = bits.cast();
            self.dib_n = self.n;
        }
        true
    }

    /// Frees the DIB (it is made again on the next `present`).
    pub fn release(&mut self) {
        if self.bits.is_null() {
            return;
        }
        unsafe {
            SelectObject(self.memdc, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.memdc);
        }
        self.bits = std::ptr::null_mut();
        self.dib_n = 0;
    }

    /// Draws `pose` and shows it. True when `UpdateLayeredWindow` succeeded.
    pub fn present(&mut self, pose: &Pose) -> bool {
        if !self.ensure_dib() {
            return false;
        }
        let len = (self.n as usize) * (self.n as usize) * 4;
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits, len) };
        compurr_mascot::draw(px, self.n as u32, pose, Channels::BgraPremul, true);
        let size = SIZE { cx: self.n, cy: self.n };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                None,
                Some(&size),
                Some(self.memdc),
                Some(&origin),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok()
        }
    }

    /// A client point as a fraction of the canvas.
    pub fn fraction(&self, cx: i32, cy: i32) -> (f32, f32) {
        let n = self.n.max(1) as f32;
        (cx as f32 / n, cy as f32 / n)
    }
}

impl Drop for Widget {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect { left: 0, top: 0, right: 1920, bottom: 1032 };

    #[test]
    fn the_default_position_is_24_dip_from_the_bottom_right() {
        assert_eq!(restore(WORK, 3, 24, 24, 96, 128), (1920 - 24 - 128, 1032 - 24 - 128));
        assert_eq!(restore(WORK, 0, 24, 24, 96, 128), (24, 24));
        assert_eq!(restore(WORK, 1, 10, 20, 192, 256), (1920 - 20 - 256, 40));
        assert_eq!(restore(WORK, 2, 10, 20, 144, 192), (15, 1032 - 30 - 192));
    }

    #[test]
    fn restore_keeps_the_canvas_on_screen() {
        assert_eq!(restore(WORK, 0, 5000, 5000, 96, 128), (1920 - 128, 1032 - 128));
        assert_eq!(restore(WORK, 3, 5000, 5000, 96, 128), (0, 0));
        let small = Rect { left: 100, top: 100, right: 150, bottom: 150 };
        assert_eq!(restore(small, 3, 0, 0, 96, 128), (100, 100));
        // A monitor left of the primary one has negative coordinates.
        let left = Rect { left: -1280, top: 0, right: 0, bottom: 984 };
        assert_eq!(restore(left, 0, 24, 24, 96, 128), (-1256, 24));
    }

    #[test]
    fn remember_and_restore_round_trip() {
        for dpi in [96, 120, 144, 192] {
            let n = compurr_mascot::canvas_px(96, dpi) as i32;
            for (x, y) in [(24, 24), (1700, 30), (40, 800), (1500, 700), (900, 500)] {
                let (x, y) = clamp_into(WORK, x, y, n);
                let (corner, dx, dy) = remember(WORK, x, y, n, dpi);
                let (rx, ry) = restore(WORK, corner, dx, dy, dpi, n);
                let tolerance = if dpi == 96 { 0 } else { 1 };
                assert!(
                    (rx - x).abs() <= tolerance && (ry - y).abs() <= tolerance,
                    "{dpi} {x},{y} -> {corner} {dx} {dy} -> {rx},{ry}"
                );
            }
        }
        assert_eq!(remember(WORK, 1768, 880, 128, 96), (3, 24, 24));
        assert_eq!(remember(WORK, 24, 30, 128, 96), (0, 24, 30));
    }

    #[test]
    fn snapping_pulls_to_edges_within_12_dip() {
        assert_eq!(snap(WORK, 12, 500, 128, 96), (0, 500, Some(Side::Left)));
        assert_eq!(snap(WORK, 13, 500, 128, 96), (13, 500, None));
        assert_eq!(snap(WORK, 1920 - 128 - 12, 500, 128, 96), (1792, 500, Some(Side::Right)));
        assert_eq!(snap(WORK, 500, 1032 - 128 - 5, 128, 96), (500, 904, Some(Side::Bottom)));
        assert_eq!(snap(WORK, 500, 3, 128, 96), (500, 0, Some(Side::Top)));
        // 12 DIP is 18 px at 150%.
        assert_eq!(snap(WORK, 18, 500, 192, 144).0, 0);
        assert_eq!(snap(WORK, 19, 500, 192, 144).0, 19);
        // Dragged off screen: brought back and flush.
        assert_eq!(snap(WORK, -400, 2000, 128, 96), (0, 904, Some(Side::Left)));
        assert_eq!(edge(WORK, 300, 300, 128), None);
    }

    #[test]
    fn the_grab_offset_scales_with_dpi() {
        assert_eq!(scale_offset((64, 40), 96, 144), (96, 60));
        assert_eq!(scale_offset((64, 40), 96, 192), (128, 80));
        assert_eq!(scale_offset((96, 60), 144, 96), (64, 40));
        assert_eq!(scale_offset((-3, 5), 96, 120), (-4, 6));
    }

    #[test]
    fn dip_conversions_round() {
        assert_eq!(dip_to_px(24, 96), 24);
        assert_eq!(dip_to_px(24, 144), 36);
        assert_eq!(dip_to_px(12, 120), 15);
        assert_eq!(px_to_dip(36, 144), 24);
        assert_eq!(px_to_dip(15, 120), 12);
    }
}
