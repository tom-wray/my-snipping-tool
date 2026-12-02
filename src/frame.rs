//! A thin accent-coloured frame around an area of the screen (for the countdown and while
//! recording). It's made of four solid strips just outside the area, so it shows reliably on
//! every PC, and the strips are excluded from screen capture so they never appear in results.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::theme;
use crate::util::Rect;
use crate::win::{self, Handler};

const WM_MOVE_FRAME: u32 = WM_APP + 1;

struct Strip {
    /// The other three strips (only on the first one, which owns them).
    others: Vec<HWND>,
    border: i32,
}

/// (x, y, w, h) of the four strips around `area`.
fn strips(area: Rect, b: i32) -> [(i32, i32, i32, i32); 4] {
    let g = b + 1;
    [
        (area.x - g, area.y - g, area.w + 2 * g, b),
        (area.x - g, area.bottom() + 1, area.w + 2 * g, b),
        (area.x - g, area.y - g, b, area.h + 2 * g),
        (area.right() + 1, area.y - g, b, area.h + 2 * g),
    ]
}

impl Handler for Strip {
    fn msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    let c = theme::current().accent;
                    let cref = ((c.b * 255.0) as u32) << 16 | ((c.g * 255.0) as u32) << 8 | (c.r * 255.0) as u32;
                    let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(cref));
                    FillRect(dc, &ps.rcPaint, brush);
                    let _ = DeleteObject(brush.into());
                    let _ = EndPaint(hwnd, &ps);
                    Some(LRESULT(0))
                }
                WM_ERASEBKGND => Some(LRESULT(1)),
                WM_NCHITTEST => Some(LRESULT(HTTRANSPARENT as isize)),
                WM_MOVE_FRAME => {
                    let (x, y) = ((wp.0 as i64) as i32, (lp.0 as i64) as i32);
                    // This is the top strip: its width is the area's width plus the gaps.
                    let w = win::client_size(hwnd).0 - 2 * (self.border + 1);
                    let area = Rect::new(x, y, w, self.area_h());
                    let pos = strips(area, self.border);
                    let all: Vec<HWND> = std::iter::once(hwnd).chain(self.others.iter().copied()).collect();
                    for (wnd, (sx, sy, sw, sh)) in all.iter().zip(pos) {
                        let _ = SetWindowPos(*wnd, None, sx, sy, sw, sh, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    Some(LRESULT(0))
                }
                WM_DESTROY => {
                    for o in &self.others {
                        let _ = DestroyWindow(*o);
                    }
                    None
                }
                _ => None,
            }
        }
    }
}

impl Strip {
    /// Area height, recovered from the left strip's height.
    fn area_h(&self) -> i32 {
        self.others.get(1).map(|l| win::client_size(*l).1 - 2 * (self.border + 1)).unwrap_or(0)
    }
}

fn border(area: Rect) -> i32 {
    let s = capture::monitor_at(&capture::monitors(), area.x + area.w / 2, area.y + area.h / 2).scale();
    (2.0 * s).round().max(2.0) as i32
}

/// Shows a frame just outside `area`. Destroying the returned window removes all of it.
pub fn show(area: Rect) -> HWND {
    let b = border(area);
    let pos = strips(area, b);
    let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let mut others = vec![];
    for &(x, y, w, h) in &pos[1..] {
        others.push(win::create("SnipFrame", ex, WS_POPUP, "", x, y, w, h, None, Strip { others: vec![], border: b }));
    }
    let (x, y, w, h) = pos[0];
    let first = win::create("SnipFrame", ex, WS_POPUP, "", x, y, w, h, None, Strip { others: others.clone(), border: b });
    for wnd in std::iter::once(first).chain(others) {
        unsafe {
            let _ = SetWindowDisplayAffinity(wnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(wnd, SW_SHOWNOACTIVATE);
        }
    }
    first
}

/// Moves the frame to follow an area with its top-left at (x, y). Safe from any thread.
pub fn move_to(frame: HWND, x: i32, y: i32) {
    unsafe {
        let _ = PostMessageW(Some(frame), WM_MOVE_FRAME, WPARAM(x as i64 as usize), LPARAM(y as i64 as isize));
    }
}
