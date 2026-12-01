//! Timed capture: after you choose the area, a frame marks it and a large countdown shows
//! next to it. When it reaches zero the area is captured live (so open menus, hover states and
//! tooltips are included). Esc or a click on the countdown cancels.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use std::cell::Cell;
use std::rc::Rc;

use crate::capture;
use crate::frame;
use crate::gfx::{self, rf, Align, Painter};
use crate::overlay::{Purpose, Selection};
use crate::theme;
use crate::util::Rect;
use crate::win::{self, Handler};

const TICK: usize = 1;
const SHOOT: usize = 2;
const ESC_ID: i32 = 1;

/// The large, see-through number in the middle of the area. Clicks pass through it.
struct BigNumber {
    left: Rc<Cell<u32>>,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Handler for BigNumber {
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
                            let t = theme::current();
                            let (w, h) = (w as f32, h as f32);
                            rt.BeginDraw();
                            // Colour-keyed background: everything magenta is invisible.
                            rt.Clear(Some(&windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { r: 1.0, g: 0.0, b: 1.0, a: 1.0 }));
                            let r = w.min(h) / 2.0 - 2.0;
                            p.ellipse(w / 2.0, h / 2.0, r, r, theme::rgb(0x1F1F1F));
                            p.ellipse_stroke(w / 2.0, h / 2.0, r - r * 0.06, r - r * 0.06, t.accent, r * 0.09);
                            let n = self.left.get().to_string();
                            p.text(&n, rf(0.0, 0.0, w, h * 0.98), r * 1.15, 700, theme::rgb(0xFFFFFF), Align::Center);
                            let _ = rt.EndDraw(None, None);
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

struct Countdown {
    left: u32,
    shown: Rc<Cell<u32>>,
    big: HWND,
    purpose: Purpose,
    area: Rect,
    lasso: Option<Vec<(f32, f32)>>,
    flip: bool,
    window: isize,
    frame: HWND,
    scale: f32,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Countdown {
    fn cancel(&mut self, hwnd: HWND) {
        unsafe {
            let _ = DestroyWindow(self.big);
            let _ = DestroyWindow(self.frame);
            let _ = DestroyWindow(hwnd);
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        let (w, h) = win::client_size(hwnd);
        if self.rt.is_none() {
            self.rt = gfx::hwnd_target(hwnd, w as u32, h as u32).ok();
        }
        let Some(rt) = self.rt.clone() else { return };
        let Ok(p) = Painter::new(&rt) else { return };
        let t = theme::current();
        let s = self.scale;
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&t.surface));
            p.stroke(gfx::inset(rf(0.0, 0.0, w as f32, h as f32), 0.5), t.surface_border, 1.0);
            let cy = h as f32 / 2.0;
            let r = 24.0 * s;
            let cx = 14.0 * s + r;
            p.ellipse(cx, cy, r, r, t.accent);
            p.text(&self.left.to_string(), rf(cx - r, cy - r, 2.0 * r, 2.0 * r), 26.0 * s, 700, t.on_accent, Align::Center);
            let tx = cx + r + 14.0 * s;
            let what = match self.purpose {
                Purpose::Text => "Copying text in",
                Purpose::Record => "Recording in",
                _ => "Capturing in",
            };
            let label = format!("{what} {} second{}", self.left, if self.left == 1 { "" } else { "s" });
            p.text(&label, rf(tx, cy - 20.0 * s, w as f32 - tx, 20.0 * s), 14.0 * s, 600, t.text, Align::Left);
            p.text("Esc or click here to cancel", rf(tx, cy + 1.0 * s, w as f32 - tx, 18.0 * s), 12.0 * s, 400, t.text_dim, Align::Left);
            let _ = rt.EndDraw(None, None);
        }
    }
}

impl Handler for Countdown {
    fn msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    self.paint(hwnd);
                    let _ = EndPaint(hwnd, &ps);
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == TICK => {
                    self.left = self.left.saturating_sub(1);
                    self.shown.set(self.left);
                    if self.left == 0 {
                        let _ = KillTimer(Some(hwnd), TICK);
                        // Hide our windows, give the screen a moment to repaint, then capture.
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        let _ = DestroyWindow(self.big);
                        let _ = DestroyWindow(self.frame);
                        SetTimer(Some(hwnd), SHOOT, 150, None);
                    } else {
                        win::invalidate(hwnd);
                        win::invalidate(self.big);
                    }
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == SHOOT => {
                    let _ = KillTimer(Some(hwnd), SHOOT);
                    let mut image = crate::hdr::grab(self.area);
                    if let Some(poly) = &self.lasso {
                        image.mask_polygon(poly);
                    }
                    let sel = Selection { image, rect: self.area, flip: self.flip, window: self.window };
                    let purpose = self.purpose;
                    let _ = DestroyWindow(hwnd);
                    crate::on_selection(purpose, sel);
                    Some(LRESULT(0))
                }
                WM_HOTKEY | WM_LBUTTONUP => {
                    self.cancel(hwnd);
                    Some(LRESULT(0))
                }
                WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
                WM_SETCURSOR => {
                    win::set_cursor(IDC_HAND);
                    Some(LRESULT(1))
                }
                WM_DESTROY => {
                    let _ = UnregisterHotKey(Some(hwnd), ESC_ID);
                    None
                }
                _ => None,
            }
        }
    }
}

/// Starts a countdown for `area` (virtual-desktop pixels). `lasso` is a freeform outline
/// relative to the area.
pub fn start(secs: u32, purpose: Purpose, area: Rect, lasso: Option<Vec<(f32, f32)>>, flip: bool, window: isize) {
    let mons = capture::monitors();
    let mon = capture::monitor_at(&mons, area.x + area.w / 2, area.y + area.h / 2);
    let s = mon.scale();
    let (w, h) = ((290.0 * s) as i32, (68.0 * s) as i32);
    let gap = (14.0 * s) as i32;
    // Just above the area if there's room, otherwise below, otherwise inside at the top.
    let x = (area.x + (area.w - w) / 2).clamp(mon.work.x + 8, mon.work.right() - w - 8);
    let y = if area.y - gap - h >= mon.work.y {
        area.y - gap - h
    } else if area.bottom() + gap + h <= mon.work.bottom() {
        area.bottom() + gap
    } else {
        area.y + gap
    };
    info!("countdown {secs}s for {:?} ({:?})", area, purpose);
    let frame = frame::show(area);
    let secs = secs.max(1);
    let shown = Rc::new(Cell::new(secs));
    // Big number in the middle of the area, sized to it (but never tiny or huge).
    let d = ((area.w.min(area.h) as f32 * 0.45).clamp(110.0 * s, 240.0 * s)) as i32;
    let big = win::create(
        "SnipCountdownBig",
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WS_POPUP,
        "",
        area.x + (area.w - d) / 2,
        area.y + (area.h - d) / 2,
        d,
        d,
        None,
        BigNumber { left: shown.clone(), rt: None },
    );
    unsafe {
        // Magenta is see-through; the rest is drawn at 85% so you can still see behind it.
        let _ = SetLayeredWindowAttributes(big, windows::Win32::Foundation::COLORREF(0x00FF00FF), 217, LWA_COLORKEY | LWA_ALPHA);
        let _ = SetWindowDisplayAffinity(big, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(big, SW_SHOWNOACTIVATE);
    }
    let cd = Countdown { left: secs, shown, big, purpose, area, lasso, flip, window, frame, scale: s, rt: None };
    let hwnd = win::create("SnipCountdown", WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "", x, y, w, h, None, cd);
    theme::style_popup(hwnd, false);
    unsafe {
        // Keep the countdown itself out of the capture even if it overlaps the area.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = RegisterHotKey(Some(hwnd), ESC_ID, HOT_KEY_MODIFIERS(0), VK_ESCAPE.0 as u32);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TICK, 1000, None);
    }
}
