//! The full-screen selection overlay.
//!
//! The screen is frozen the moment the hotkey is pressed and shown in one window that covers
//! every monitor. You then drag an area, click a window, click a monitor or draw a freeform
//! shape. A magnifier shows the exact pixel and colour under the cursor.

use std::cell::Cell;
use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, UpdateWindow, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture::{self, Monitor, WinInfo};
use crate::gfx::{self, rf, Align, Painter};
use crate::icons::{self, Icon};
use crate::image::Image;
use crate::theme::{self, rgba};
use crate::util::{self, Rect};
use crate::win::{self, Handler};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purpose {
    /// A normal screenshot (opens the editor or copies).
    Capture,
    /// Copy the text inside the selection.
    Text,
    /// Copy the colour of one pixel.
    Color,
    /// Pick the area for a scrolling capture.
    Scroll,
    /// Pick the area for a screen recording.
    Record,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Region,
    Freeform,
    Window,
    Screen,
}

pub struct Selection {
    pub image: Image,
    /// The window that was clicked to make this selection (as a raw handle), or 0.
    pub window: isize,
    /// Ctrl was held when the selection was made: do the opposite of the after-capture
    /// setting (by default, copy to the clipboard without opening the editor).
    pub flip: bool,
    /// Where it was on the virtual desktop.
    pub rect: Rect,
}

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    /// The overlay window is kept (hidden) between captures so it appears instantly.
    static WINDOW: Cell<isize> = const { Cell::new(0) };
}

/// Replaces the overlay state for a new capture (lparam: a boxed `Overlay`).
const WM_RESET: u32 = WM_APP + 20;
/// Creates the render target ahead of the first capture.
const WM_PREPARE: u32 = WM_APP + 21;

/// Which part of an adjustable selection is being dragged.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Handle {
    Move,
    /// Edges: (left, top, right, bottom) flags.
    Edge(bool, bool, bool, bool),
}

pub fn is_active() -> bool {
    ACTIVE.with(|a| a.get())
}

struct Tile {
    rect: Rect,
    bmp: ID2D1Bitmap,
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    /// Screenshot or video, the two main kinds of capture.
    Kind(Purpose),
    Mode(Mode),
    AllScreens,
    /// Dropdown with freeform, the other capture types (text, colour, scrolling) and timers.
    Menu,
    /// Recording options (webcam, sound, microphone), shown when recording.
    Rec(crate::record::RecOption),
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum MenuItem {
    Freeform,
    Purpose(Purpose),
    Delay(u32),
}

/// Rows before this index are capture types; the rest are timers.
const MENU_TYPES: usize = 4;

const MENU: [MenuItem; 7] = [
    MenuItem::Freeform,
    MenuItem::Purpose(Purpose::Text),
    MenuItem::Purpose(Purpose::Color),
    MenuItem::Purpose(Purpose::Scroll),
    MenuItem::Delay(3),
    MenuItem::Delay(5),
    MenuItem::Delay(10),
];

fn purpose_icon(p: Purpose) -> Icon {
    match p {
        Purpose::Capture => Icon::Camera,
        Purpose::Text => Icon::Ocr,
        Purpose::Color => Icon::Eyedropper,
        Purpose::Scroll => Icon::Scroll,
        Purpose::Record => Icon::Record,
    }
}

struct Overlay {
    purpose: Purpose,
    mode: Mode,
    shot: Image,
    origin: (i32, i32),
    mons: Vec<Monitor>,
    wins: Vec<WinInfo>,
    home: Monitor,
    rt: Option<ID2D1HwndRenderTarget>,
    tiles: Vec<Tile>,
    mouse: (i32, i32),
    down: Option<(i32, i32)>,
    sel: Option<Rect>,
    lasso: Vec<(f32, f32)>,
    hover_win: Option<Rect>,
    hover_btn: Option<usize>,
    /// Cursor is anywhere over the toolbar, including the gaps between buttons.
    in_bar: bool,
    menu_open: bool,
    menu_hover: Option<usize>,
    /// Timer: capture this many seconds after the area is chosen.
    delay: Option<u32>,
    magnifier: bool,
    done: bool,
    /// The selection is waiting to be adjusted and confirmed.
    adjust: bool,
    /// Dragging a handle: which one, where the drag started, the rect at that moment.
    edit: Option<(Handle, (i32, i32), Rect)>,
    /// New screenshot that still has to be uploaded to the GPU.
    tiles_dirty: bool,
    /// Handle of the window chosen by clicking it (for recording that follows it).
    picked: Option<isize>,
    /// When the hotkey was handled, and how long the screen copy took (for the log).
    started: std::time::Instant,
    grab_ms: f64,
    logged: bool,
}

const TILE: i32 = 4096;

impl Overlay {
    fn new(purpose: Purpose, mode: Mode, shot: Image, origin: (i32, i32), mons: Vec<Monitor>, wins: Vec<WinInfo>, home: Monitor) -> Self {
        Overlay {
            purpose,
            mode,
            shot,
            origin,
            mons,
            wins,
            home,
            rt: None,
            tiles: vec![],
            mouse: (0, 0),
            down: None,
            sel: None,
            lasso: vec![],
            hover_win: None,
            hover_btn: None,
            in_bar: false,
            menu_open: false,
            menu_hover: None,
            delay: None,
            magnifier: false,
            done: false,
            adjust: false,
            edit: None,
            tiles_dirty: true,
            picked: None,
            started: std::time::Instant::now(),
            grab_ms: 0.0,
            logged: false,
        }
    }

    fn scale(&self) -> f32 {
        self.home.scale()
    }

    fn to_client(&self, r: Rect) -> Rect {
        r.offset(-self.origin.0, -self.origin.1)
    }

    fn buttons(&self) -> Vec<Btn> {
        use Mode::*;
        let mut v = vec![Btn::Kind(Purpose::Capture), Btn::Kind(Purpose::Record)];
        v.extend(match self.purpose {
            Purpose::Capture => vec![Btn::Mode(Region), Btn::Mode(Window), Btn::Mode(Screen), Btn::AllScreens],
            Purpose::Text => vec![Btn::Mode(Region), Btn::Mode(Window), Btn::Mode(Screen)],
            Purpose::Scroll => vec![Btn::Mode(Region), Btn::Mode(Window)],
            Purpose::Record => {
                let mut v = vec![Btn::Mode(Region), Btn::Mode(Window), Btn::Mode(Screen)];
                v.extend(crate::record::REC_OPTIONS.iter().map(|o| Btn::Rec(*o)));
                v
            }
            Purpose::Color => vec![],
        });
        v.push(Btn::Menu);
        v.push(Btn::Close);
        v
    }

    fn has_mode(&self, m: Mode) -> bool {
        // Freeform lives in the dropdown rather than on the bar.
        (m == Mode::Freeform && matches!(self.purpose, Purpose::Capture | Purpose::Text)) || self.buttons().contains(&Btn::Mode(m))
    }

    fn set_purpose(&mut self, hwnd: HWND, p: Purpose) {
        self.purpose = p;
        if !self.has_mode(self.mode) {
            self.mode = Mode::Region;
        }
        self.lasso.clear();
        self.menu_open = false;
        // Also leaves adjust mode, which would otherwise swallow Esc with no selection.
        self.cancel_adjust(hwnd);
    }

    /// Drops the adjustable selection (and any handle drag) so a new one can be made.
    fn cancel_adjust(&mut self, hwnd: HWND) {
        if self.edit.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.adjust = false;
        self.sel = None;
        self.update_hover();
        win::invalidate(hwnd);
    }

    /// The dropdown panel and its rows, below the Menu button.
    fn menu_rects(&self) -> (D2D_RECT_F, Vec<(MenuItem, D2D_RECT_F)>) {
        let s = self.scale();
        let Some((_, b)) = self.button_rects().into_iter().find(|(b, _)| *b == Btn::Menu) else {
            return (D2D_RECT_F::default(), vec![]);
        };
        let w = 280.0 * s;
        let row = 36.0 * s;
        let sep = 9.0 * s;
        let m = self.to_client(self.home.rect);
        let x = b.left.min(m.right() as f32 - w - 8.0 * s);
        let top = b.bottom + 10.0 * s;
        let mut y = top + 4.0 * s;
        let mut rows = vec![];
        for (i, it) in MENU.iter().enumerate() {
            if i == MENU_TYPES {
                y += sep;
            }
            rows.push((*it, rf(x + 4.0 * s, y, w - 8.0 * s, row)));
            y += row;
        }
        (rf(x, top, w, y + 4.0 * s - top), rows)
    }

    /// Toolbar button rectangles in client coordinates.
    fn button_rects(&self) -> Vec<(Btn, D2D_RECT_F)> {
        let btns = self.buttons();
        if btns.is_empty() {
            return vec![];
        }
        let s = self.scale();
        let size = 40.0 * s;
        let menu_w = 56.0 * s;
        let pad = 4.0 * s;
        let gap = 9.0 * s; // room for a divider
        let width = |b: &Btn| if *b == Btn::Menu { menu_w } else { size };
        // Dividers go before the Menu button (when there are mode buttons) and before Close.
        let gap_before = |i: usize, b: &Btn| match b {
            Btn::Menu => i > 0,
            Btn::Mode(Mode::Region) => true,
            Btn::Rec(crate::record::RecOption::Webcam) => true,
            Btn::Close => true,
            _ => false,
        };
        let total: f32 = btns.iter().enumerate().map(|(i, b)| width(b) + if gap_before(i, b) { gap } else { 0.0 }).sum::<f32>() + pad * 2.0;
        let m = self.to_client(self.home.rect);
        let mut x = m.x as f32 + (m.w as f32 - total) / 2.0 + pad;
        let y = m.y as f32 + 16.0 * s + pad;
        let mut out = vec![];
        for (i, b) in btns.into_iter().enumerate() {
            if gap_before(i, &b) {
                x += gap;
            }
            out.push((b, rf(x, y, width(&b), size)));
            x += width(&b);
        }
        out
    }

    fn toolbar_rect(&self) -> Option<D2D_RECT_F> {
        let r = self.button_rects();
        let s = self.scale();
        let first = r.first()?.1;
        let last = r.last()?.1;
        Some(D2D_RECT_F { left: first.left - 4.0 * s, top: first.top - 4.0 * s, right: last.right + 4.0 * s, bottom: last.bottom + 4.0 * s })
    }

    fn window_at(&self, x: i32, y: i32) -> Option<Rect> {
        let vx = x + self.origin.0;
        let vy = y + self.origin.1;
        self.wins.iter().find(|w| w.rect.contains(vx, vy)).map(|w| self.to_client(w.rect))
    }

    fn window_handle_at(&self, x: i32, y: i32) -> Option<isize> {
        let (vx, vy) = (x + self.origin.0, y + self.origin.1);
        self.wins.iter().find(|w| w.rect.contains(vx, vy)).map(|w| w.hwnd.0 as isize)
    }

    fn monitor_at_client(&self, x: i32, y: i32) -> Rect {
        let m = capture::monitor_at(&self.mons, x + self.origin.0, y + self.origin.1);
        self.to_client(m.rect)
    }

    /// Bottom edge of the monitor under `r`'s bottom edge, so things placed below `r` stay on
    /// screen when monitors have different heights.
    fn screen_bottom(&self, r: Rect) -> f32 {
        self.monitor_at_client(r.x + r.w / 2, r.bottom() - 1).bottom() as f32
    }

    fn update_hover(&mut self) {
        let (x, y) = self.mouse;
        self.hover_btn = self.button_rects().iter().position(|(_, r)| gfx::rect_contains(r, x as f32, y as f32));
        self.in_bar = self.toolbar_rect().map(|r| gfx::rect_contains(&r, x as f32, y as f32)).unwrap_or(false);
        self.menu_hover = None;
        if self.menu_open {
            let (panel, rows) = self.menu_rects();
            if gfx::rect_contains(&panel, x as f32, y as f32) {
                self.in_bar = true;
                self.menu_hover = rows.iter().position(|(_, r)| gfx::rect_contains(r, x as f32, y as f32));
            }
        }
        self.hover_win = None;
        if self.in_bar || self.down.is_some() || self.adjust {
            return;
        }
        match self.mode {
            Mode::Region | Mode::Window if self.purpose != Purpose::Color => {
                self.hover_win = self.window_at(x, y);
                if self.hover_win.is_none() && self.mode == Mode::Window {
                    self.hover_win = Some(self.monitor_at_client(x, y));
                }
            }
            Mode::Screen => self.hover_win = Some(self.monitor_at_client(x, y)),
            _ => {}
        }
    }

    fn finish(&mut self, hwnd: HWND, r: Rect, lasso: Option<Vec<(f32, f32)>>) {
        // Taken even if we bail out, so a later selection can't inherit it.
        let window = self.picked.take().unwrap_or(0);
        let r = r.intersect(&self.shot.bounds());
        if r.w < 2 || r.h < 2 {
            return;
        }
        let local = lasso.map(|poly| poly.iter().map(|&(x, y)| (x - r.x as f32, y - r.y as f32)).collect::<Vec<_>>());
        let area = r.offset(self.origin.0, self.origin.1);
        let flip = win::ctrl();
        let purpose = self.purpose;
        if let Some(secs) = self.delay.filter(|_| purpose != Purpose::Color) {
            // Timed: the area is captured live when the countdown ends.
            self.close(hwnd);
            crate::countdown::start(secs, purpose, area, local, flip, window);
            return;
        }
        if purpose == Purpose::Record && crate::settings::get().record_countdown {
            // A 3-2-1 so it's clear when recording begins.
            self.close(hwnd);
            crate::countdown::start(3, purpose, area, None, flip, window);
            return;
        }
        if purpose == Purpose::Record {
            // Recording needs the live screen, not the frozen one.
            self.close(hwnd);
            crate::on_selection(purpose, Selection { image: Image::new(0, 0), flip, rect: area, window });
            return;
        }
        let mut image = self.shot.crop(r);
        if let Some(local) = local {
            image.mask_polygon(&local);
        }
        let sel = Selection { image, flip, rect: area, window };
        self.close(hwnd);
        crate::on_selection(purpose, sel);
    }

    fn close(&mut self, hwnd: HWND) {
        if self.done {
            return;
        }
        self.done = true;
        self.adjust = false;
        self.edit = None;
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        ACTIVE.with(|a| a.set(false));
        // Keep the window and GPU resources for next time, but not the screenshot.
        self.shot = Image::new(0, 0);
        self.wins.clear();
    }

    /// Adjustable-selection handle under (x, y).
    fn handle_at(&self, x: i32, y: i32) -> Option<Handle> {
        let r = self.sel?;
        let g = (8.0 * self.scale()) as i32;
        let near = |a: i32, b: i32| (a - b).abs() <= g;
        let inside_x = x >= r.x - g && x <= r.right() + g;
        let inside_y = y >= r.y - g && y <= r.bottom() + g;
        if !(inside_x && inside_y) {
            return None;
        }
        let (l, t, rt, b) = (near(x, r.x), near(y, r.y), near(x, r.right()), near(y, r.bottom()));
        if l || t || rt || b {
            return Some(Handle::Edge(l, t, rt && !l, b && !t));
        }
        if r.contains(x, y) {
            return Some(Handle::Move);
        }
        None
    }

    /// The confirm and cancel buttons shown next to an adjustable selection.
    fn adjust_buttons(&self) -> Option<(D2D_RECT_F, D2D_RECT_F)> {
        if !self.adjust {
            return None;
        }
        let r = self.sel?;
        let s = self.scale();
        let (bw, bh, gap) = (100.0 * s, 32.0 * s, 8.0 * s);
        let total = bw + bh + gap;
        let mut x = r.right() as f32 - total;
        let mut y = r.bottom() as f32 + 10.0 * s;
        if y + bh > self.screen_bottom(r) - 4.0 {
            y = r.bottom() as f32 - bh - 10.0 * s;
            x -= 10.0 * s;
        }
        x = x.max(4.0);
        Some((rf(x, y, bw, bh), rf(x + bw + gap, y, bh, bh)))
    }

    fn adjust_cursor(&self, x: i32, y: i32) -> windows::core::PCWSTR {
        match self.handle_at(x, y) {
            Some(Handle::Move) => IDC_SIZEALL,
            Some(Handle::Edge(l, t, r, b)) => match (l || r, t || b) {
                (true, true) => {
                    if (l && t) || (r && b) {
                        IDC_SIZENWSE
                    } else {
                        IDC_SIZENESW
                    }
                }
                (true, false) => IDC_SIZEWE,
                _ => IDC_SIZENS,
            },
            None => IDC_CROSS,
        }
    }

    fn pick_color(&mut self, hwnd: HWND) {
        let (x, y) = self.mouse;
        if let Some(c) = self.shot.rgb_at(x, y) {
            self.close(hwnd);
            crate::on_color(c);
        }
    }

    fn press_button(&mut self, hwnd: HWND, b: Btn) {
        match b {
            Btn::Kind(p) => self.set_purpose(hwnd, p),
            Btn::Mode(m) => {
                self.mode = m;
                self.update_hover();
                win::invalidate(hwnd);
            }
            Btn::AllScreens => {
                let r = self.shot.bounds();
                self.finish(hwnd, r, None);
            }
            Btn::Menu => {
                self.menu_open = !self.menu_open;
                self.update_hover();
                win::invalidate(hwnd);
            }
            Btn::Rec(o) => {
                crate::record::set_option(o, !crate::record::option_on(o));
                win::invalidate(hwnd);
            }
            Btn::Close => self.close(hwnd),
        }
    }

    fn press_menu(&mut self, hwnd: HWND, it: MenuItem) {
        match it {
            MenuItem::Freeform => {
                if !matches!(self.purpose, Purpose::Capture | Purpose::Text) {
                    self.set_purpose(hwnd, Purpose::Capture);
                }
                self.mode = Mode::Freeform;
                self.menu_open = false;
                self.update_hover();
                win::invalidate(hwnd);
            }
            MenuItem::Purpose(p) => self.set_purpose(hwnd, p),
            MenuItem::Delay(secs) => {
                if self.purpose != Purpose::Color {
                    self.delay = if self.delay == Some(secs) { None } else { Some(secs) };
                    self.menu_open = false;
                    self.update_hover();
                    win::invalidate(hwnd);
                }
            }
        }
    }

    fn ensure_target(&mut self, hwnd: HWND) {
        let (w, h) = win::client_size(hwnd);
        if self.rt.is_none() {
            let Ok(rt) = gfx::hwnd_target(hwnd, w as u32, h as u32) else { return };
            self.rt = Some(rt);
            self.tiles.clear();
            self.tiles_dirty = true;
        }
        if !self.tiles_dirty || self.shot.w == 0 {
            return;
        }
        self.tiles_dirty = false;
        let rt = self.rt.clone().unwrap();
        unsafe {
            let ps = rt.GetPixelSize();
            if ps.width != w as u32 || ps.height != h as u32 {
                let _ = rt.Resize(&D2D_SIZE_U { width: w as u32, height: h as u32 });
            }
        }
        // Upload the frozen screen in tiles so very large desktops stay under the GPU's
        // maximum texture size. Same-sized tiles from last time are reused.
        let mut want = vec![];
        let mut ty = 0;
        while ty < self.shot.h {
            let mut tx = 0;
            let th = TILE.min(self.shot.h - ty);
            while tx < self.shot.w {
                want.push(Rect::new(tx, ty, TILE.min(self.shot.w - tx), th));
                tx += TILE;
            }
            ty += TILE;
        }
        let reuse = self.tiles.len() == want.len() && self.tiles.iter().zip(&want).all(|(t, r)| t.rect == *r);
        if !reuse {
            self.tiles.clear();
        }
        for (i, r) in want.iter().enumerate() {
            let off = ((r.y * self.shot.w + r.x) * 4) as usize;
            let src = self.shot.px[off..].as_ptr() as *const std::ffi::c_void;
            let pitch = self.shot.stride() as u32;
            unsafe {
                if reuse {
                    let _ = self.tiles[i].bmp.CopyFromMemory(None, src, pitch);
                } else {
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    if let Ok(bmp) = rt.CreateBitmap(D2D_SIZE_U { width: r.w as u32, height: r.h as u32 }, Some(src), pitch, &props) {
                        self.tiles.push(Tile { rect: *r, bmp });
                    }
                }
            }
        }
    }

    fn draw_shot(&self, rt: &ID2D1RenderTarget, opacity: f32) {
        for t in &self.tiles {
            let d = rf(t.rect.x as f32, t.rect.y as f32, t.rect.w as f32, t.rect.h as f32);
            unsafe { rt.DrawBitmap(&t.bmp, Some(&d), opacity, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        self.ensure_target(hwnd);
        let Some(rt) = self.rt.clone() else { return };
        let Ok(p) = Painter::new(&rt) else { return };
        let t = theme::current();
        let s = self.scale();
        let (mx, my) = self.mouse;
        unsafe {
            rt.BeginDraw();
            self.draw_shot(&p.rt, 1.0);
            let full = rf(0.0, 0.0, self.shot.w as f32, self.shot.h as f32);
            let dim = rgba(0x000000, if self.purpose == Purpose::Color { 0.0 } else { 0.42 });
            p.fill(full, dim);

            // The bright (selected or hovered) part.
            let mut bright: Option<Rect> = None;
            if let Some(sel) = self.sel {
                bright = Some(sel);
            } else if self.lasso.len() > 2 {
                if let Some(g) = gfx::path(&self.lasso, true, true) {
                    let params = D2D1_LAYER_PARAMETERS {
                        contentBounds: D2D_RECT_F { left: -1e7, top: -1e7, right: 1e7, bottom: 1e7 },
                        geometricMask: ManuallyDrop::new(Some(g.clone().into())),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: gfx::identity(),
                        opacity: 1.0,
                        opacityBrush: ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS_NONE,
                    };
                    p.rt.PushLayer(&params, None);
                    self.draw_shot(&p.rt, 1.0);
                    p.rt.PopLayer();
                    let _ = ManuallyDrop::into_inner(params.geometricMask);
                    p.geom_stroke(&g, t.accent, 2.0 * s, Some(&gfx::round_style()));
                }
            } else if let Some(w) = self.hover_win {
                bright = Some(w);
            }
            if let Some(b) = bright {
                let r = rf(b.x as f32, b.y as f32, b.w as f32, b.h as f32);
                p.rt.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
                self.draw_shot(&p.rt, 1.0);
                p.rt.PopAxisAlignedClip();
                let bw = if self.sel.is_some() { 1.5 * s } else { 2.0 * s };
                p.stroke(gfx::inset(r, -bw / 2.0), t.accent, bw);
                if self.sel.is_some() {
                    self.draw_handles(&p, r, &t);
                }
                // Size label.
                let label = format!("{} × {}", b.w, b.h);
                let (tw, _) = gfx::measure(&label, 12.0 * s, 600);
                let lw = tw + 16.0 * s;
                let lh = 24.0 * s;
                let mut ly = r.bottom + 8.0 * s;
                if ly + lh > self.screen_bottom(b) - 4.0 {
                    // No room below: put it just inside the top edge.
                    ly = r.top + 8.0 * s;
                }
                let lx = r.left.max(4.0).min(self.shot.w as f32 - lw - 4.0);
                p.round(rf(lx, ly, lw, lh), 6.0 * s, rgba(0x1F1F1F, 0.92));
                p.text(&label, rf(lx, ly, lw, lh), 12.0 * s, 600, theme::rgb(0xFFFFFF), Align::Center);
            }

            // Confirm / cancel buttons for an adjustable selection.
            if let Some((ok, cancel)) = self.adjust_buttons() {
                let hover = |r: &D2D_RECT_F| gfx::rect_contains(r, mx as f32, my as f32);
                p.panel(ok, 6.0 * s, if hover(&ok) { theme::with_alpha(t.accent, 0.9) } else { t.accent }, rgba(0, 0.0), 6.0 * s);
                icons::draw(&p, Icon::Check, ok.left + 18.0 * s, (ok.top + ok.bottom) / 2.0, 14.0 * s, t.on_accent);
                p.text("Capture", rf(ok.left + 30.0 * s, ok.top, ok.right - ok.left - 36.0 * s, ok.bottom - ok.top), 13.0 * s, 600, t.on_accent, Align::Center);
                p.panel(cancel, 6.0 * s, if hover(&cancel) { t.hover } else { t.surface }, t.surface_border, 6.0 * s);
                icons::draw(&p, Icon::Close, (cancel.left + cancel.right) / 2.0, (cancel.top + cancel.bottom) / 2.0, 12.0 * s, t.text);
            }

            // Crosshair guides on the monitor under the cursor while choosing an area.
            if self.down.is_none() && !self.adjust && matches!(self.mode, Mode::Region | Mode::Freeform) && !self.in_bar && self.purpose != Purpose::Color {
                let m = self.monitor_at_client(mx, my);
                let c = rgba(0xFFFFFF, 0.35);
                p.line(m.x as f32, my as f32 + 0.5, m.right() as f32, my as f32 + 0.5, c, 1.0);
                p.line(mx as f32 + 0.5, m.y as f32, mx as f32 + 0.5, m.bottom() as f32, c, 1.0);
            }

            self.draw_toolbar(&p, &t);
            let magnify = !self.in_bar && (!self.adjust || matches!(self.edit, Some((Handle::Edge(..), _, _))));
            if (self.magnifier || self.purpose == Purpose::Color) && magnify {
                self.draw_magnifier(&p, &t);
            }
            self.draw_hint(&p);
            self.draw_menu(&p, &t);
            if rt.EndDraw(None, None).is_err() {
                // The device was lost: recreate everything and paint again.
                self.rt = None;
                self.tiles.clear();
                if !self.done {
                    win::invalidate(hwnd);
                }
            }
        }
        if !self.logged {
            self.logged = true;
            crate::info!(
                "overlay drawn {:.0} ms after the hotkey (screen copy {:.0} ms, {}x{})",
                self.started.elapsed().as_secs_f64() * 1000.0,
                self.grab_ms,
                self.shot.w,
                self.shot.h
            );
        }
    }

    fn draw_handles(&self, p: &Painter, r: D2D_RECT_F, t: &theme::Theme) {
        let s = self.scale();
        let rad = 4.0 * s;
        let cx = (r.left + r.right) / 2.0;
        let cy = (r.top + r.bottom) / 2.0;
        for (x, y) in [(r.left, r.top), (cx, r.top), (r.right, r.top), (r.left, cy), (r.right, cy), (r.left, r.bottom), (cx, r.bottom), (r.right, r.bottom)] {
            p.ellipse(x, y, rad, rad, theme::rgb(0xFFFFFF));
            p.ellipse_stroke(x, y, rad, rad, t.accent, 1.5 * s);
        }
    }

    fn draw_toolbar(&self, p: &Painter, t: &theme::Theme) {
        let Some(bar) = self.toolbar_rect() else { return };
        let s = self.scale();
        p.panel(bar, 8.0 * s, t.surface, t.surface_border, 10.0 * s);
        for (i, (b, r)) in self.button_rects().into_iter().enumerate() {
            let active = matches!(b, Btn::Mode(m) if m == self.mode) || matches!(b, Btn::Kind(k) if k == self.purpose) || (b == Btn::Menu && self.menu_open);
            let inner = gfx::inset(r, 2.0 * s);
            if active {
                p.round(inner, 4.0 * s, t.selected);
            } else if self.hover_btn == Some(i) {
                p.round(inner, 4.0 * s, t.hover);
            }
            if let Btn::Rec(o) = b {
                if o == crate::record::RecOption::Webcam {
                    let x = r.left - 4.5 * s;
                    p.line(x, r.top + 8.0 * s, x, r.bottom - 8.0 * s, t.divider, 1.0);
                }
                crate::record::draw_option(p, t, o, r, self.hover_btn == Some(i), s);
                continue;
            }
            if b == Btn::Close || (b == Btn::Menu && i > 0) {
                let x = r.left - 4.5 * s;
                p.line(x, r.top + 8.0 * s, x, r.bottom - 8.0 * s, t.divider, 1.0);
            }
            if b == Btn::Menu {
                let cy = (r.top + r.bottom) / 2.0;
                // Shows what's chosen from the dropdown, or "more" when nothing is.
                let (icon, col) = match self.purpose {
                    Purpose::Text | Purpose::Color | Purpose::Scroll => (purpose_icon(self.purpose), t.accent),
                    _ if self.mode == Mode::Freeform => (Icon::Freeform, t.accent),
                    _ => (Icon::More, t.text),
                };
                icons::draw(p, icon, r.left + 20.0 * s, cy, 16.0 * s, col);
                icons::draw(p, Icon::ChevronDown, r.right - 15.0 * s, cy, 10.0 * s, t.text_dim);
                if let Some(d) = self.delay {
                    // A small badge showing the timer is on.
                    let (bx, by, br) = (r.left + 29.0 * s, r.top + 10.0 * s, 7.5 * s);
                    p.ellipse(bx, by, br, br, t.accent);
                    p.text(&d.to_string(), rf(bx - br, by - br, 2.0 * br, 2.0 * br), 9.5 * s, 700, t.on_accent, Align::Center);
                }
                continue;
            }
            let icon = match b {
                Btn::Kind(k) => purpose_icon(k),
                Btn::Mode(Mode::Region) => Icon::Rect,
                Btn::Mode(Mode::Freeform) => Icon::Freeform,
                Btn::Mode(Mode::Window) => Icon::Window,
                Btn::Mode(Mode::Screen) => Icon::Screen,
                Btn::AllScreens => Icon::AllScreens,
                Btn::Close => Icon::Close,
                Btn::Menu => Icon::ChevronDown,
                Btn::Rec(o) => crate::record::option_icon(o),
            };
            let col = if active { t.accent } else { t.text };
            icons::draw(p, icon, (r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0, 16.0 * s, col);
            if active {
                let w = 16.0 * s;
                let cx = (r.left + r.right) / 2.0;
                p.round(rf(cx - w / 2.0, r.bottom - 5.0 * s, w, 3.0 * s), 1.5 * s, t.accent);
            }
        }
        // Tooltip for the hovered button.
        if let Some(i) = self.hover_btn.filter(|_| !self.menu_open) {
            let (b, r) = self.button_rects()[i];
            let tip = match b {
                Btn::Kind(Purpose::Record) => "Record video  (V)",
                Btn::Kind(_) => "Screenshot  (X)",
                Btn::Mode(Mode::Region) => "Rectangle  (R)",
                Btn::Mode(Mode::Freeform) => "Freeform  (F)",
                Btn::Mode(Mode::Window) => "Window  (W)",
                Btn::Mode(Mode::Screen) => "Full screen  (S)",
                Btn::AllScreens => "All screens  (A)",
                Btn::Menu => "Freeform, copy text, colour, scrolling and timers",
                Btn::Rec(o) => crate::record::option_tip(o),
                Btn::Close => "Close  (Esc)",
            };
            let (tw, _) = gfx::measure(tip, 12.0 * s, 400);
            let w = tw + 18.0 * s;
            let h = 28.0 * s;
            let x = (r.left + r.right) / 2.0 - w / 2.0;
            let y = bar.bottom + 8.0 * s;
            p.panel(rf(x, y, w, h), 6.0 * s, t.surface, t.surface_border, 6.0 * s);
            p.text(tip, rf(x, y, w, h), 12.0 * s, 400, t.text, Align::Center);
        }
    }

    fn draw_menu(&self, p: &Painter, t: &theme::Theme) {
        if !self.menu_open {
            return;
        }
        let s = self.scale();
        let st = crate::settings::get();
        let (panel, rows) = self.menu_rects();
        p.panel(panel, 8.0 * s, t.surface, t.surface_border, 12.0 * s);
        for (i, (it, r)) in rows.iter().enumerate() {
            let (icon, label, key) = match it {
                MenuItem::Freeform => (Icon::Freeform, "Freeform area".to_string(), "F".to_string()),
                MenuItem::Purpose(Purpose::Capture) => (Icon::Camera, "Screenshot".to_string(), st.hk_region.clone()),
                MenuItem::Purpose(Purpose::Text) => (Icon::Ocr, "Copy text".to_string(), st.hk_ocr.clone()),
                MenuItem::Purpose(Purpose::Color) => (Icon::Eyedropper, "Pick a colour".to_string(), st.hk_color.clone()),
                MenuItem::Purpose(Purpose::Scroll) => (Icon::Scroll, "Scrolling capture".to_string(), st.hk_scroll.clone()),
                MenuItem::Purpose(Purpose::Record) => (Icon::Record, "Record video".to_string(), st.hk_record.clone()),
                MenuItem::Delay(n) => (Icon::Timer, format!("{n} second timer"), String::new()),
            };
            let current = match it {
                MenuItem::Freeform => self.mode == Mode::Freeform,
                MenuItem::Purpose(pp) => *pp == self.purpose,
                MenuItem::Delay(n) => self.delay == Some(*n),
            };
            let disabled = matches!(it, MenuItem::Delay(_)) && self.purpose == Purpose::Color;
            if current {
                p.round(*r, 4.0 * s, t.selected);
                p.round(rf(r.left, r.top + 10.0 * s, 3.0 * s, r.bottom - r.top - 20.0 * s), 1.5 * s, t.accent);
            } else if self.menu_hover == Some(i) {
                p.round(*r, 4.0 * s, t.hover);
            }
            let cy = (r.top + r.bottom) / 2.0;
            let fg = if disabled { theme::with_alpha(t.text, 0.35) } else { t.text };
            icons::draw(p, icon, r.left + 20.0 * s, cy, 16.0 * s, if current { t.accent } else { fg });
            p.text(&label, rf(r.left + 40.0 * s, r.top, 150.0 * s, r.bottom - r.top), 13.0 * s, 400, fg, Align::Left);
            if current && matches!(it, MenuItem::Delay(_)) {
                icons::draw(p, Icon::Check, r.right - 18.0 * s, cy, 14.0 * s, t.accent);
            }
            p.text(&key, rf(r.right - 120.0 * s, r.top, 110.0 * s, r.bottom - r.top), 11.5 * s, 400, t.text_dim, Align::Right);
            if i + 1 == MENU_TYPES {
                let y = r.bottom + 4.5 * s;
                p.line(panel.left + 1.0, y, panel.right - 1.0, y, t.divider, 1.0);
            }
        }
    }

    fn draw_hint(&self, p: &Painter) {
        if self.down.is_some() || self.in_bar || self.menu_open || self.edit.is_some() {
            return;
        }
        let s = self.scale();
        let base = match (self.purpose, self.mode) {
            _ if self.adjust => "Drag the edges or use the arrow keys (Ctrl resizes)  ·  Enter captures  ·  Esc starts again",
            (Purpose::Color, _) => "Click to copy a colour  ·  C copies  ·  arrow keys nudge  ·  Esc cancels",
            (Purpose::Scroll, _) => "Select the area to scroll  ·  Esc cancels",
            (Purpose::Text, _) => "Select the text to copy  ·  Esc cancels",
            (Purpose::Record, Mode::Window) => "Click the window to record  ·  Esc cancels",
            (Purpose::Record, Mode::Screen) => "Click the screen to record  ·  Esc cancels",
            (Purpose::Record, _) => "Select the area to record  ·  Esc cancels",
            (_, Mode::Region) => "Drag to select  ·  click a window  ·  {ctrl}  ·  Esc cancels",
            (_, Mode::Freeform) => "Draw around what you want  ·  {ctrl}  ·  Esc cancels",
            (_, Mode::Window) => "Click a window  ·  {ctrl}  ·  Esc cancels",
            (_, Mode::Screen) => "Click a screen  ·  {ctrl}  ·  Esc cancels",
        };
        // Ctrl does the opposite of the "after capturing" setting, so describe what it does now.
        let ctrl = if crate::settings::get().after_capture == crate::settings::AfterCapture::Clipboard {
            "hold Ctrl to open the editor"
        } else {
            "hold Ctrl to just copy"
        };
        let base = base.replace("{ctrl}", ctrl);
        let hint = match self.delay {
            Some(d) if self.purpose != Purpose::Color => format!("{d} s timer: choose the area, then get it ready  ·  {base}"),
            _ => base,
        };
        let hint = hint.as_str();
        let (tw, _) = gfx::measure(hint, 12.0 * s, 400);
        let w = tw + 24.0 * s;
        let h = 30.0 * s;
        let m = self.to_client(self.home.rect);
        let y = match self.toolbar_rect() {
            Some(b) => b.bottom + 10.0 * s,
            None => m.y as f32 + 24.0 * s,
        };
        let x = m.x as f32 + (m.w as f32 - w) / 2.0;
        p.round(rf(x, y, w, h), h / 2.0, rgba(0x1F1F1F, 0.85));
        p.text(hint, rf(x, y, w, h), 12.0 * s, 400, theme::rgba(0xFFFFFF, 0.9), Align::Center);
    }

    fn draw_magnifier(&self, p: &Painter, t: &theme::Theme) {
        let s = self.scale();
        let (mx, my) = self.mouse;
        let n = 15; // pixels across
        let cell = (8.0 * s).round();
        let size = n as f32 * cell;
        let info_h = 28.0 * s;
        let m = self.monitor_at_client(mx, my);
        let mut x = mx as f32 + 24.0 * s;
        let mut y = my as f32 + 24.0 * s;
        if x + size > m.right() as f32 - 4.0 {
            x = mx as f32 - 24.0 * s - size;
        }
        if y + size + info_h + 6.0 * s > m.bottom() as f32 - 4.0 {
            y = my as f32 - 24.0 * s - size - info_h - 6.0 * s;
        }
        let box_r = rf(x, y, size, size);
        // The n x n pixels around the cursor; parts off the screenshot stay black so the
        // centre is always the cursor.
        let mut full = Image::new(n, n);
        let src = Rect::new(mx - n / 2, my - n / 2, n, n);
        let vis = src.intersect(&self.shot.bounds());
        for y in vis.y..vis.bottom() {
            let si = ((y * self.shot.w + vis.x) * 4) as usize;
            let di = (((y - src.y) * n + vis.x - src.x) * 4) as usize;
            let len = vis.w as usize * 4;
            full.px[di..di + len].copy_from_slice(&self.shot.px[si..si + len]);
        }
        unsafe {
            p.panel(gfx::inset(box_r, -1.0), 8.0 * s, theme::rgb(0x000000), t.surface_border, 8.0 * s);
            let geo = gfx::d2d().CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: box_r, radiusX: 8.0 * s, radiusY: 8.0 * s });
            if let (Ok(bmp), Ok(geo)) = (gfx::bitmap(&p.rt, &full), geo) {
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: box_r,
                    geometricMask: ManuallyDrop::new(Some(geo.into())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: gfx::identity(),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                p.rt.PushLayer(&params, None);
                p.rt.DrawBitmap(&bmp, Some(&box_r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                let grid = rgba(0x000000, 0.12);
                for i in 1..n {
                    let o = i as f32 * cell;
                    p.line(x + o, y, x + o, y + size, grid, 1.0);
                    p.line(x, y + o, x + size, y + o, grid, 1.0);
                }
                p.rt.PopLayer();
                let _ = ManuallyDrop::into_inner(params.geometricMask);
            }
            let c0 = (n / 2) as f32 * cell;
            p.stroke(rf(x + c0 - 1.0, y + c0 - 1.0, cell + 2.0, cell + 2.0), theme::rgb(0x000000), 1.0);
            p.stroke(rf(x + c0, y + c0, cell, cell), theme::rgb(0xFFFFFF), 1.0);
            p.round_stroke(box_r, 8.0 * s, rgba(0xFFFFFF, 0.25), 1.0);
        }
        // Coordinates and colour.
        let rgb = self.shot.rgb_at(mx, my).unwrap_or(0);
        let info = format!("{}, {}   #{:06X}", mx + self.origin.0, my + self.origin.1, rgb);
        let ir = rf(x, y + size + 6.0 * s, size, info_h);
        p.round(ir, 6.0 * s, rgba(0x1F1F1F, 0.92));
        let sw = 12.0 * s;
        p.round(rf(ir.left + 8.0 * s, ir.top + (info_h - sw) / 2.0, sw, sw), 3.0 * s, theme::rgb(rgb));
        p.round_stroke(rf(ir.left + 8.0 * s, ir.top + (info_h - sw) / 2.0, sw, sw), 3.0 * s, rgba(0xFFFFFF, 0.4), 1.0);
        p.text(&info, rf(ir.left + 24.0 * s, ir.top, size - 28.0 * s, info_h), 11.5 * s, 500, theme::rgb(0xFFFFFF), Align::Center);
    }
}

impl Handler for Overlay {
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
                WM_SETCURSOR => {
                    let (x, y) = self.mouse;
                    let on_buttons = self.adjust_buttons().map(|(a, b)| gfx::rect_contains(&a, x as f32, y as f32) || gfx::rect_contains(&b, x as f32, y as f32)).unwrap_or(false);
                    let c = if self.in_bar || on_buttons {
                        IDC_ARROW
                    } else if self.adjust {
                        self.adjust_cursor(x, y)
                    } else {
                        IDC_CROSS
                    };
                    win::set_cursor(c);
                    Some(LRESULT(1))
                }
                WM_PREPARE => {
                    self.ensure_target(hwnd);
                    Some(LRESULT(0))
                }
                WM_RESET => {
                    // A new capture: take the fresh state but keep the window's GPU resources.
                    let mut new = *Box::from_raw(lp.0 as *mut Overlay);
                    new.rt = self.rt.take();
                    new.tiles = std::mem::take(&mut self.tiles);
                    new.tiles_dirty = true;
                    *self = new;
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    self.mouse = util::lparam_point(lp);
                    if let Some((h, (sx, sy), r0)) = self.edit {
                        let (dx, dy) = (self.mouse.0 - sx, self.mouse.1 - sy);
                        let b = self.shot.bounds();
                        let r = match h {
                            Handle::Move => {
                                let x = (r0.x + dx).clamp(0, b.w - r0.w);
                                let y = (r0.y + dy).clamp(0, b.h - r0.h);
                                Rect::new(x, y, r0.w, r0.h)
                            }
                            Handle::Edge(l, t, rr, bb) => {
                                let (mut x0, mut y0, mut x1, mut y1) = (r0.x, r0.y, r0.right(), r0.bottom());
                                if l {
                                    x0 += dx;
                                }
                                if t {
                                    y0 += dy;
                                }
                                if rr {
                                    x1 += dx;
                                }
                                if bb {
                                    y1 += dy;
                                }
                                Rect::from_points(x0, y0, x1, y1).intersect(&b)
                            }
                        };
                        if r.w >= 2 && r.h >= 2 {
                            self.sel = Some(r);
                        }
                        win::invalidate(hwnd);
                        return Some(LRESULT(0));
                    }
                    if let Some((x0, y0)) = self.down {
                        let (x, y) = self.mouse;
                        match self.mode {
                            Mode::Region => {
                                if self.sel.is_some() || (x - x0).abs() > 3 || (y - y0).abs() > 3 {
                                    self.sel = Some(Rect::from_points(x0, y0, x + 1, y + 1).intersect(&self.shot.bounds()));
                                    self.hover_win = None;
                                }
                            }
                            Mode::Freeform => {
                                let last = self.lasso.last().copied().unwrap_or((x0 as f32, y0 as f32));
                                if (last.0 - x as f32).abs() + (last.1 - y as f32).abs() >= 2.0 {
                                    self.lasso.push((x as f32, y as f32));
                                }
                            }
                            _ => {}
                        }
                    } else {
                        self.update_hover();
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_LBUTTONDOWN => {
                    self.mouse = util::lparam_point(lp);
                    let rects = self.button_rects();
                    if self.menu_open {
                        let (panel, rows) = self.menu_rects();
                        let (x, y) = (self.mouse.0 as f32, self.mouse.1 as f32);
                        if let Some((it, _)) = rows.iter().find(|(_, r)| gfx::rect_contains(r, x, y)) {
                            self.press_menu(hwnd, *it);
                        } else if !gfx::rect_contains(&panel, x, y) {
                            // Any click outside the open menu just closes it (the Menu button toggles).
                            self.menu_open = false;
                            self.update_hover();
                            win::invalidate(hwnd);
                        }
                        return Some(LRESULT(0));
                    }
                    if let Some(i) = self.hover_btn {
                        if let Some((b, _)) = rects.get(i) {
                            self.press_button(hwnd, *b);
                        }
                        return Some(LRESULT(0));
                    }
                    if self.in_bar {
                        return Some(LRESULT(0)); // a click in a gap between buttons does nothing
                    }
                    if self.adjust {
                        let (x, y) = self.mouse;
                        if let Some((ok, cancel)) = self.adjust_buttons() {
                            if gfx::rect_contains(&ok, x as f32, y as f32) {
                                if let Some(sel) = self.sel {
                                    self.finish(hwnd, sel, None);
                                }
                                return Some(LRESULT(0));
                            }
                            if gfx::rect_contains(&cancel, x as f32, y as f32) {
                                self.cancel_adjust(hwnd);
                                return Some(LRESULT(0));
                            }
                        }
                        if let (Some(h), Some(r)) = (self.handle_at(x, y), self.sel) {
                            self.edit = Some((h, (x, y), r));
                            SetCapture(hwnd);
                            return Some(LRESULT(0));
                        }
                        // Outside the selection: start a new one.
                        self.adjust = false;
                        self.sel = None;
                    }
                    if self.purpose == Purpose::Color {
                        self.pick_color(hwnd);
                        return Some(LRESULT(0));
                    }
                    self.down = Some(self.mouse);
                    if self.mode == Mode::Freeform {
                        self.lasso = vec![(self.mouse.0 as f32, self.mouse.1 as f32)];
                    }
                    SetCapture(hwnd);
                    Some(LRESULT(0))
                }
                WM_LBUTTONDBLCLK => {
                    let (x, y) = util::lparam_point(lp);
                    if let (true, Some(sel)) = (self.adjust, self.sel) {
                        if sel.contains(x, y) {
                            self.finish(hwnd, sel, None);
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    let _ = ReleaseCapture();
                    if self.edit.take().is_some() {
                        win::invalidate(hwnd);
                        return Some(LRESULT(0));
                    }
                    if self.down.take().is_none() {
                        return Some(LRESULT(0));
                    }
                    let (x, y) = util::lparam_point(lp);
                    match self.mode {
                        Mode::Region => {
                            // Adjust first if the setting says so; Shift does the opposite.
                            let adjust = crate::settings::get().adjust_selection != win::shift();
                            if let (Some(sel), true) = (self.sel, adjust) {
                                if sel.w >= 4 && sel.h >= 4 {
                                    self.adjust = true;
                                    win::invalidate(hwnd);
                                    return Some(LRESULT(0));
                                }
                            }
                            if let Some(sel) = self.sel.take() {
                                self.finish(hwnd, sel, None);
                            } else if let Some(w) = self.window_at(x, y) {
                                self.picked = self.window_handle_at(x, y);
                                self.finish(hwnd, w, None);
                            } else {
                                let m = self.monitor_at_client(x, y);
                                self.finish(hwnd, m, None);
                            }
                        }
                        Mode::Window => {
                            self.picked = self.window_handle_at(x, y);
                            let r = self.window_at(x, y).unwrap_or_else(|| self.monitor_at_client(x, y));
                            self.finish(hwnd, r, None);
                        }
                        Mode::Screen => {
                            let m = self.monitor_at_client(x, y);
                            self.finish(hwnd, m, None);
                        }
                        Mode::Freeform => {
                            let pts = std::mem::take(&mut self.lasso);
                            if pts.len() > 2 {
                                let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                                for &(px, py) in &pts {
                                    l = l.min(px);
                                    t = t.min(py);
                                    r = r.max(px);
                                    b = b.max(py);
                                }
                                let rect = Rect::from_points(l.floor() as i32, t.floor() as i32, r.ceil() as i32 + 1, b.ceil() as i32 + 1);
                                self.finish(hwnd, rect, Some(pts));
                            }
                        }
                    }
                    if !self.done {
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_RBUTTONUP => {
                    if self.adjust {
                        self.cancel_adjust(hwnd);
                    } else if self.down.is_some() {
                        self.down = None;
                        self.sel = None;
                        self.lasso.clear();
                        let _ = ReleaseCapture();
                        win::invalidate(hwnd);
                    } else {
                        self.close(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    let vk = VIRTUAL_KEY(wp.0 as u16);
                    let nudge = |dx: i32, dy: i32| {
                        let c = util::cursor_pos();
                        let _ = SetCursorPos(c.x + dx, c.y + dy);
                    };
                    if self.adjust && !self.menu_open {
                        let Some(r) = self.sel else { return Some(LRESULT(0)) };
                        let step = if win::shift() { 10 } else { 1 };
                        let b = self.shot.bounds();
                        let resize = win::ctrl();
                        let (dx, dy) = match vk {
                            VK_LEFT => (-step, 0),
                            VK_RIGHT => (step, 0),
                            VK_UP => (0, -step),
                            VK_DOWN => (0, step),
                            _ => (0, 0),
                        };
                        if dx != 0 || dy != 0 {
                            let n = if resize {
                                Rect::new(r.x, r.y, (r.w + dx).max(4), (r.h + dy).max(4)).intersect(&b)
                            } else {
                                Rect::new((r.x + dx).clamp(0, b.w - r.w), (r.y + dy).clamp(0, b.h - r.h), r.w, r.h)
                            };
                            self.sel = Some(n);
                            win::invalidate(hwnd);
                            return Some(LRESULT(0));
                        }
                        match vk {
                            VK_RETURN | VK_SPACE => {
                                self.finish(hwnd, r, None);
                                return Some(LRESULT(0));
                            }
                            VK_ESCAPE => {
                                self.cancel_adjust(hwnd);
                                return Some(LRESULT(0));
                            }
                            _ => {}
                        }
                    }
                    match vk {
                        VK_ESCAPE => {
                            if self.menu_open {
                                self.menu_open = false;
                                self.update_hover();
                                win::invalidate(hwnd);
                            } else if self.down.is_some() {
                                self.down = None;
                                self.sel = None;
                                self.lasso.clear();
                                let _ = ReleaseCapture();
                                win::invalidate(hwnd);
                            } else {
                                self.close(hwnd);
                            }
                        }
                        VK_LEFT => nudge(-1, 0),
                        VK_RIGHT => nudge(1, 0),
                        VK_UP => nudge(0, -1),
                        VK_DOWN => nudge(0, 1),
                        VK_RETURN | VK_SPACE => {
                            if self.purpose == Purpose::Color {
                                self.pick_color(hwnd);
                            } else if let Some(w) = self.hover_win {
                                if self.mode != Mode::Screen {
                                    self.picked = self.window_handle_at(self.mouse.0, self.mouse.1);
                                }
                                self.finish(hwnd, w, None);
                            }
                        }
                        _ if self.down.is_none() => {
                            let ch = vk.0 as u8 as char;
                            let new_mode = match ch {
                                'R' => Some(Mode::Region),
                                'F' => Some(Mode::Freeform),
                                'W' => Some(Mode::Window),
                                'S' => Some(Mode::Screen),
                                _ => None,
                            };
                            match ch {
                                _ if new_mode.is_some_and(|m| self.has_mode(m)) => self.press_button(hwnd, Btn::Mode(new_mode.unwrap())),
                                'A' if self.buttons().contains(&Btn::AllScreens) => self.press_button(hwnd, Btn::AllScreens),
                                'C' => self.pick_color(hwnd),
                                'T' => self.set_purpose(hwnd, Purpose::Text),
                                'P' => self.set_purpose(hwnd, Purpose::Color),
                                'L' => self.set_purpose(hwnd, Purpose::Scroll),
                                'V' => self.set_purpose(hwnd, Purpose::Record),
                                'X' => self.set_purpose(hwnd, Purpose::Capture),
                                'M' => {
                                    self.magnifier = !self.magnifier;
                                    win::invalidate(hwnd);
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                    Some(LRESULT(0))
                }
                WM_ACTIVATEAPP if wp.0 == 0 => {
                    // Another app took over (e.g. a UAC prompt); give up quietly.
                    self.close(hwnd);
                    Some(LRESULT(0))
                }
                WM_DESTROY => {
                    ACTIVE.with(|a| a.set(false));
                    WINDOW.with(|w| w.set(0));
                    None
                }
                _ => None,
            }
        }
    }
}

/// Freezes the screen and opens the overlay.
pub fn start(purpose: Purpose, mode: Mode) {
    start_timed(purpose, mode, None);
}

/// Opens the overlay with a timer already set.
pub fn start_timed(purpose: Purpose, mode: Mode, delay: Option<u32>) {
    if is_active() {
        return;
    }
    let started = std::time::Instant::now();
    // Capture first, before anything of ours is on screen.
    let vs = capture::virtual_screen();
    let shot = crate::hdr::grab(vs);
    let grab_ms = started.elapsed().as_secs_f64() * 1000.0;
    let wins = capture::windows();
    let mons = capture::monitors();
    let c = util::cursor_pos();
    let home = capture::monitor_at(&mons, c.x, c.y);
    let ov = Overlay {
        mouse: (c.x - vs.x, c.y - vs.y),
        delay,
        magnifier: crate::settings::get().magnifier,
        started,
        grab_ms,
        ..Overlay::new(purpose, mode, shot, (vs.x, vs.y), mons, wins, home)
    };
    ACTIVE.with(|a| a.set(true));
    let existing = HWND(WINDOW.with(|w| w.get()) as *mut _);
    let hwnd = if existing.0.is_null() {
        let hwnd = create_window(vs, ov);
        if hwnd.0.is_null() {
            crate::warn!("could not create the overlay window");
            ACTIVE.with(|a| a.set(false));
            return;
        }
        hwnd
    } else {
        unsafe {
            let _ = SendMessageW(existing, WM_RESET, Some(WPARAM(0)), Some(LPARAM(Box::into_raw(Box::new(ov)) as isize)));
            let _ = SetWindowPos(existing, Some(HWND_TOPMOST), vs.x, vs.y, vs.w, vs.h, SWP_NOACTIVATE);
        }
        existing
    };
    unsafe {
        // Draw the new screenshot while the window is cloaked (invisible but composed), so the
        // previous capture can never flash up, then reveal it.
        let on: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &on as *const _ as _, 4);
        let _ = SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(LPARAM((((c.y - vs.y) as isize & 0xFFFF) << 16) | ((c.x - vs.x) as isize & 0xFFFF))));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let off: i32 = 0;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &off as *const _ as _, 4);
        win::force_foreground(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// Creates the (hidden) overlay window ahead of time so the first capture is as quick as later ones.
pub fn prewarm() {
    if WINDOW.with(|w| w.get()) != 0 || is_active() {
        return;
    }
    let vs = capture::virtual_screen();
    let mons = capture::monitors();
    let home = capture::monitor_at(&mons, 0, 0);
    let ov = Overlay {
        done: true,
        logged: true,
        ..Overlay::new(Purpose::Capture, Mode::Region, Image::new(0, 0), (vs.x, vs.y), mons, vec![], home)
    };
    let hwnd = create_window(vs, ov);
    unsafe {
        // Create the render target now (the window stays hidden).
        let _ = SendMessageW(hwnd, WM_PREPARE, None, None);
    }
}

fn create_window(vs: Rect, ov: Overlay) -> HWND {
    let hwnd = win::create("SnipOverlay", WS_EX_TOPMOST | WS_EX_TOOLWINDOW, WS_POPUP, "Snip", vs.x, vs.y, vs.w, vs.h, None, ov);
    if !hwnd.0.is_null() {
        WINDOW.with(|w| w.set(hwnd.0 as isize));
        unsafe {
            let off: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const _ as _, 4);
        }
    }
    hwnd
}
