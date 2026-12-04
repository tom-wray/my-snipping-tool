//! Grabbing the screen, and finding monitors and windows on it.
//!
//! The whole virtual desktop (every monitor) is copied in one BitBlt from the screen DC. The
//! process is per-monitor DPI aware (v2), so all coordinates here are physical pixels and a
//! selection can span monitors with different scaling without any blurring.

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetLayeredWindowAttributes, GetSystemMetrics, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

use crate::image::Image;
use crate::util::Rect;

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub rect: Rect,
    pub work: Rect,
    pub dpi: u32,
    #[allow(dead_code)]
    pub primary: bool,
}

impl Monitor {
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(hm: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let list = &mut *(lp.0 as *mut Vec<Monitor>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(hm, &mut mi).as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            list.push(Monitor {
                rect: Rect::from_win(mi.rcMonitor),
                work: Rect::from_win(mi.rcWork),
                dpi: dx.max(96),
                primary: mi.dwFlags & 1 != 0,
            });
        }
        BOOL(1)
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    if list.is_empty() {
        list.push(Monitor { rect: virtual_screen(), work: virtual_screen(), dpi: 96, primary: true });
    }
    list
}

/// The monitor containing the point, or the nearest one.
pub fn monitor_at(mons: &[Monitor], x: i32, y: i32) -> Monitor {
    if let Some(m) = mons.iter().find(|m| m.rect.contains(x, y)) {
        return *m;
    }
    // i64: squared distances across a large desktop can overflow i32.
    let dist = |m: &Monitor| {
        let cx = x.clamp(m.rect.x, (m.rect.right() - 1).max(m.rect.x)) as i64;
        let cy = y.clamp(m.rect.y, (m.rect.bottom() - 1).max(m.rect.y)) as i64;
        (cx - x as i64).pow(2) + (cy - y as i64).pow(2)
    };
    match mons.iter().min_by_key(|m| dist(m)) {
        Some(m) => *m,
        None => Monitor { rect: virtual_screen(), work: virtual_screen(), dpi: 96, primary: true },
    }
}

/// Copies `r` (virtual-desktop pixels) off the screen.
pub fn grab(r: Rect) -> Image {
    let mut img = Image::new(r.w, r.h);
    if r.is_empty() {
        return img;
    }
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: r.w,
                biHeight: -r.h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(mem, dib.into());
            let _ = BitBlt(mem, 0, 0, r.w, r.h, Some(screen), r.x, r.y, SRCCOPY);
            let src = std::slice::from_raw_parts(bits as *const u8, img.px.len());
            img.px.copy_from_slice(src);
            SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
    // GDI leaves the alpha byte undefined; the screen is always opaque.
    for p in img.px.chunks_exact_mut(4) {
        p[3] = 255;
    }
    img
}

#[derive(Clone, Debug)]
pub struct WinInfo {
    pub hwnd: HWND,
    pub rect: Rect,
}

/// Visible top-level windows from front to back, with their visible bounds (without the
/// invisible resize border Windows 10/11 adds around windows). Our own windows are skipped.
pub fn windows() -> Vec<WinInfo> {
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let list = &mut *(lp.0 as *mut Vec<WinInfo>);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return BOOL(1);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return BOOL(1);
        }
        if ex & WS_EX_LAYERED.0 != 0 {
            let mut alpha = 255u8;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                && flags.0 & LWA_ALPHA.0 != 0
                && alpha == 0
            {
                return BOOL(1);
            }
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, std::mem::size_of::<u32>() as u32);
        if cloaked != 0 {
            return BOOL(1);
        }
        let mut name = [0u16; 64];
        let n = (GetClassNameW(hwnd, &mut name).max(0) as usize).min(name.len());
        let class = String::from_utf16_lossy(&name[..n]);
        // The desktop itself is handled as "no window".
        if class == "Progman" || class == "WorkerW" {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        let rect = Rect::from_win(r);
        if rect.w > 4 && rect.h > 4 {
            list.push(WinInfo { hwnd, rect });
        }
        BOOL(1)
    }
    let mut list: Vec<WinInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}
