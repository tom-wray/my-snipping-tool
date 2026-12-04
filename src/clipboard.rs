//! Putting images and text on the clipboard.

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

use crate::image::Image;
use crate::util;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

fn global_from(bytes: &[u8]) -> Option<HGLOBAL> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Some(h)
    }
}

fn open(owner: HWND) -> bool {
    // Another app may hold the clipboard for a moment; retry briefly.
    for _ in 0..10 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    false
}

/// Must be called with the clipboard open. On success the clipboard owns the memory.
fn put(format: u32, bytes: &[u8]) -> bool {
    let Some(h) = global_from(bytes) else { return false };
    unsafe {
        if SetClipboardData(format, Some(HANDLE(h.0))).is_ok() {
            return true;
        }
        let _ = GlobalFree(Some(h));
    }
    false
}

/// A packed DIB (header + bottom-up 32-bit rows), the format every Windows app can paste.
fn dib_bytes(img: &Image) -> Vec<u8> {
    let hdr = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: img.w,
        biHeight: img.h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: (img.stride() * img.h as usize) as u32,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(std::mem::size_of::<BITMAPINFOHEADER>() + img.px.len());
    out.extend_from_slice(unsafe {
        std::slice::from_raw_parts(&hdr as *const _ as *const u8, std::mem::size_of::<BITMAPINFOHEADER>())
    });
    let straight = img.to_straight();
    let row = img.stride();
    for y in (0..img.h as usize).rev() {
        out.extend_from_slice(&straight[y * row..(y + 1) * row]);
    }
    out
}

/// Returns false if the clipboard couldn't be opened or the image couldn't be placed on it.
pub fn set_image(owner: HWND, img: &Image) -> bool {
    let dib = dib_bytes(img);
    // Browsers, Office and chat apps read the "PNG" format and keep transparency with it.
    let png = if img.has_transparency() { crate::save::encode(img, "png", 100).ok() } else { None };
    if !open(owner) {
        return false;
    }
    unsafe {
        let _ = EmptyClipboard();
        let ok = put(CF_DIB, &dib);
        if let Some(png) = png {
            put(RegisterClipboardFormatW(&util::hstr("PNG")), &png);
        }
        let _ = CloseClipboard();
        ok
    }
}

pub fn set_text(owner: HWND, text: &str) -> bool {
    let w = util::wide(text);
    let bytes: Vec<u8> = w.iter().flat_map(|c| c.to_le_bytes()).collect();
    if !open(owner) {
        return false;
    }
    unsafe {
        let _ = EmptyClipboard();
        let ok = put(CF_UNICODETEXT, &bytes);
        let _ = CloseClipboard();
        ok
    }
}
