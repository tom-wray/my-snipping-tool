//! Small helpers shared by every module: wide strings, rectangles, time, paths and the registry.

use std::path::PathBuf;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// A NUL-terminated UTF-16 copy of `s`.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 without a terminator, for DirectWrite calls that take a slice.
pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn hstr(s: &str) -> HSTRING {
    HSTRING::from(s)
}

/// Signed x/y packed into an LPARAM by mouse messages.
pub fn lparam_point(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

pub fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn from_win(r: RECT) -> Self {
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }
    /// The rectangle spanned by two corner points, in any order.
    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let (l, r) = if x0 < x1 { (x0, x1) } else { (x1, x0) };
        let (t, b) = if y0 < y1 { (y0, y1) } else { (y1, y0) };
        Rect::new(l, t, r - l, b - t)
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let l = self.x.max(o.x);
        let t = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= l || b <= t {
            Rect::default()
        } else {
            Rect::new(l, t, r - l, b - t)
        }
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let l = self.x.min(o.x);
        let t = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect::new(l, t, r - l, b - t)
    }
    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

/// Local time as (year, month, day, hour, minute, second, millisecond).
pub fn local_time() -> (u16, u16, u16, u16, u16, u16, u16) {
    let t = unsafe { GetLocalTime() };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// A file name stamp such as `2026-12-01 14.03.22`.
pub fn timestamp() -> String {
    let (y, mo, d, h, mi, s, _) = local_time();
    format!("{y:04}-{mo:02}-{d:02} {h:02}.{mi:02}.{s:02}")
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("Snip.exe"))
}

pub fn exe_dir() -> PathBuf {
    exe_path().parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
}

/// `%USERPROFILE%\Pictures\Screenshots`, the folder Windows itself saves screenshots to.
pub fn default_save_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(exe_dir);
    base.join("Pictures").join("Screenshots")
}

/// `%USERPROFILE%\\Videos\\Screen Recordings`, where Windows' own recorder saves.
pub fn default_video_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(exe_dir);
    base.join("Videos").join("Screen Recordings")
}

pub fn reg_get_dword(path: &str, name: &str) -> Option<u32> {
    let mut v: u32 = 0;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &hstr(path),
            &hstr(name),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    if r.is_ok() {
        Some(v)
    } else {
        None
    }
}

pub fn reg_get_string(path: &str, name: &str) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let mut ty = REG_VALUE_TYPE::default();
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &hstr(path),
            &hstr(name),
            RRF_RT_REG_SZ,
            Some(&mut ty),
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return None;
    }
    let n = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n.min(buf.len())]))
}

pub fn reg_set_string(path: &str, name: &str, value: &str) -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &hstr(path),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .is_err()
        {
            return false;
        }
        let w = wide(value);
        let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
        let ok = RegSetValueExW(key, &hstr(name), None, REG_SZ, Some(bytes)).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

pub fn reg_set_dword(path: &str, name: &str, value: u32) -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, &hstr(path), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut key, None)
            .is_err()
        {
            return false;
        }
        let ok = RegSetValueExW(key, &hstr(name), None, REG_DWORD, Some(&value.to_le_bytes())).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

pub fn reg_delete_value(path: &str, name: &str) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &hstr(path), None, KEY_READ | KEY_WRITE, &mut key)
            .is_ok()
        {
            let _ = RegDeleteValueW(key, &hstr(name));
            let _ = RegCloseKey(key);
        }
    }
}

pub fn reg_delete_tree(path: &str) {
    unsafe {
        let _ = windows::Win32::System::Registry::RegDeleteTreeW(HKEY_CURRENT_USER, &hstr(path));
    }
}

/// Opens a file, folder or URI with the shell.
pub fn shell_open(target: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, &hstr("open"), &hstr(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Selects a file in a new Explorer window.
pub fn reveal_in_explorer(path: &std::path::Path) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let args = format!("/select,\"{}\"", path.display());
    unsafe {
        ShellExecuteW(None, &hstr("open"), &hstr("explorer.exe"), &hstr(&args), PCWSTR::null(), SW_SHOWNORMAL);
    }
}
