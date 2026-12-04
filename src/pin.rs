//! A capture pinned on top of other windows. Drag to move, scroll to zoom, Ctrl+scroll for
//! transparency, double-click or Esc to close, right-click for more.

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, ID2D1HwndRenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::clipboard;
use crate::gfx::{self, rf, Painter};
use crate::image::Image;
use crate::save;
use crate::theme::{self, rgba};
use crate::toast::{self, Badge};
use crate::util;
use crate::win::{self, Handler};

struct Pin {
    img: Image,
    zoom: f32,
    alpha: u8,
    rt: Option<ID2D1HwndRenderTarget>,
    bmp: Option<ID2D1Bitmap>,
}

const CMD_COPY: usize = 1;
const CMD_SAVE: usize = 2;
const CMD_EDIT: usize = 3;
const CMD_CLOSE: usize = 4;
const CMD_RESET: usize = 5;
const CMD_OPACITY: usize = 10; // +0..3

impl Pin {
    fn paint(&mut self, hwnd: HWND) {
        let (w, h) = win::client_size(hwnd);
        if self.rt.is_none() {
            if let Ok(rt) = gfx::hwnd_target(hwnd, w as u32, h as u32) {
                self.bmp = gfx::bitmap(&rt, &self.img).ok();
                self.rt = Some(rt);
            }
        }
        let Some(rt) = self.rt.clone() else { return };
        let Ok(p) = Painter::new(&rt) else { return };
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&theme::rgb(0x808080)));
            if let Some(b) = &self.bmp {
                let interp = if self.zoom >= 1.0 { D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
                rt.DrawBitmap(b, Some(&rf(0.0, 0.0, w as f32, h as f32)), 1.0, interp, None);
            }
            p.stroke(gfx::inset(rf(0.0, 0.0, w as f32, h as f32), 0.5), rgba(0x808080, 0.6), 1.0);
            if rt.EndDraw(None, None).is_err() {
                // Device lost: rebuild the target and bitmap on the next paint.
                self.rt = None;
                self.bmp = None;
                win::invalidate(hwnd);
            }
        }
    }

    fn resize_to_zoom(&mut self, hwnd: HWND, anchor: POINT) {
        unsafe {
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let ow = (r.right - r.left).max(1) as f32;
            let oh = (r.bottom - r.top).max(1) as f32;
            let nw = (self.img.w as f32 * self.zoom).round().max(24.0);
            let nh = (self.img.h as f32 * self.zoom).round().max(24.0);
            // Keep the point under the cursor fixed.
            let fx = (anchor.x - r.left) as f32 / ow;
            let fy = (anchor.y - r.top) as f32 / oh;
            let nx = anchor.x as f32 - fx * nw;
            let ny = anchor.y as f32 - fy * nh;
            // WM_SIZE resizes the render target to whatever size the window actually gets.
            let _ = SetWindowPos(hwnd, None, nx as i32, ny as i32, nw as i32, nh as i32, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        win::invalidate(hwnd);
    }

    fn set_alpha(&mut self, hwnd: HWND, a: u8) {
        self.alpha = a.max(40);
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), self.alpha, LWA_ALPHA);
        }
    }

    fn menu(&mut self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let add = |id: usize, text: &str, flags: MENU_ITEM_FLAGS| {
                let _ = AppendMenuW(m, MF_STRING | flags, id, &util::hstr(text));
            };
            add(CMD_COPY, "Copy\tCtrl+C", MF_ENABLED);
            add(CMD_SAVE, "Save as…\tCtrl+S", MF_ENABLED);
            add(CMD_EDIT, "Open in editor\tE", MF_ENABLED);
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            add(CMD_RESET, "Actual size\t0", MF_ENABLED);
            for (i, pct) in [100u8, 80, 60, 40].iter().enumerate() {
                let a = (*pct as u32 * 255 / 100) as u8;
                let checked = if (self.alpha as i32 - a as i32).abs() < 8 { MF_CHECKED } else { MF_UNCHECKED };
                add(CMD_OPACITY + i, &format!("Opacity {pct}%"), checked);
            }
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            add(CMD_CLOSE, "Close\tEsc", MF_ENABLED);
            let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, hwnd, None);
            let _ = DestroyMenu(m);
            self.command(hwnd, cmd.0 as usize);
        }
    }

    fn command(&mut self, hwnd: HWND, cmd: usize) {
        match cmd {
            CMD_COPY => {
                if clipboard::set_image(hwnd, &self.img) {
                    toast::show("Copied to clipboard", "", Badge::Check, None);
                }
            }
            CMD_SAVE => {
                if let Some(p) = save::save_as(hwnd, &self.img) {
                    toast::show("Saved", &p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), Badge::Check, Some(p));
                }
            }
            CMD_EDIT => {
                crate::editor::open(self.img.clone(), None);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            CMD_RESET => {
                self.zoom = 1.0;
                self.resize_to_zoom(hwnd, util::cursor_pos());
            }
            CMD_CLOSE => unsafe {
                let _ = DestroyWindow(hwnd);
            },
            c if (CMD_OPACITY..CMD_OPACITY + 4).contains(&c) => {
                let pct = [100u32, 80, 60, 40][c - CMD_OPACITY];
                self.set_alpha(hwnd, (pct * 255 / 100) as u8);
            }
            _ => {}
        }
    }
}

impl Handler for Pin {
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
                WM_SIZE => {
                    if let Some(rt) = &self.rt {
                        let (w, h) = win::client_size(hwnd);
                        let _ = rt.Resize(&D2D_SIZE_U { width: w.max(1) as u32, height: h.max(1) as u32 });
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                // The whole pin acts as a title bar, so it can be dragged anywhere.
                WM_NCHITTEST => Some(LRESULT(HTCAPTION as isize)),
                WM_NCLBUTTONDBLCLK => {
                    let _ = DestroyWindow(hwnd);
                    Some(LRESULT(0))
                }
                WM_NCRBUTTONUP | WM_CONTEXTMENU => {
                    let (x, y) = util::lparam_point(lp);
                    self.menu(hwnd, x, y);
                    Some(LRESULT(0))
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
                    if win::ctrl() {
                        let a = (self.alpha as f32 + delta * 20.0).clamp(40.0, 255.0) as u8;
                        self.set_alpha(hwnd, a);
                    } else {
                        self.zoom = (self.zoom * 1.1f32.powf(delta)).clamp(0.1, 8.0);
                        let (x, y) = util::lparam_point(lp);
                        self.resize_to_zoom(hwnd, POINT { x, y });
                    }
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    let vk = VIRTUAL_KEY(wp.0 as u16);
                    match vk {
                        VK_ESCAPE => {
                            let _ = DestroyWindow(hwnd);
                        }
                        _ if win::ctrl() && vk.0 == b'C' as u16 => self.command(hwnd, CMD_COPY),
                        _ if win::ctrl() && vk.0 == b'S' as u16 => self.command(hwnd, CMD_SAVE),
                        _ if vk.0 == b'E' as u16 => self.command(hwnd, CMD_EDIT),
                        _ if vk.0 == b'0' as u16 => self.command(hwnd, CMD_RESET),
                        _ => return None,
                    }
                    Some(LRESULT(0))
                }
                WM_DPICHANGED => Some(LRESULT(0)), // keep the pixel size; a pin shows real pixels
                _ => None,
            }
        }
    }
}

/// Pins an image. `at` is the top-left corner on the desktop (where it was captured).
pub fn open(img: Image, at: Option<(i32, i32)>) {
    let (w, h) = (img.w.max(24), img.h.max(24));
    let (x, y) = at.unwrap_or_else(|| {
        let c = util::cursor_pos();
        let m = capture::monitor_at(&capture::monitors(), c.x, c.y);
        (m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2)
    });
    let pin = Pin { img, zoom: 1.0, alpha: 255, rt: None, bmp: None };
    let hwnd = win::create("SnipPin", WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED, WS_POPUP, "Snip pin", x, y, w, h, None, pin);
    theme::style_popup(hwnd, true);
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}
