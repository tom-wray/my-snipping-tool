//! Countdowns: before a timed capture, and before a recording starts.
//!
//! After you choose the area, a frame marks it and a solid card in the middle of it counts
//! down 3, 2, 1. When it reaches zero the card disappears and the area is captured live (so
//! open menus and hover states are included), or the recording begins. Esc or a click on the
//! card cancels. The card and frame are excluded from capture.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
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
    window: isize,
    frame: HWND,
    /// Live webcam bubble shown during a recording countdown.
    preview: HWND,
    hover: Option<usize>,
    scale: f32,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Countdown {
    fn cancel(&mut self, hwnd: HWND) {
        crate::info!("countdown cancelled");
        self.close_preview();
        unsafe {
            let _ = DestroyWindow(self.frame);
            let _ = DestroyWindow(hwnd);
        }
        drop(crate::webcam::take_warm());
    }

    /// The recording option toggles along the bottom of the card (recordings only).
    fn toggles(&self, hwnd: HWND) -> Vec<(crate::record::RecOption, D2D_RECT_F)> {
        if self.purpose != Purpose::Record {
            return vec![];
        }
        let s = self.scale;
        let (w, h) = win::client_size(hwnd);
        let b = 36.0 * s;
        let n = crate::record::REC_OPTIONS.len() as f32;
        let x0 = (w as f32 - n * b - (n - 1.0) * 6.0 * s) / 2.0;
        crate::record::REC_OPTIONS
            .iter()
            .enumerate()
            .map(|(i, o)| (*o, rf(x0 + i as f32 * (b + 6.0 * s), h as f32 - b - 14.0 * s, b, b)))
            .collect()
    }

    fn open_preview(&mut self) {
        if self.preview.0.is_null() {
            if let Some(frames) = crate::webcam::warm_frames() {
                let pos = std::sync::Arc::new(std::sync::Mutex::new((self.area.x, self.area.y)));
                self.preview = crate::webcam::open_preview(frames, pos, self.area, self.scale);
            }
        }
    }

    fn close_preview(&mut self) {
        if !self.preview.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.preview);
            }
            self.preview = HWND::default();
        }
    }

    fn toggle(&mut self, hwnd: HWND, o: crate::record::RecOption) {
        let on = !crate::record::option_on(o);
        crate::record::set_option(o, on);
        if o == crate::record::RecOption::Webcam {
            if on {
                crate::webcam::warm_up(self.area.w & !1, self.area.h & !1);
                self.open_preview();
            } else {
                self.close_preview();
                drop(crate::webcam::take_warm());
            }
        }
        win::invalidate(hwnd);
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
        let (w, h) = (w as f32, h as f32);
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&t.surface));
            p.stroke(gfx::inset(rf(0.0, 0.0, w, h), 0.5), t.surface_border, 1.0);
            // Big number in an accent ring.
            let r = 52.0 * s;
            let (cx, cy) = (w / 2.0, 22.0 * s + r);
            p.ellipse(cx, cy, r, r, t.accent);
            p.text(&self.left.to_string(), rf(cx - r, cy - r, 2.0 * r, 2.0 * r * 0.98), 60.0 * s, 700, t.on_accent, Align::Center);
            let what = match self.purpose {
                Purpose::Record => "Recording starts in",
                Purpose::Text => "Copying text in",
                _ => "Capturing in",
            };
            let label = format!("{what} {} second{}", self.left, if self.left == 1 { "" } else { "s" });
            let ty = cy + r + 14.0 * s;
            p.text(&label, rf(0.0, ty, w, 22.0 * s), 15.0 * s, 600, t.text, Align::Center);
            let hint = if self.purpose == Purpose::Record { "Esc or click the number to cancel" } else { "Esc or click here to cancel" };
            p.text(hint, rf(0.0, ty + 24.0 * s, w, 18.0 * s), 12.0 * s, 400, t.text_dim, Align::Center);
            for (i, (o, r)) in self.toggles(hwnd).into_iter().enumerate() {
                crate::record::draw_option(&p, &t, o, r, self.hover == Some(i), s);
            }
            if rt.EndDraw(None, None).is_err() {
                // The device was lost: recreate the target on the next paint.
                self.rt = None;
            }
        }
    }
}

impl Handler for Countdown {
    fn msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    self.paint(hwnd);
                    let _ = EndPaint(hwnd, &ps);
                    Some(LRESULT(0))
                }
                WM_ERASEBKGND => Some(LRESULT(1)),
                WM_TIMER if wp.0 == TICK => {
                    self.left = self.left.saturating_sub(1);
                    if self.left == 0 {
                        let _ = KillTimer(Some(hwnd), TICK);
                        // Hide our windows, give the screen a moment to repaint, then go.
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        let _ = DestroyWindow(self.frame);
                        // Esc can still cancel during the pause; don't destroy a stale handle then.
                        self.frame = HWND::default();
                        // The recording shows its own preview.
                        self.close_preview();
                        SetTimer(Some(hwnd), SHOOT, 150, None);
                    } else {
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == SHOOT => {
                    let _ = KillTimer(Some(hwnd), SHOOT);
                    let image = if self.purpose == Purpose::Record {
                        crate::image::Image::new(0, 0) // recording reads the live screen itself
                    } else {
                        let mut img = crate::hdr::grab(self.area);
                        if let Some(poly) = &self.lasso {
                            img.mask_polygon(poly);
                        }
                        img
                    };
                    let sel = Selection { image, rect: self.area, flip: self.flip, window: self.window };
                    let purpose = self.purpose;
                    let _ = DestroyWindow(hwnd);
                    crate::on_selection(purpose, sel);
                    Some(LRESULT(0))
                }
                WM_HOTKEY => {
                    self.cancel(hwnd);
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    let (x, y) = crate::util::lparam_point(lp);
                    match self.toggles(hwnd).into_iter().find(|(_, r)| gfx::rect_contains(r, x as f32, y as f32)) {
                        Some((o, _)) => self.toggle(hwnd, o),
                        None => self.cancel(hwnd),
                    }
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    let (x, y) = crate::util::lparam_point(lp);
                    let h = self.toggles(hwnd).iter().position(|(_, r)| gfx::rect_contains(r, x as f32, y as f32));
                    if h != self.hover {
                        self.hover = h;
                        win::invalidate(hwnd);
                    }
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
/// relative to the area; `window` is the window that was clicked, if any.
pub fn start(secs: u32, purpose: Purpose, area: Rect, lasso: Option<Vec<(f32, f32)>>, flip: bool, window: isize) {
    let mons = capture::monitors();
    let mon = capture::monitor_at(&mons, area.x + area.w / 2, area.y + area.h / 2);
    let s = mon.scale();
    let (w, h) = ((300.0 * s) as i32, (if purpose == Purpose::Record { 262.0 } else { 210.0 } * s) as i32);
    // Centred on the area (kept on its screen).
    let x = (area.x + (area.w - w) / 2).clamp(mon.work.x + 8, (mon.work.right() - w - 8).max(mon.work.x + 8));
    let y = (area.y + (area.h - h) / 2).clamp(mon.work.y + 8, (mon.work.bottom() - h - 8).max(mon.work.y + 8));
    let secs = secs.max(1);
    crate::info!("countdown {secs}s for {:?} ({:?}) shown at {},{}", area, purpose, x, y);
    if purpose == Purpose::Record && crate::settings::get().webcam {
        // Cameras take a moment to start; do it now so the bubble is live from the first frame.
        crate::webcam::warm_up(area.w & !1, area.h & !1);
    }
    let frame = frame::show(area);
    let mut cd = Countdown { left: secs, purpose, area, lasso, flip, window, frame, preview: HWND::default(), hover: None, scale: s, rt: None };
    if purpose == Purpose::Record && crate::settings::get().webcam {
        cd.open_preview();
    }
    let hwnd = win::create("SnipCountdown", WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "Snip countdown", x, y, w, h, None, cd);
    theme::style_popup(hwnd, false);
    unsafe {
        // Never in the capture, even though it sits over the area.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = RegisterHotKey(Some(hwnd), ESC_ID, HOT_KEY_MODIFIERS(0), VK_ESCAPE.0 as u32);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        SetTimer(Some(hwnd), TICK, 1000, None);
    }
}
