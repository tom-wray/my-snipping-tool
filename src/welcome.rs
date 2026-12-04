//! The welcome card: shown once on first run (and from the tray menu) with the main shortcuts.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::gfx::{self, rf, Align, Painter};
use crate::icons::{self, Icon};
use crate::settings;
use crate::theme;
use crate::util;
use crate::win::{self, Handler};

thread_local! {
    static OPEN: Cell<isize> = const { Cell::new(0) };
}

struct Welcome {
    hover: Option<usize>,
    focus: usize,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Welcome {
    fn s(&self, hwnd: HWND) -> f32 {
        win::dpi_scale(hwnd)
    }

    /// 0 = Open settings, 1 = Got it.
    fn buttons(&self, hwnd: HWND) -> [D2D_RECT_F; 2] {
        let s = self.s(hwnd);
        let (w, h) = win::client_size(hwnd);
        let (bw, bh) = (130.0 * s, 34.0 * s);
        let y = h as f32 - 24.0 * s - bh;
        [rf(w as f32 - 24.0 * s - 2.0 * bw - 8.0 * s, y, bw, bh), rf(w as f32 - 24.0 * s - bw, y, bw, bh)]
    }

    fn press(&mut self, hwnd: HWND, i: usize) {
        if i == 0 {
            crate::settingsui::open();
        }
        unsafe {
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
        let s = self.s(hwnd);
        let st = settings::get();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&theme::rgb(t.backdrop_rgb)));
            let x = 28.0 * s;
            p.round(rf(x, 26.0 * s, 44.0 * s, 44.0 * s), 10.0 * s, t.accent);
            icons::draw(&p, Icon::Crop, x + 22.0 * s, 48.0 * s, 22.0 * s, t.on_accent);
            p.text("Snip is ready", rf(x + 58.0 * s, 24.0 * s, 400.0 * s, 28.0 * s), 20.0 * s, 600, t.text, Align::Left);
            p.text("It lives in the system tray. Right-click its icon for everything else.", rf(x + 58.0 * s, 52.0 * s, w as f32 - x - 80.0 * s, 20.0 * s), 12.5 * s, 400, t.text_dim, Align::Left);
            let rows: [(&str, String); 7] = [
                ("Capture an area", st.hk_region.clone()),
                ("Capture the screen", st.hk_screen.clone()),
                ("Capture a window", st.hk_window.clone()),
                ("Record video", st.hk_record.clone()),
                ("Copy text from the screen", st.hk_ocr.clone()),
                ("Pick a colour", st.hk_color.clone()),
                ("Scrolling capture", st.hk_scroll.clone()),
            ];
            let mut y = 96.0 * s;
            for (label, key) in rows {
                let card = rf(x, y, w as f32 - 2.0 * x, 40.0 * s);
                p.round(card, 6.0 * s, t.surface);
                p.text(label, rf(card.left + 14.0 * s, card.top, 260.0 * s, card.bottom - card.top), 13.5 * s, 400, t.text, Align::Left);
                // Each key as a little keycap.
                let keys: Vec<&str> = if key.is_empty() { vec!["Not set"] } else { key.split('+').collect() };
                let mut kx = card.right - 12.0 * s;
                for k in keys.iter().rev() {
                    let kw = gfx::measure(k, 12.0 * s, 600).0 + 16.0 * s;
                    kx -= kw;
                    let kr = rf(kx, card.top + 8.0 * s, kw, 24.0 * s);
                    p.round(kr, 4.0 * s, t.selected);
                    p.round_stroke(gfx::inset(kr, 0.5), 4.0 * s, t.surface_border, 1.0);
                    p.text(k, kr, 12.0 * s, 600, t.text, Align::Center);
                    kx -= 6.0 * s;
                }
                y += 44.0 * s;
            }
            let ctrl = if st.after_capture == settings::AfterCapture::Clipboard { "open the editor" } else { "just copy" };
            let tips = format!("Tips: hold Ctrl as you select to {ctrl}  ·  hold Shift as you let go to adjust the area first  ·  the dropdown in the capture bar switches to video, text, colour or a timer");
            let fmt = gfx::text_format_ex(12.0 * s, 400, Align::Left, true);
            let _ = fmt.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP);
            p.rt.DrawText(
                &util::utf16(&tips),
                &fmt,
                &rf(x, y + 8.0 * s, w as f32 - 2.0 * x, 60.0 * s),
                p.b(t.text_dim),
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
            let _ = fmt.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_NO_WRAP);
            let [a, b] = self.buttons(hwnd);
            p.round(a, 4.0 * s, if self.hover == Some(0) { t.hover } else { t.selected });
            p.text("Open settings", a, 13.0 * s, 400, t.text, Align::Center);
            p.round(b, 4.0 * s, if self.hover == Some(1) { theme::with_alpha(t.accent, 0.9) } else { t.accent });
            p.text("Got it", b, 13.0 * s, 600, t.on_accent, Align::Center);
            let f = if self.focus == 0 { a } else { b };
            p.round_stroke(gfx::inset(f, -3.0 * s), 6.0 * s, t.text, 1.5 * s);
            let _ = rt.EndDraw(None, None);
        }
    }
}

impl Handler for Welcome {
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
                WM_MOUSEMOVE => {
                    let (x, y) = util::lparam_point(lp);
                    let h = self.buttons(hwnd).iter().position(|r| gfx::rect_contains(r, x as f32, y as f32));
                    if h != self.hover {
                        self.hover = h;
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    let (x, y) = util::lparam_point(lp);
                    if let Some(i) = self.buttons(hwnd).iter().position(|r| gfx::rect_contains(r, x as f32, y as f32)) {
                        self.press(hwnd, i);
                    }
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    match VIRTUAL_KEY(wp.0 as u16) {
                        VK_TAB | VK_LEFT | VK_RIGHT => {
                            self.focus = 1 - self.focus;
                            win::invalidate(hwnd);
                        }
                        VK_RETURN | VK_SPACE => self.press(hwnd, self.focus),
                        VK_ESCAPE => {
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => return None,
                    }
                    Some(LRESULT(0))
                }
                WM_DESTROY => {
                    OPEN.with(|o| o.set(0));
                    None
                }
                _ => None,
            }
        }
    }
}

pub fn show() {
    let existing = OPEN.with(|o| o.get());
    if existing != 0 {
        win::force_foreground(HWND(existing as *mut _));
        return;
    }
    let c = util::cursor_pos();
    let mon = capture::monitor_at(&capture::monitors(), c.x, c.y);
    let s = mon.scale();
    let style = WS_CAPTION | WS_SYSMENU;
    let mut r = RECT { left: 0, top: 0, right: (560.0 * s) as i32, bottom: (560.0 * s) as i32 };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), mon.dpi);
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let hwnd = win::create("SnipWelcome", WINDOW_EX_STYLE(0), style, "Welcome to Snip", mon.work.x + (mon.work.w - w) / 2, mon.work.y + (mon.work.h - h) / 2, w, h, None, Welcome { hover: None, focus: 1, rt: None });
    theme::style_window(hwnd, &theme::current());
    OPEN.with(|o| o.set(hwnd.0 as isize));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    win::force_foreground(hwnd);
}

/// Shows the card the first time Snip runs.
pub fn show_once() {
    if util::reg_get_dword(util::SNIP_KEY, "Welcomed") != Some(1) {
        util::reg_set_dword(util::SNIP_KEY, "Welcomed", 1);
        show();
    }
}
