//! Timed capture: after you choose the area, a frame marks it and a large countdown shows
//! next to it. When it reaches zero the area is captured live (so open menus, hover states and
//! tooltips are included). Esc or a click on the countdown cancels.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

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

struct Countdown {
    left: u32,
    purpose: Purpose,
    area: Rect,
    lasso: Option<Vec<(f32, f32)>>,
    flip: bool,
    frame: HWND,
    scale: f32,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Countdown {
    fn cancel(&mut self, hwnd: HWND) {
        unsafe {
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
                    if self.left == 0 {
                        let _ = KillTimer(Some(hwnd), TICK);
                        // Hide our windows, give the screen a moment to repaint, then capture.
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        let _ = DestroyWindow(self.frame);
                        SetTimer(Some(hwnd), SHOOT, 120, None);
                    } else {
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == SHOOT => {
                    let _ = KillTimer(Some(hwnd), SHOOT);
                    let mut image = capture::grab(self.area);
                    if let Some(poly) = &self.lasso {
                        image.mask_polygon(poly);
                    }
                    let sel = Selection { image, rect: self.area, flip: self.flip };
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
pub fn start(secs: u32, purpose: Purpose, area: Rect, lasso: Option<Vec<(f32, f32)>>, flip: bool) {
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
    let frame = frame::show(area);
    let cd = Countdown { left: secs.max(1), purpose, area, lasso, flip, frame, scale: s, rt: None };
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
