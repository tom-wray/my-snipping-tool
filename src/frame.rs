//! A thin accent-coloured frame drawn around an area of the screen (for the capture countdown
//! and while recording). Clicks go straight through it, and it is excluded from screen capture,
//! so it never shows up in the result.

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_ALIASED};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::gfx::{self, rf, Painter};
use crate::theme;
use crate::util::Rect;
use crate::win::{self, Handler};

/// Colour-keyed (fully transparent and click-through) background.
const KEY: u32 = 0xFF00FF;

struct Frame {
    border: f32,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Handler for Frame {
    fn msg(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    let (w, h) = win::client_size(hwnd);
                    if self.rt.is_none() {
                        self.rt = gfx::hwnd_target(hwnd, w as u32, h as u32).ok();
                    }
                    if let Some(rt) = self.rt.clone() {
                        if let Ok(p) = Painter::new(&rt) {
                            rt.BeginDraw();
                            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                            rt.Clear(Some(&D2D1_COLOR_F { r: 1.0, g: 0.0, b: 1.0, a: 1.0 }));
                            let c = theme::current().accent;
                            let (w, h, b) = (w as f32, h as f32, self.border);
                            p.fill(rf(0.0, 0.0, w, b), c);
                            p.fill(rf(0.0, h - b, w, b), c);
                            p.fill(rf(0.0, 0.0, b, h), c);
                            p.fill(rf(w - b, 0.0, b, h), c);
                            if rt.EndDraw(None, None).is_err() {
                                self.rt = None;
                            }
                        }
                    }
                    let _ = EndPaint(hwnd, &ps);
                    Some(LRESULT(0))
                }
                WM_ERASEBKGND => Some(LRESULT(1)),
                WM_NCHITTEST => Some(LRESULT(HTTRANSPARENT as isize)),
                _ => None,
            }
        }
    }
}

/// How far outside the area the frame window starts.
pub fn gap(area: Rect) -> i32 {
    let mons = capture::monitors();
    let s = capture::monitor_at(&mons, area.x + area.w / 2, area.y + area.h / 2).scale();
    (2.0 * s).round().max(2.0) as i32 + 1
}

/// Shows a frame just outside `area` (virtual-desktop pixels). Destroy it with DestroyWindow.
pub fn show(area: Rect) -> HWND {
    let mons = capture::monitors();
    let s = capture::monitor_at(&mons, area.x + area.w / 2, area.y + area.h / 2).scale();
    let b = (2.0 * s).round().max(2.0);
    let gap = b as i32 + 1;
    let r = Rect::new(area.x - gap, area.y - gap, area.w + 2 * gap, area.h + 2 * gap);
    let hwnd = win::create(
        "SnipFrame",
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WS_POPUP,
        "",
        r.x,
        r.y,
        r.w,
        r.h,
        None,
        Frame { border: b, rt: None },
    );
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(((KEY & 0xFF) << 16) | (KEY & 0xFF00) | (KEY >> 16)), 0, LWA_COLORKEY);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    hwnd
}
