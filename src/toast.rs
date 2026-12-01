//! A small, quick notice ("Copied to clipboard") shown near the bottom of the current monitor.
//! It never takes focus and disappears on its own; clicking it can open the saved file.

use std::cell::Cell;
use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::gfx::{self, Align, Painter};
use crate::icons::{self, Icon};
use crate::theme;
use crate::util;
use crate::win::{self, Handler};

thread_local! {
    static CURRENT: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

pub enum Badge {
    Check,
    Color(u32),
    Info,
}

struct Toast {
    text: String,
    sub: String,
    badge: Badge,
    open: Option<PathBuf>,
    /// App command to run when the notice is clicked.
    cmd: Option<usize>,
    scale: f32,
    rt: Option<ID2D1HwndRenderTarget>,
}

const TIMER: usize = 1;

impl Handler for Toast {
    fn msg(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    self.paint(hwnd);
                    let _ = EndPaint(hwnd, &ps);
                    Some(LRESULT(0))
                }
                WM_TIMER => {
                    let _ = DestroyWindow(hwnd);
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    if let Some(p) = &self.open {
                        util::reveal_in_explorer(p);
                    }
                    if let Some(c) = self.cmd {
                        crate::post_command(c);
                    }
                    let _ = DestroyWindow(hwnd);
                    Some(LRESULT(0))
                }
                WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
                WM_SETCURSOR => {
                    win::set_cursor(if self.open.is_some() || self.cmd.is_some() { IDC_HAND } else { IDC_ARROW });
                    Some(LRESULT(1))
                }
                WM_DESTROY => {
                    CURRENT.with(|c| {
                        if c.get() == hwnd {
                            c.set(HWND(std::ptr::null_mut()))
                        }
                    });
                    None
                }
                _ => None,
            }
        }
    }
}

impl Toast {
    fn paint(&mut self, hwnd: HWND) {
        let (w, h) = win::client_size(hwnd);
        if self.rt.is_none() {
            self.rt = gfx::hwnd_target(hwnd, w as u32, h as u32).ok();
        }
        let Some(rt) = &self.rt else { return };
        let Ok(p) = Painter::new(rt) else { return };
        let t = theme::current();
        let s = self.scale;
        unsafe {
            rt.BeginDraw();
            p.rt.Clear(Some(&t.surface));
            p.stroke(gfx::inset(gfx::rf(0.0, 0.0, w as f32, h as f32), 0.5), t.surface_border, 1.0);
            let cy = h as f32 / 2.0;
            let bx = 16.0 * s;
            match self.badge {
                Badge::Check => {
                    p.ellipse(bx + 10.0 * s, cy, 10.0 * s, 10.0 * s, t.accent);
                    icons::draw(&p, Icon::Check, bx + 10.0 * s, cy, 12.0 * s, t.on_accent);
                }
                Badge::Info => {
                    p.ellipse(bx + 10.0 * s, cy, 10.0 * s, 10.0 * s, t.selected);
                    p.text("i", gfx::rf(bx, cy - 10.0 * s, 20.0 * s, 20.0 * s), 12.0 * s, 700, t.text, Align::Center);
                }
                Badge::Color(c) => {
                    p.round(gfx::rf(bx, cy - 10.0 * s, 20.0 * s, 20.0 * s), 4.0 * s, theme::rgb(c));
                    p.round_stroke(gfx::rf(bx, cy - 10.0 * s, 20.0 * s, 20.0 * s), 4.0 * s, t.surface_border, 1.0);
                }
            }
            let tx = bx + 32.0 * s;
            if self.sub.is_empty() {
                p.text(&self.text, gfx::rf(tx, 0.0, w as f32 - tx, h as f32), 14.0 * s, 600, t.text, Align::Left);
            } else {
                p.text(&self.text, gfx::rf(tx, cy - 19.0 * s, w as f32 - tx, 20.0 * s), 14.0 * s, 600, t.text, Align::Left);
                p.text(&self.sub, gfx::rf(tx, cy + 1.0 * s, w as f32 - tx - 12.0 * s, 18.0 * s), 12.0 * s, 400, t.text_dim, Align::Left);
            }
            let _ = rt.EndDraw(None, None);
        }
    }
}

/// Shows a notice; `open` makes it clickable to reveal that file in Explorer.
pub fn show(text: &str, sub: &str, badge: Badge, open: Option<PathBuf>) {
    show_ex(text, sub, badge, open, None);
}

/// A notice that runs an app command when clicked (stays up a little longer).
pub fn show_action(text: &str, sub: &str, cmd: usize) {
    show_ex(text, sub, Badge::Info, None, Some(cmd));
}

fn show_ex(text: &str, sub: &str, badge: Badge, open: Option<PathBuf>, cmd: Option<usize>) {
    let cur = CURRENT.with(|c| c.get());
    if !cur.0.is_null() {
        unsafe {
            let _ = DestroyWindow(cur);
        }
    }
    let c = util::cursor_pos();
    let mon = capture::monitor_at(&capture::monitors(), c.x, c.y);
    let s = mon.scale();
    let tw = gfx::measure(text, 14.0 * s, 600).0.max(gfx::measure(sub, 12.0 * s, 400).0);
    let w = (tw + 16.0 * s + 32.0 * s + 20.0 * s).ceil() as i32;
    let h = ((if sub.is_empty() { 48.0 } else { 60.0 }) * s) as i32;
    let x = mon.work.x + (mon.work.w - w) / 2;
    let y = mon.work.bottom() - h - (28.0 * s) as i32;
    let hwnd = win::create(
        "SnipToast",
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WS_POPUP,
        "",
        x,
        y,
        w,
        h,
        None,
        Toast { text: text.into(), sub: sub.into(), badge, open, cmd, scale: s, rt: None },
    );
    theme::style_popup(hwnd, false);
    CURRENT.with(|c| c.set(hwnd));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TIMER, if cmd.is_some() { 8000 } else if sub.is_empty() { 1600 } else { 2600 }, None);
    }
}
