//! The Settings window: Fluent-style rows with hotkey recorders, switches, segmented choices
//! and folder pickers. Every change is saved to settings.ini straight away.
//! Keyboard: Tab / Shift+Tab move between controls, Space or Enter activates, arrows change
//! a choice.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_ALIASED};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::gfx::{self, rf, Align, Painter};
use crate::settings::{self, AfterCapture, Settings, ThemePref};
use crate::theme::{self, Theme};
use crate::util;
use crate::win::{self, Handler};

thread_local! {
    static OPEN: Cell<isize> = const { Cell::new(0) };
}

type Get<T> = fn(&Settings) -> T;
type Set<T> = fn(&mut Settings, T);

enum Ctl {
    Hotkey(Get<String>, Set<String>),
    Toggle(Get<bool>, Set<bool>),
    /// A switch stored outside settings.ini (registry); the fn flips it.
    SysToggle(fn() -> bool, fn()),
    Choice(&'static [&'static str], Get<usize>, Set<usize>),
    Folder(Get<std::path::PathBuf>, Set<std::path::PathBuf>),
    Button(&'static str, fn()),
}

struct Row {
    label: &'static str,
    desc: &'static str,
    ctl: Ctl,
}

enum Entry {
    Header(&'static str),
    Row(Row),
}

fn entries() -> Vec<Entry> {
    use Ctl::*;
    use Entry::{Header as H, Row as R};
    let row = |label, desc, ctl| R(Row { label, desc, ctl });
    vec![
        H("Shortcuts"),
        row("Capture an area", "Also by clicking the tray icon", Hotkey(|s| s.hk_region.clone(), |s, v| s.hk_region = v)),
        row("Capture the screen under the pointer", "", Hotkey(|s| s.hk_screen.clone(), |s, v| s.hk_screen = v)),
        row("Capture a window", "", Hotkey(|s| s.hk_window.clone(), |s, v| s.hk_window = v)),
        row("Copy text from the screen", "", Hotkey(|s| s.hk_ocr.clone(), |s, v| s.hk_ocr = v)),
        row("Pick a colour", "", Hotkey(|s| s.hk_color.clone(), |s, v| s.hk_color = v)),
        row("Scrolling capture", "", Hotkey(|s| s.hk_scroll.clone(), |s, v| s.hk_scroll = v)),
        row("Record video", "Press again to stop", Hotkey(|s| s.hk_record.clone(), |s, v| s.hk_record = v)),
        row("Print Screen opens Snip", "Instead of the Windows Snipping Tool", SysToggle(|| !crate::prtsc_opens_snipping_tool(), || crate::post_command(crate::CMD_PRTSC))),
        H("Capturing"),
        row(
            "After capturing",
            "Hold Ctrl while selecting to do the other one",
            Choice(&["Open the editor", "Just copy"], |s| (s.after_capture == AfterCapture::Clipboard) as usize, |s, v| s.after_capture = if v == 1 { AfterCapture::Clipboard } else { AfterCapture::Editor }),
        ),
        row(
            "Adjust the area before capturing",
            "Move and resize the selection, then press Enter. Hold Shift when you let go to do the opposite.",
            Toggle(|s| s.adjust_selection, |s, v| s.adjust_selection = v),
        ),
        row("Copy to the clipboard straight away", "Even when the editor opens", Toggle(|s| s.copy_on_capture, |s, v| s.copy_on_capture = v)),
        row("Close the editor after copying", "", Toggle(|s| s.close_editor_on_copy, |s, v| s.close_editor_on_copy = v)),
        row("Show the magnifier", "Press M in the overlay to toggle it", Toggle(|s| s.magnifier, |s, v| s.magnifier = v)),
        H("Saving"),
        row("Screenshots folder", "", Folder(|s| s.save_dir.clone(), |s, v| s.save_dir = v)),
        row("Image format", "", Choice(&["PNG", "JPG"], |s| (s.format == "jpg") as usize, |s, v| s.format = if v == 1 { "jpg".into() } else { "png".into() })),
        row("Keep a capture history", "Recent captures in the tray menu", Toggle(|s| s.history, |s, v| s.history = v)),
        H("Recording"),
        row("Recordings folder", "", Folder(|s| s.video_dir.clone(), |s, v| s.video_dir = v)),
        row("Count down before recording", "3, 2, 1 in the middle of the area, then recording starts", Toggle(|s| s.record_countdown, |s, v| s.record_countdown = v)),
        row("Frame rate", "", Choice(&["30 fps", "60 fps"], |s| (s.video_fps >= 60) as usize, |s, v| s.video_fps = if v == 1 { 60 } else { 30 })),
        row("Show clicks", "A ripple where you click", Toggle(|s| s.click_highlights, |s, v| s.click_highlights = v)),
        row("Follow a recorded window", "When recording a window, keep up if it moves", Toggle(|s| s.follow_window, |s, v| s.follow_window = v)),
        row("Webcam bubble", "Show your webcam in a corner of recordings", Toggle(|s| s.webcam, |s, v| s.webcam = v)),
        row("Open the video editor afterwards", "", Toggle(|s| s.edit_after_record, |s, v| s.edit_after_record = v)),
        H("General"),
        row(
            "Theme",
            "",
            Choice(&["System", "Light", "Dark"], |s| match s.theme {
                ThemePref::System => 0,
                ThemePref::Light => 1,
                ThemePref::Dark => 2,
            }, |s, v| s.theme = [ThemePref::System, ThemePref::Light, ThemePref::Dark][v.min(2)]),
        ),
        row("Start with Windows", "", SysToggle(crate::startup_enabled, || crate::post_command(crate::CMD_STARTUP))),
        row("Check for updates daily", "Only contacts GitHub", SysToggle(crate::auto_update_enabled, || crate::post_command(crate::CMD_UPDATE_AUTO))),
        row("Troubleshooting", "A small log file that never grows past 1 MB", Button("Open log", || util::shell_open(&crate::log::path().to_string_lossy()))),
        row("Settings file", "", Button("Open file", || util::shell_open(&settings::path().to_string_lossy()))),
    ]
}

struct SettingsWin {
    entries: Vec<Entry>,
    scroll: f32,
    hover: Option<(usize, usize)>,
    focus: Option<usize>,
    /// Row whose hotkey is being recorded.
    recording: Option<usize>,
    rt: Option<ID2D1HwndRenderTarget>,
}

const ROW_H: f32 = 64.0;
const HEAD_H: f32 = 44.0;

impl SettingsWin {
    fn s(&self, hwnd: HWND) -> f32 {
        win::dpi_scale(hwnd)
    }

    /// (entry index, row rect) for every entry, in client coordinates.
    fn layout(&self, hwnd: HWND) -> Vec<(usize, D2D_RECT_F)> {
        let s = self.s(hwnd);
        let (w, _) = win::client_size(hwnd);
        let mut y = 20.0 * s - self.scroll;
        let mut out = vec![];
        for (i, e) in self.entries.iter().enumerate() {
            let h = match e {
                Entry::Header(_) => HEAD_H,
                Entry::Row(_) => ROW_H + 4.0,
            } * s;
            out.push((i, rf(24.0 * s, y, w as f32 - 48.0 * s, h)));
            y += h;
        }
        out
    }

    fn content_h(&self, hwnd: HWND) -> f32 {
        let s = self.s(hwnd);
        self.entries.iter().map(|e| if matches!(e, Entry::Header(_)) { HEAD_H } else { ROW_H + 4.0 }).sum::<f32>() * s + 40.0 * s
    }

    fn clamp_scroll(&mut self, hwnd: HWND) {
        let (_, h) = win::client_size(hwnd);
        let max = (self.content_h(hwnd) - h as f32).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    /// Clickable parts of a row's control: (part index, rect). Choices have one part per option.
    fn parts(&self, hwnd: HWND, row: &Row, r: D2D_RECT_F) -> Vec<(usize, D2D_RECT_F)> {
        let s = self.s(hwnd);
        let cy = (r.top + r.bottom - 4.0 * s) / 2.0;
        let right = r.right - 16.0 * s;
        match &row.ctl {
            Ctl::Hotkey(..) => vec![(0, rf(right - 200.0 * s, cy - 16.0 * s, 200.0 * s, 32.0 * s))],
            Ctl::Toggle(..) | Ctl::SysToggle(..) => vec![(0, rf(right - 44.0 * s, cy - 11.0 * s, 44.0 * s, 22.0 * s))],
            Ctl::Choice(opts, ..) => {
                let widths: Vec<f32> = opts.iter().map(|o| gfx::measure(o, 13.0 * s, 400).0 + 28.0 * s).collect();
                let total: f32 = widths.iter().sum();
                let mut x = right - total;
                widths
                    .iter()
                    .enumerate()
                    .map(|(i, w)| {
                        let p = (i, rf(x, cy - 16.0 * s, *w, 32.0 * s));
                        x += w;
                        p
                    })
                    .collect()
            }
            Ctl::Folder(..) => vec![(0, rf(right - 96.0 * s, cy - 16.0 * s, 96.0 * s, 32.0 * s))],
            Ctl::Button(label, _) => {
                let w = gfx::measure(label, 13.0 * s, 400).0 + 32.0 * s;
                vec![(0, rf(right - w, cy - 16.0 * s, w, 32.0 * s))]
            }
        }
    }

    fn hit(&self, hwnd: HWND, x: f32, y: f32) -> Option<(usize, usize)> {
        for (i, r) in self.layout(hwnd) {
            if let Entry::Row(row) = &self.entries[i] {
                for (p, pr) in self.parts(hwnd, row, r) {
                    if gfx::rect_contains(&gfx::inset(pr, -2.0), x, y) {
                        return Some((i, p));
                    }
                }
            }
        }
        None
    }

    fn apply(&mut self, f: impl FnOnce(&mut Settings)) {
        let old = settings::get();
        let mut s = old.clone();
        f(&mut s);
        settings::save(&s);
        theme::invalidate();
        // Only when hotkeys changed or were suspended for recording, so other switches don't
        // repeat a "shortcut already in use" notice.
        let keys = |s: &Settings| [s.hk_region.clone(), s.hk_screen.clone(), s.hk_window.clone(), s.hk_ocr.clone(), s.hk_color.clone(), s.hk_scroll.clone(), s.hk_record.clone()];
        if self.recording.is_some() || keys(&old) != keys(&s) {
            crate::reregister_hotkeys(true);
        }
    }

    fn activate(&mut self, hwnd: HWND, i: usize, part: usize) {
        let Entry::Row(row) = &self.entries[i] else { return };
        match row.ctl {
            Ctl::Hotkey(..) => {
                if self.recording == Some(i) {
                    self.stop_recording();
                } else {
                    self.recording = Some(i);
                    // Our own global hotkeys would swallow the keys being pressed.
                    crate::suspend_hotkeys();
                }
            }
            Ctl::Toggle(get, set) => {
                let v = !get(&settings::get());
                self.apply(|s| set(s, v));
            }
            Ctl::SysToggle(_, flip) => {
                flip();
                // The command runs on the next message; repaint after it.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP + 1, WPARAM(0), LPARAM(0));
                }
            }
            Ctl::Choice(_, _, set) => self.apply(|s| set(s, part)),
            Ctl::Folder(get, set) => {
                if let Some(p) = crate::save::pick_folder(hwnd, &get(&settings::get())) {
                    self.apply(|s| set(s, p));
                }
            }
            Ctl::Button(_, f) => f(),
        }
        self.focus = Some(i);
        theme::style_window(hwnd, &theme::current());
        win::invalidate(hwnd);
    }

    fn stop_recording(&mut self) {
        if self.recording.take().is_some() {
            crate::reregister_hotkeys(true);
        }
    }

    /// A key pressed while recording a hotkey.
    fn record_key(&mut self, hwnd: HWND, vk: VIRTUAL_KEY) {
        let Some(i) = self.recording else { return };
        let Entry::Row(Row { ctl: Ctl::Hotkey(_, set), .. }) = &self.entries[i] else { return };
        let set = *set;
        if matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN | VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU) {
            return;
        }
        let name = match vk {
            VK_ESCAPE => {
                self.stop_recording();
                win::invalidate(hwnd);
                return;
            }
            VK_BACK | VK_DELETE if !win::ctrl() && !win::shift() => String::new(),
            VK_SNAPSHOT => "PrintScreen".into(),
            VK_INSERT => "Insert".into(),
            VK_DELETE => "Delete".into(),
            VK_HOME => "Home".into(),
            VK_END => "End".into(),
            VK_PRIOR => "PageUp".into(),
            VK_NEXT => "PageDown".into(),
            VK_PAUSE => "Pause".into(),
            VK_SCROLL => "ScrollLock".into(),
            VK_SPACE => "Space".into(),
            v if (VK_F1.0..=VK_F24.0).contains(&v.0) => format!("F{}", v.0 - VK_F1.0 + 1),
            v if (b'A' as u16..=b'Z' as u16).contains(&v.0) || (b'0' as u16..=b'9' as u16).contains(&v.0) => (v.0 as u8 as char).to_string(),
            _ => return,
        };
        let combo = if name.is_empty() {
            String::new()
        } else {
            let mut parts = vec![];
            if win::ctrl() {
                parts.push("Ctrl");
            }
            if win::key_down(VK_MENU) {
                parts.push("Alt");
            }
            if win::shift() {
                parts.push("Shift");
            }
            if win::key_down(VK_LWIN) || win::key_down(VK_RWIN) {
                parts.push("Win");
            }
            let mut c = parts.join("+");
            if !c.is_empty() {
                c.push('+');
            }
            c.push_str(&name);
            c
        };
        self.apply(|s| set(s, combo));
        self.recording = None;
        win::invalidate(hwnd);
    }

    fn focusable(&self) -> Vec<usize> {
        self.entries.iter().enumerate().filter(|(_, e)| matches!(e, Entry::Row(_))).map(|(i, _)| i).collect()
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
            for (i, r) in self.layout(hwnd) {
                if r.bottom < 0.0 || r.top > h as f32 {
                    continue;
                }
                match &self.entries[i] {
                    Entry::Header(text) => {
                        p.text(text, rf(r.left + 4.0 * s, r.top + 14.0 * s, r.right - r.left, 26.0 * s), 15.0 * s, 600, t.text, Align::Left);
                    }
                    Entry::Row(row) => self.paint_row(&p, &t, &st, hwnd, i, row, r),
                }
            }
            // Scroll indicator.
            let ch = self.content_h(hwnd);
            if ch > h as f32 {
                let frac = h as f32 / ch;
                let bar_h = (h as f32 * frac).max(30.0 * s);
                let y = (self.scroll / (ch - h as f32)) * (h as f32 - bar_h);
                p.round(rf(w as f32 - 6.0 * s, y, 3.0 * s, bar_h), 1.5 * s, theme::with_alpha(t.text, 0.25));
            }
            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_row(&self, p: &Painter, t: &Theme, st: &Settings, hwnd: HWND, i: usize, row: &Row, r: D2D_RECT_F) {
        let s = self.s(hwnd);
        let card = rf(r.left, r.top, r.right - r.left, r.bottom - r.top - 4.0 * s);
        p.round(card, 6.0 * s, t.surface);
        p.round_stroke(gfx::inset(card, 0.5), 6.0 * s, t.surface_border, 1.0);
        if self.focus == Some(i) {
            p.round_stroke(gfx::inset(card, -1.5), 7.0 * s, t.text, 2.0 * s);
        }
        let parts = self.parts(hwnd, row, r);
        let ctl_left = parts.first().map(|(_, pr)| pr.left).unwrap_or(card.right);
        let tw = (ctl_left - card.left - 32.0 * s).max(40.0 * s);
        if row.desc.is_empty() {
            p.text(row.label, rf(card.left + 16.0 * s, card.top, tw, card.bottom - card.top), 14.0 * s, 400, t.text, Align::Left);
        } else {
            p.text(row.label, rf(card.left + 16.0 * s, card.top + 11.0 * s, tw, 20.0 * s), 14.0 * s, 400, t.text, Align::Left);
            p.text(row.desc, rf(card.left + 16.0 * s, card.top + 32.0 * s, tw, 18.0 * s), 12.0 * s, 400, t.text_dim, Align::Left);
        }
        let hover = |part: usize| self.hover == Some((i, part));
        match &row.ctl {
            Ctl::Hotkey(get, _) => {
                let (_, pr) = parts[0];
                let rec = self.recording == Some(i);
                p.round(pr, 4.0 * s, if hover(0) || rec { t.hover } else { t.selected });
                if rec {
                    p.round_stroke(gfx::inset(pr, 0.75), 4.0 * s, t.accent, 1.5 * s);
                }
                let v = get(st);
                let label = if rec {
                    "Press keys…  (Esc cancels)".to_string()
                } else if v.is_empty() {
                    "None".to_string()
                } else {
                    v.replace('+', " + ")
                };
                p.text(&label, pr, 12.5 * s, if rec { 400 } else { 600 }, if v.is_empty() && !rec { t.text_dim } else { t.text }, Align::Center);
            }
            Ctl::Toggle(..) | Ctl::SysToggle(..) => {
                let on = match &row.ctl {
                    Ctl::Toggle(get, _) => get(st),
                    Ctl::SysToggle(get, _) => get(),
                    _ => false,
                };
                let (_, pr) = parts[0];
                let rad = (pr.bottom - pr.top) / 2.0;
                if on {
                    p.round(pr, rad, t.accent);
                    p.ellipse(pr.right - rad, (pr.top + pr.bottom) / 2.0, rad * 0.55, rad * 0.55, t.on_accent);
                } else {
                    p.round_stroke(gfx::inset(pr, 0.75), rad, theme::with_alpha(t.text, 0.6), 1.0 * s);
                    p.ellipse(pr.left + rad, (pr.top + pr.bottom) / 2.0, rad * 0.45, rad * 0.45, theme::with_alpha(t.text, 0.75));
                }
            }
            Ctl::Choice(opts, get, _) => {
                let cur = get(st);
                let first = parts[0].1;
                let last = parts[parts.len() - 1].1;
                let all = D2D_RECT_F { left: first.left, top: first.top, right: last.right, bottom: last.bottom };
                p.round(all, 4.0 * s, t.selected);
                for (k, pr) in &parts {
                    if *k == cur {
                        p.round(gfx::inset(*pr, 2.0 * s), 3.0 * s, t.surface);
                        p.round_stroke(gfx::inset(*pr, 2.5 * s), 3.0 * s, t.surface_border, 1.0);
                    } else if hover(*k) {
                        p.round(gfx::inset(*pr, 2.0 * s), 3.0 * s, t.hover);
                    }
                    p.text(opts[*k], *pr, 13.0 * s, if *k == cur { 600 } else { 400 }, t.text, Align::Center);
                }
            }
            Ctl::Folder(get, _) => {
                let (_, pr) = parts[0];
                p.round(pr, 4.0 * s, if hover(0) { t.hover } else { t.selected });
                p.text("Change…", pr, 13.0 * s, 400, t.text, Align::Center);
                let path = get(st).display().to_string();
                let max_w = pr.left - card.left - 24.0 * s - tw.min(220.0 * s);
                let mut shown = path.clone();
                while gfx::measure(&shown, 12.0 * s, 400).0 > max_w && shown.chars().count() > 8 {
                    let n = shown.chars().count();
                    shown = format!("…{}", shown.chars().skip(n / 6 + 2).collect::<String>());
                }
                unsafe {
                    p.rt.PushAxisAlignedClip(&rf(pr.left - max_w - 12.0 * s, card.top, max_w, card.bottom - card.top), D2D1_ANTIALIAS_MODE_ALIASED);
                }
                p.text(&shown, rf(pr.left - max_w - 12.0 * s, card.top, max_w, card.bottom - card.top), 12.0 * s, 400, t.text_dim, Align::Right);
                unsafe {
                    p.rt.PopAxisAlignedClip();
                }
            }
            Ctl::Button(label, _) => {
                let (_, pr) = parts[0];
                p.round(pr, 4.0 * s, if hover(0) { t.hover } else { t.selected });
                p.text(label, pr, 13.0 * s, 400, t.text, Align::Center);
            }
        }
    }
}

impl Handler for SettingsWin {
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
                    let (w, h) = win::client_size(hwnd);
                    if let Some(rt) = &self.rt {
                        let _ = rt.Resize(&windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: w.max(1) as u32, height: h.max(1) as u32 });
                    }
                    self.clamp_scroll(hwnd);
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_GETMINMAXINFO => {
                    let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                    let s = self.s(hwnd);
                    mmi.ptMinTrackSize.x = (620.0 * s) as i32;
                    mmi.ptMinTrackSize.y = (360.0 * s) as i32;
                    Some(LRESULT(0))
                }
                WM_DPICHANGED => {
                    let r = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                    Some(LRESULT(0))
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
                    self.scroll -= delta * 60.0 * self.s(hwnd);
                    self.clamp_scroll(hwnd);
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    let (x, y) = util::lparam_point(lp);
                    let h = self.hit(hwnd, x as f32, y as f32);
                    if h != self.hover {
                        self.hover = h;
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                    win::set_cursor(if self.hover.is_some() { IDC_HAND } else { IDC_ARROW });
                    Some(LRESULT(1))
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = util::lparam_point(lp);
                    if let Some((i, part)) = self.hit(hwnd, x as f32, y as f32) {
                        if self.recording.is_some() && self.recording != Some(i) {
                            self.stop_recording();
                        }
                        self.activate(hwnd, i, part);
                    } else {
                        self.stop_recording();
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                    let vk = VIRTUAL_KEY(wp.0 as u16);
                    let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                    if self.recording.is_some() {
                        // Print Screen only ever arrives as a key-up.
                        if down || vk == VK_SNAPSHOT {
                            self.record_key(hwnd, vk);
                        }
                        return Some(LRESULT(0));
                    }
                    if !down {
                        return None;
                    }
                    let f = self.focusable();
                    match vk {
                        VK_TAB => {
                            let pos = self.focus.and_then(|c| f.iter().position(|&x| x == c));
                            let next = match (pos, win::shift()) {
                                (None, false) => 0,
                                (None, true) => f.len() - 1,
                                (Some(p), false) => (p + 1) % f.len(),
                                (Some(p), true) => (p + f.len() - 1) % f.len(),
                            };
                            self.focus = Some(f[next]);
                            // Keep the focused row on screen.
                            if let Some((_, r)) = self.layout(hwnd).into_iter().find(|(i, _)| *i == f[next]) {
                                let (_, h) = win::client_size(hwnd);
                                let margin = 20.0 * self.s(hwnd);
                                if r.top < 0.0 {
                                    self.scroll += r.top - margin;
                                } else if r.bottom > h as f32 {
                                    self.scroll += r.bottom - h as f32 + margin;
                                }
                                self.clamp_scroll(hwnd);
                            }
                        }
                        VK_SPACE | VK_RETURN => {
                            if let Some(i) = self.focus {
                                let part = match &self.entries[i] {
                                    Entry::Row(Row { ctl: Ctl::Choice(opts, get, _), .. }) => (get(&settings::get()) + 1) % opts.len(),
                                    _ => 0,
                                };
                                self.activate(hwnd, i, part);
                            }
                        }
                        VK_LEFT | VK_RIGHT => {
                            if let Some(i) = self.focus {
                                if let Entry::Row(Row { ctl: Ctl::Choice(opts, get, _), .. }) = &self.entries[i] {
                                    let cur = get(&settings::get()) as i32;
                                    let n = opts.len() as i32;
                                    let next = (cur + if vk == VK_RIGHT { 1 } else { -1 }).rem_euclid(n) as usize;
                                    self.activate(hwnd, i, next);
                                }
                            }
                        }
                        VK_ESCAPE => {
                            let _ = DestroyWindow(hwnd);
                            return Some(LRESULT(0));
                        }
                        _ => return None,
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_SYSCHAR => Some(LRESULT(0)),
                m if m == WM_APP + 1 => {
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_KILLFOCUS => {
                    self.stop_recording();
                    win::invalidate(hwnd);
                    None
                }
                WM_SETTINGCHANGE | WM_THEMECHANGED => {
                    theme::invalidate();
                    theme::style_window(hwnd, &theme::current());
                    win::invalidate(hwnd);
                    None
                }
                WM_DESTROY => {
                    self.stop_recording();
                    OPEN.with(|o| o.set(0));
                    None
                }
                _ => None,
            }
        }
    }
}

pub fn open() {
    let existing = OPEN.with(|o| o.get());
    if existing != 0 {
        win::force_foreground(HWND(existing as *mut _));
        return;
    }
    let c = util::cursor_pos();
    let mon = capture::monitor_at(&capture::monitors(), c.x, c.y);
    let s = mon.scale();
    let style = WS_OVERLAPPEDWINDOW;
    let mut r = RECT { left: 0, top: 0, right: (720.0 * s) as i32, bottom: ((820.0 * s) as i32).min((mon.work.h as f32 * 0.9) as i32) };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), mon.dpi);
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let sw = SettingsWin { entries: entries(), scroll: 0.0, hover: None, focus: None, recording: None, rt: None };
    let hwnd = win::create("SnipSettings", WINDOW_EX_STYLE(0), style, "Snip settings", mon.work.x + (mon.work.w - w) / 2, mon.work.y + (mon.work.h - h) / 2, w, h, None, sw);
    theme::style_window(hwnd, &theme::current());
    OPEN.with(|o| o.set(hwnd.0 as isize));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        win::force_foreground(hwnd);
    }
}
