//! The video editor: trim, split and delete sections, change speed, crop, add text, arrows,
//! boxes, blur and zoom-ins that show for a set time, adjust volume, and export to MP4 or GIF.
//!
//! The timeline works in *output* time (the finished video). Each segment is a piece of the
//! source recording with its own speed; overlays and zooms are placed on the output timeline.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::Graphics::Imaging::{GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::annot::{self, Annot, BitmapCache, Shape, PALETTE};
use crate::capture;
use crate::gfx::{self, rf, Align, Painter};
use crate::icons::{self, Icon};
use crate::image::Image;
use crate::media::{self, Decoder, Info};
use crate::theme::{self, rgba, Theme};
use crate::toast::{self, Badge};
use crate::util::{self, Rect};
use crate::win::{self, Handler};

const WM_THUMBS: u32 = WM_APP + 10;
const WM_EXPORT_DONE: u32 = WM_APP + 11;
const TIMER_PLAY: usize = 1;
const TIMER_PROGRESS: usize = 2;
const SPEEDS: [f64; 6] = [0.5, 1.0, 1.25, 1.5, 2.0, 4.0];
const ZOOM_EASE: f64 = 0.35;
const THUMB_W: i32 = 160;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Seg {
    start: f64,
    end: f64,
    speed: f64,
}

impl Seg {
    fn out_len(&self) -> f64 {
        (self.end - self.start) / self.speed
    }
}

/// An annotation shown from `start` to `end` (output seconds). Blur boxes are pixelated live
/// from each frame.
#[derive(Clone)]
struct Over {
    a: Annot,
    start: f64,
    end: f64,
}

#[derive(Clone, Copy)]
struct Zoom {
    r: Rect,
    start: f64,
    end: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Select,
    Text,
    Arrow,
    Rect,
    Pen,
    Highlighter,
    Step,
    Spotlight,
    Blur,
    Zoom,
    Crop,
}

const TOOLS: [Tool; 11] = [
    Tool::Select,
    Tool::Text,
    Tool::Arrow,
    Tool::Rect,
    Tool::Pen,
    Tool::Highlighter,
    Tool::Step,
    Tool::Spotlight,
    Tool::Blur,
    Tool::Zoom,
    Tool::Crop,
];

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Tool(Tool),
    Color,
    Split,
    Delete,
    Speed,
    Mute,
    Gif,
    Export,
    Play,
}

#[derive(Clone, Copy, PartialEq)]
enum Sel {
    Over(usize),
    Zoom(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Start,
    End,
    Whole,
}

enum Drag {
    Scrub,
    /// Freehand pen or highlighter stroke, in source pixels.
    Stroke(Vec<(f32, f32)>),
    /// Creating something on the canvas: start and current point in source pixels.
    Draw((f32, f32), (f32, f32)),
    MoveOver { idx: Sel, last: (f32, f32) },
    TrimSeg { idx: usize, edge: Edge },
    TimeBar { sel: Sel, edge: Edge, last_t: f64 },
}

#[derive(Clone)]
struct Snap {
    segs: Vec<Seg>,
    overs: Vec<Over>,
    zooms: Vec<Zoom>,
    crop: Rect,
    volume: f32,
}

struct Export {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    gif: bool,
}

// The export thread outlives the window, so stop it if the editor goes away mid-export.
impl Drop for Export {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct VEditor {
    path: PathBuf,
    info: Info,
    dec: Decoder,
    frame: Option<Image>,
    frame_bmp: Option<ID2D1Bitmap>,
    frame_dirty: bool,
    thumbs: Arc<Mutex<Vec<Option<Image>>>>,
    thumb_step: f64,
    thumb_bmps: Vec<Option<ID2D1Bitmap>>,
    segs: Vec<Seg>,
    overs: Vec<Over>,
    zooms: Vec<Zoom>,
    crop: Rect,
    volume: f32,
    sel: Option<Sel>,
    sel_seg: Option<usize>,
    editing: Option<usize>,
    t: f64,
    playing: bool,
    play_from: (Instant, f64),
    tool: Tool,
    color: u32,
    weight: usize,
    style: u8,
    k: f32,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    drag: Option<Drag>,
    flyout: Option<Item>,
    hover: Option<Item>,
    mouse: (i32, i32),
    export: Option<Export>,
    rt: Option<ID2D1HwndRenderTarget>,
    cache: BitmapCache,
    /// Visible part of the timeline (output seconds); view_len 0 means "fit everything".
    view_start: f64,
    view_len: f64,
    /// Sound during playback.
    player: Option<AudioPreview>,
    /// The parts and volume playback (and its sound) was started with.
    played: (Vec<Seg>, f32),
    /// Toolbar button with keyboard focus.
    kfocus: Option<usize>,
}

// ---- Pure timeline maths (shared with the exporter) ------------------------------------------

fn total(segs: &[Seg]) -> f64 {
    segs.iter().map(|s| s.out_len()).sum()
}

/// Output time -> (segment index, source time).
fn out_to_src(segs: &[Seg], t: f64) -> Option<(usize, f64)> {
    let mut acc = 0.0;
    for (i, s) in segs.iter().enumerate() {
        let len = s.out_len();
        if t < acc + len || i == segs.len() - 1 {
            let local = (t - acc).clamp(0.0, len);
            return Some((i, s.start + local * s.speed));
        }
        acc += len;
    }
    None
}

fn seg_out_start(segs: &[Seg], i: usize) -> f64 {
    segs[..i].iter().map(|s| s.out_len()).sum()
}

/// Like `f64::clamp`, but never panics: if `lo > hi`, `lo` wins.
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.min(hi).max(lo)
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The part of the source shown at output time `t` (crop, or a zoom easing in/out).
fn view_at(t: f64, crop: Rect, zooms: &[Zoom]) -> (f32, f32, f32, f32) {
    let c = (crop.x as f32, crop.y as f32, crop.w as f32, crop.h as f32);
    for z in zooms {
        if t >= z.start && t <= z.end {
            let e = smooth(((t - z.start) / ZOOM_EASE).min((z.end - t) / ZOOM_EASE)) as f32;
            let r = (z.r.x as f32, z.r.y as f32, z.r.w as f32, z.r.h as f32);
            return (c.0 + (r.0 - c.0) * e, c.1 + (r.1 - c.1) * e, c.2 + (r.2 - c.2) * e, c.3 + (r.3 - c.3) * e);
        }
    }
    c
}

/// Draws a frame with crop/zoom and the overlays visible at `t` into `dest`.
#[allow(clippy::too_many_arguments)]
fn composite(p: &Painter, bmp: &ID2D1Bitmap, frame: &Image, t: f64, crop: Rect, zooms: &[Zoom], overs: &[Over], dest: D2D_RECT_F, cache: &mut BitmapCache) {
    let (vx, vy, vw, _vh) = view_at(t, crop, zooms);
    let scale = (dest.right - dest.left) / vw;
    unsafe {
        p.rt.PushAxisAlignedClip(&dest, D2D1_ANTIALIAS_MODE_ALIASED);
        let old = {
            let mut m = gfx::identity();
            p.rt.GetTransform(&mut m);
            m
        };
        let m = gfx::scale_translate(scale, dest.left - vx * scale, dest.top - vy * scale);
        p.rt.SetTransform(&m);
        let interp = if scale >= 1.0 { D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
        p.rt.DrawBitmap(bmp, Some(&rf(0.0, 0.0, frame.w as f32, frame.h as f32)), 1.0, interp, None);
        let visible: Vec<&Over> = overs.iter().filter(|o| t >= o.start && t <= o.end).collect();
        for o in &visible {
            if let Shape::Blur { r, .. } = &o.a.shape {
                let r = r.intersect(&frame.bounds());
                if r.w > 2 && r.h > 2 {
                    let block = (r.w.min(r.h) / 4).clamp(6, 14);
                    let patch = frame.pixelate(r, block);
                    if let Ok(b) = gfx::bitmap(&p.rt, &patch) {
                        p.rt.DrawBitmap(&b, Some(&rf(r.x as f32, r.y as f32, r.w as f32, r.h as f32)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                    }
                }
            }
        }
        annot::draw_all(p, visible.iter().filter(|o| !matches!(o.a.shape, Shape::Blur { .. })).map(|o| &o.a), cache);
        p.rt.SetTransform(&old);
        p.rt.PopAxisAlignedClip();
    }
}

fn fmt_time(t: f64) -> String {
    // Round first so 59.96 s shows as 1:00.0, not 0:60.0.
    let t = (t.max(0.0) * 10.0).round() / 10.0;
    let m = (t / 60.0) as u32;
    let s = t - m as f64 * 60.0;
    format!("{m}:{s:04.1}")
}

// ---- Export --------------------------------------------------------------------------------------

struct Plan {
    src: PathBuf,
    out: PathBuf,
    gif: bool,
    segs: Vec<Seg>,
    overs: Vec<Over>,
    zooms: Vec<Zoom>,
    crop: Rect,
    volume: f32,
}

// Overlays contain `Rc`s (blur patches). `start_export` gives each blur its own fresh `Rc`, so
// nothing in the plan is shared with the editor thread.
unsafe impl Send for Plan {}

fn export(plan: Plan, progress: Arc<AtomicU32>, cancel: Arc<AtomicBool>) -> Result<PathBuf, String> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    gfx::init().map_err(|_| "Direct2D isn't available".to_string())?;
    media::startup();
    let mut dec = Decoder::open(&plan.src).map_err(|e| format!("Couldn't open the video: {}", e.message()))?;
    let info = dec.info;
    let total_out = total(&plan.segs).max(0.001);
    let (cw, ch) = (plan.crop.w.max(2) & !1, plan.crop.h.max(2) & !1);
    let (ow, oh) = if plan.gif {
        let max_w = 960;
        if cw > max_w {
            (max_w, ((ch as f32 * max_w as f32 / cw as f32) as i32).max(2))
        } else {
            (cw, ch)
        }
    } else {
        (cw, ch)
    };
    let crop = Rect::new(plan.crop.x, plan.crop.y, cw, ch);
    let fps = if plan.gif { 15.0 } else { info.fps.round().clamp(10.0, 60.0) };
    let frame_dur = 1.0 / fps;

    // Render target reused for every frame.
    let (wic, rt) = unsafe {
        let wic = gfx::wic().CreateBitmap(ow as u32, oh as u32, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad).map_err(|e| e.message().to_string())?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt = gfx::d2d().CreateWicBitmapRenderTarget(&wic, &props).map_err(|e| e.message().to_string())?;
        (wic, rt)
    };
    let p = Painter::new(&rt).map_err(|e| e.message().to_string())?;
    let mut cache = BitmapCache::default();
    let mut render = |img: &Image, t: f64| -> Option<Image> {
        unsafe {
            let bmp = gfx::bitmap(&p.rt, img).ok()?;
            p.rt.BeginDraw();
            p.rt.Clear(Some(&theme::rgb(0x000000)));
            composite(&p, &bmp, img, t, crop, &plan.zooms, &plan.overs, rf(0.0, 0.0, ow as f32, oh as f32), &mut cache);
            p.rt.EndDraw(None, None).ok()?;
            let mut out = Image::new(ow, oh);
            wic.CopyPixels(std::ptr::null(), ow as u32 * 4, &mut out.px).ok()?;
            Some(out)
        }
    };

    let with_audio = !plan.gif && info.has_audio && plan.volume > 0.0;
    let mut mp4 = None;
    let mut gif: Option<media::GifWriter> = None;
    if plan.gif {
        gif = Some(media::GifWriter::create(&plan.out, ow as u16, oh as u16).map_err(|e| format!("Couldn't create the file: {e}"))?);
    } else {
        mp4 = Some(media::Mp4Writer::create(&plan.out, ow as u32, oh as u32, fps as u32, with_audio).map_err(|e| format!("Couldn't start the encoder: {}", e.message()))?);
    }
    let mut audio = if with_audio { media::AudioReader::open(&plan.src) } else { None };

    let half = 0.5 / info.fps;
    let mut next_t = 0.0f64; // next output frame time
    let mut gif_pending: Option<(Image, f64)> = None; // frame and its start time
    let mut gif_cs_acc = 0.0f64;
    let result = (|| -> Result<(), String> {
        for (i, seg) in plan.segs.iter().enumerate() {
            let out0 = seg_out_start(&plan.segs, i);
            // Audio for this segment, sped up or slowed down by resampling.
            if let (Some(a), Some(w)) = (audio.as_mut(), mp4.as_ref()) {
                let raw = a.read(seg.start, seg.end);
                let frames_in = raw.len() / 2;
                let frames_out = (frames_in as f64 / seg.speed).round() as usize;
                let mut out = Vec::with_capacity(frames_out * 2);
                for j in 0..frames_out {
                    let x = j as f64 * seg.speed;
                    let k = (x as usize).min(frames_in.saturating_sub(1));
                    let f = (x - k as f64) as f32;
                    for c in 0..2 {
                        let a0 = raw.get(k * 2 + c).copied().unwrap_or(0.0);
                        let a1 = raw.get((k + 1) * 2 + c).copied().unwrap_or(a0);
                        out.push((a0 + (a1 - a0) * f) * plan.volume);
                    }
                }
                w.audio(&out, out0).map_err(|e| format!("Audio encoding failed: {}", e.message()))?;
            }
            dec.seek(seg.start);
            while let Some((ts, img)) = dec.next() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("cancelled".into());
                }
                if ts < seg.start - half {
                    continue;
                }
                if ts >= seg.end {
                    break;
                }
                let t = out0 + (ts - seg.start) / seg.speed;
                // Sped up: drop frames to keep the output frame rate. Recordings are timestamped
                // in real time, so allow some jitter rather than dropping frames that are a
                // fraction of a millisecond early.
                if t + frame_dur * 0.25 < next_t {
                    continue;
                }
                let frame = render(&img, t).ok_or("Couldn't draw a frame")?;
                if let Some(w) = mp4.as_ref() {
                    w.video(&frame, t, frame_dur).map_err(|e| format!("Encoding failed: {}", e.message()))?;
                }
                if let Some(g) = gif.as_mut() {
                    if let Some((prev, pt)) = gif_pending.take() {
                        gif_cs_acc += (t - pt) * 100.0;
                        let cs = gif_cs_acc.round().max(2.0);
                        gif_cs_acc -= cs;
                        g.frame(&prev, cs as u16).map_err(|e| e.to_string())?;
                    }
                    gif_pending = Some((frame, t));
                }
                // Stay on the output frame grid, but don't try to fill gaps after a jump.
                next_t = (next_t + frame_dur).max(t + frame_dur * 0.5);
                progress.store(((t / total_out) * 1000.0).min(1000.0) as u32, Ordering::Relaxed);
            }
        }
        if let (Some(g), Some((prev, pt))) = (gif.as_mut(), gif_pending.take()) {
            let cs = ((total_out - pt) * 100.0).round().max(2.0);
            g.frame(&prev, cs as u16).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    let result = result.and_then(|()| {
        if let Some(w) = mp4.take() {
            w.finish().map_err(|e| format!("Couldn't finish the file: {}", e.message()))?;
        }
        if let Some(g) = gif.take() {
            g.finish().map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    // Close the writers before deleting a partial file.
    drop(mp4);
    drop(gif);
    match result {
        Ok(()) => Ok(plan.out),
        Err(e) => {
            let _ = std::fs::remove_file(&plan.out);
            Err(e)
        }
    }
}

// ---- Editor -------------------------------------------------------------------------------------

impl VEditor {
    fn s(&self, hwnd: HWND) -> f32 {
        win::dpi_scale(hwnd)
    }

    fn total(&self) -> f64 {
        total(&self.segs)
    }

    // Layout -----------------------------------------------------------------------------------

    fn bar_h(&self, hwnd: HWND) -> f32 {
        48.0 * self.s(hwnd)
    }

    /// (transport row, ruler, segment track, overlay track)
    fn timeline(&self, hwnd: HWND) -> (D2D_RECT_F, D2D_RECT_F, D2D_RECT_F, D2D_RECT_F) {
        let s = self.s(hwnd);
        let (w, h) = win::client_size(hwnd);
        let (w, h) = (w as f32, h as f32);
        let pad = 16.0 * s;
        let over = rf(pad, h - 12.0 * s - 28.0 * s, w - 2.0 * pad, 28.0 * s);
        let segs = rf(pad, over.top - 6.0 * s - 56.0 * s, w - 2.0 * pad, 56.0 * s);
        let ruler = rf(pad, segs.top - 22.0 * s, w - 2.0 * pad, 20.0 * s);
        let transport = rf(0.0, ruler.top - 46.0 * s, w, 44.0 * s);
        (transport, ruler, segs, over)
    }

    fn canvas(&self, hwnd: HWND) -> D2D_RECT_F {
        let (w, _) = win::client_size(hwnd);
        let (transport, ..) = self.timeline(hwnd);
        rf(0.0, self.bar_h(hwnd), w as f32, transport.top - self.bar_h(hwnd))
    }

    /// Where the video sits in the canvas (aspect of the current crop).
    fn video_rect(&self, hwnd: HWND) -> D2D_RECT_F {
        let c = self.canvas(hwnd);
        let s = self.s(hwnd);
        let m = 20.0 * s;
        let (cw, ch) = (c.right - c.left - 2.0 * m, c.bottom - c.top - 2.0 * m);
        let sc = (cw / self.crop.w as f32).min(ch / self.crop.h as f32).max(0.01);
        let (w, h) = (self.crop.w as f32 * sc, self.crop.h as f32 * sc);
        rf((c.left + (c.right - c.left - w) / 2.0).round(), (c.top + (c.bottom - c.top - h) / 2.0).round(), w.round(), h.round())
    }

    /// Screen point -> source pixel, using the crop (not the zoom) so drawing is predictable.
    fn to_src(&self, hwnd: HWND, x: f32, y: f32) -> (f32, f32) {
        let v = self.video_rect(hwnd);
        let sc = (v.right - v.left) / self.crop.w as f32;
        (self.crop.x as f32 + (x - v.left) / sc, self.crop.y as f32 + (y - v.top) / sc)
    }

    fn items(&self, hwnd: HWND) -> Vec<(Item, D2D_RECT_F)> {
        let s = self.s(hwnd);
        let (w, _) = win::client_size(hwnd);
        let b = 34.0 * s;
        let y = (self.bar_h(hwnd) - b) / 2.0;
        let mut v = vec![];
        let mut x = 8.0 * s;
        for t in TOOLS {
            v.push((Item::Tool(t), rf(x, y, b, b)));
            x += b + 1.0 * s;
        }
        x += 10.0 * s;
        v.push((Item::Color, rf(x, y, b, b)));
        x += b + 12.0 * s;
        for it in [Item::Split, Item::Delete] {
            v.push((it, rf(x, y, b, b)));
            x += b + 2.0 * s;
        }
        v.push((Item::Speed, rf(x, y, 56.0 * s, b)));
        x += 58.0 * s;
        v.push((Item::Mute, rf(x, y, b, b)));
        let ew = 92.0 * s;
        let mut rx = w as f32 - 8.0 * s - ew;
        v.push((Item::Export, rf(rx, y, ew, b)));
        rx -= 70.0 * s;
        v.push((Item::Gif, rf(rx, y, 66.0 * s, b)));
        let (tr, ..) = self.timeline(hwnd);
        v.push((Item::Play, rf(16.0 * s, tr.top + 4.0 * s, b, b)));
        v
    }

    fn item_at(&self, hwnd: HWND, x: i32, y: i32) -> Option<Item> {
        self.items(hwnd).into_iter().find(|(_, r)| gfx::rect_contains(r, x as f32, y as f32)).map(|(i, _)| i)
    }

    fn item_rect(&self, hwnd: HWND, it: Item) -> D2D_RECT_F {
        self.items(hwnd).into_iter().find(|(i, _)| *i == it).map(|(_, r)| r).unwrap_or_default()
    }

    /// The visible timeline window: (start, length) in output seconds.
    fn view(&self) -> (f64, f64) {
        let total = self.total().max(0.001);
        let len = if self.view_len <= 0.0 { total } else { self.view_len.clamp(total.min(1.0), total) };
        (self.view_start.clamp(0.0, (total - len).max(0.0)), len)
    }

    fn pps(&self, hwnd: HWND) -> f32 {
        let (_, _, segs, _) = self.timeline(hwnd);
        (segs.right - segs.left) / self.view().1 as f32
    }

    fn t_to_x(&self, hwnd: HWND, t: f64) -> f32 {
        let (_, _, segs, _) = self.timeline(hwnd);
        segs.left + ((t - self.view().0) as f32) * self.pps(hwnd)
    }

    fn x_to_t(&self, hwnd: HWND, x: f32) -> f64 {
        let (_, _, segs, _) = self.timeline(hwnd);
        (self.view().0 + ((x - segs.left) / self.pps(hwnd)) as f64).clamp(0.0, self.total())
    }

    /// Zooms the timeline by `factor` keeping output time `anchor` under the same spot.
    fn zoom_timeline(&mut self, factor: f64, anchor: f64) {
        let (start, len) = self.view();
        let total = self.total().max(0.001);
        let new_len = (len / factor).clamp(total.min(1.0), total);
        let frac = ((anchor - start) / len).clamp(0.0, 1.0);
        self.view_start = (anchor - frac * new_len).clamp(0.0, (total - new_len).max(0.0));
        self.view_len = if (new_len - total).abs() < 1e-6 { 0.0 } else { new_len };
    }

    /// Scrolls the timeline so the playhead stays visible.
    fn follow_playhead(&mut self) {
        let (start, len) = self.view();
        if self.view_len > 0.0 && (self.t < start || self.t > start + len) {
            self.view_start = (self.t - len * 0.1).max(0.0);
        }
    }

    fn seg_rect(&self, hwnd: HWND, i: usize) -> D2D_RECT_F {
        let (_, _, segs, _) = self.timeline(hwnd);
        let x0 = self.t_to_x(hwnd, seg_out_start(&self.segs, i));
        let x1 = x0 + self.segs[i].out_len() as f32 * self.pps(hwnd);
        D2D_RECT_F { left: x0, top: segs.top, right: x1, bottom: segs.bottom }
    }

    /// Time bars in the overlay track: (selection, rect).
    fn time_bars(&self, hwnd: HWND) -> Vec<(Sel, D2D_RECT_F)> {
        let (_, _, _, lane) = self.timeline(hwnd);
        let mut v = vec![];
        let row = |i: usize| lane.top + 2.0 + (i % 2) as f32 * (lane.bottom - lane.top) / 2.0;
        let hh = (lane.bottom - lane.top) / 2.0 - 3.0;
        let mut n = 0;
        for (i, z) in self.zooms.iter().enumerate() {
            v.push((Sel::Zoom(i), D2D_RECT_F { left: self.t_to_x(hwnd, z.start), top: row(n), right: self.t_to_x(hwnd, z.end), bottom: row(n) + hh }));
            n += 1;
        }
        for (i, o) in self.overs.iter().enumerate() {
            v.push((Sel::Over(i), D2D_RECT_F { left: self.t_to_x(hwnd, o.start), top: row(n), right: self.t_to_x(hwnd, o.end), bottom: row(n) + hh }));
            n += 1;
        }
        v
    }

    // State ------------------------------------------------------------------------------------

    fn snapshot(&self) -> Snap {
        Snap { segs: self.segs.clone(), overs: self.overs.clone(), zooms: self.zooms.clone(), crop: self.crop, volume: self.volume }
    }

    fn push_undo(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn restore(&mut self, s: Snap) {
        self.segs = s.segs;
        self.overs = s.overs;
        self.zooms = s.zooms;
        self.crop = s.crop;
        self.volume = s.volume;
        self.sel = None;
        self.sel_seg = None;
        self.editing = None;
        self.t = self.t.min(self.total());
        self.frame_dirty = true;
        self.show_frame();
    }

    fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(s);
        }
    }

    fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(s);
        }
    }

    /// Decodes the frame for the playhead.
    fn show_frame(&mut self) {
        if let Some((_, src)) = out_to_src(&self.segs, self.t) {
            let prev = self.frame.take();
            self.frame = self.dec.frame_at(src, prev.as_ref()).or(prev);
            self.frame_dirty = true;
        }
    }

    fn set_t(&mut self, t: f64) {
        self.t = t.clamp(0.0, self.total());
        self.show_frame();
        if self.playing {
            self.follow_playhead();
        }
    }

    fn play(&mut self, hwnd: HWND, on: bool) {
        self.playing = on;
        unsafe {
            if on {
                if self.t >= self.total() - 0.01 {
                    self.t = 0.0;
                }
                self.play_from = (Instant::now(), self.t);
                self.played = (self.segs.clone(), self.volume);
                SetTimer(Some(hwnd), TIMER_PLAY, 12, None);
                self.player = if self.info.has_audio && self.volume > 0.0 {
                    Some(AudioPreview::start(self.path.clone(), self.segs.clone(), self.volume, self.t))
                } else {
                    None
                };
            } else {
                let _ = KillTimer(Some(hwnd), TIMER_PLAY);
                self.player = None;
            }
        }
        win::invalidate(hwnd);
    }

    fn split(&mut self) {
        let Some((i, src)) = out_to_src(&self.segs, self.t) else { return };
        let s = self.segs[i];
        if src - s.start < 0.05 || s.end - src < 0.05 {
            return;
        }
        self.push_undo();
        self.segs[i].end = src;
        self.segs.insert(i + 1, Seg { start: src, end: s.end, speed: s.speed });
        self.sel_seg = Some(i + 1);
    }

    fn delete(&mut self) {
        if let Some(sel) = self.sel.take() {
            self.push_undo();
            match sel {
                Sel::Over(i) if i < self.overs.len() => {
                    self.overs.remove(i);
                }
                Sel::Zoom(i) if i < self.zooms.len() => {
                    self.zooms.remove(i);
                }
                _ => {}
            }
            self.editing = None;
            return;
        }
        let Some(i) = self.sel_seg.take() else { return };
        if self.segs.len() <= 1 || i >= self.segs.len() {
            toast::show("The video needs at least one part", "Split it first, then delete the part you don't want", Badge::Info, None);
            return;
        }
        // Overlays may be removed below, which would leave `editing` pointing at the wrong one.
        self.commit_text();
        self.push_undo();
        let a = seg_out_start(&self.segs, i);
        let len = self.segs[i].out_len();
        self.segs.remove(i);
        // Keep overlays lined up with the content after the removed part.
        let shift = |t: f64| if t >= a + len { t - len } else if t > a { a } else { t };
        for o in &mut self.overs {
            o.start = shift(o.start);
            o.end = shift(o.end);
        }
        for z in &mut self.zooms {
            z.start = shift(z.start);
            z.end = shift(z.end);
        }
        self.overs.retain(|o| o.end - o.start > 0.05);
        self.zooms.retain(|z| z.end - z.start > 0.05);
        self.set_t(self.t);
    }

    /// The segment the speed control applies to: the selected one, else the one under the playhead.
    fn speed_seg(&self) -> Option<usize> {
        self.sel_seg.filter(|&i| i < self.segs.len()).or_else(|| out_to_src(&self.segs, self.t).map(|(i, _)| i))
    }

    fn speed(&self) -> f64 {
        self.speed_seg().map_or(1.0, |i| self.segs[i].speed)
    }

    fn set_speed(&mut self, sp: f64) {
        if let Some(i) = self.speed_seg() {
            if (self.segs[i].speed - sp).abs() > 1e-9 {
                self.push_undo();
                self.segs[i].speed = sp;
                self.set_t(self.t);
            }
        }
    }

    fn default_span(&self) -> (f64, f64) {
        let end = (self.t + 3.0).min(self.total());
        let start = if end - self.t < 0.5 { (end - 3.0).max(0.0) } else { self.t };
        (start, end)
    }

    fn start_export(&mut self, hwnd: HWND, gif: bool) {
        if self.export.is_some() {
            return;
        }
        self.play(hwnd, false);
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Recording".into());
        let dir = self.path.parent().map(Path::to_path_buf).unwrap_or_else(util::default_video_dir);
        let (ext, filter) = if gif { ("gif", ("GIF animation", "*.gif")) } else { ("mp4", ("MP4 video", "*.mp4")) };
        let Some(out) = crate::save::save_dialog(hwnd, &dir, &format!("{stem} (edited).{ext}"), &[filter], ext) else { return };
        if out == self.path {
            toast::show("Choose a different name", "The original recording is still being read", Badge::Info, None);
            return;
        }
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let plan = Plan {
            src: self.path.clone(),
            out,
            gif,
            segs: self.segs.clone(),
            overs: self.overs.iter().map(|o| {
                let mut o = o.clone();
                if let Shape::Blur { r, .. } = o.a.shape {
                    // The exporter never reads the patch; give it a fresh one so no Rc is shared.
                    o.a.shape = Shape::Blur { r, patch: Rc::new(Image::new(0, 0)) };
                }
                o
            }).collect(),
            zooms: self.zooms.clone(),
            crop: self.crop,
            volume: self.volume,
        };
        let (p2, c2) = (progress.clone(), cancel.clone());
        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            let r = export(plan, p2, c2);
            let ptr = Box::into_raw(Box::new(r));
            unsafe {
                if PostMessageW(Some(HWND(target as *mut _)), WM_EXPORT_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    // The window is gone; nobody will free the result.
                    drop(Box::from_raw(ptr));
                }
            }
        });
        self.export = Some(Export { progress, cancel, gif });
        unsafe {
            SetTimer(Some(hwnd), TIMER_PROGRESS, 100, None);
        }
        win::invalidate(hwnd);
    }

    fn press(&mut self, hwnd: HWND, it: Item) {
        if self.export.is_some() && it != Item::Export {
            return;
        }
        match it {
            Item::Tool(t) => {
                self.tool = t;
                self.editing = None;
            }
            Item::Color => self.flyout = if self.flyout == Some(Item::Color) { None } else { Some(Item::Color) },
            Item::Speed => self.flyout = if self.flyout == Some(Item::Speed) { None } else { Some(Item::Speed) },
            Item::Split => self.split(),
            Item::Delete => self.delete(),
            Item::Mute => {
                self.push_undo();
                self.volume = if self.volume > 0.0 { 0.0 } else { 1.0 };
            }
            Item::Gif => self.start_export(hwnd, true),
            Item::Export => {
                if let Some(e) = &self.export {
                    e.cancel.store(true, Ordering::Relaxed);
                } else {
                    self.start_export(hwnd, false);
                }
            }
            Item::Play => self.play(hwnd, !self.playing),
        }
        win::invalidate(hwnd);
    }

    fn flyout_items(&self, hwnd: HWND) -> Vec<(usize, D2D_RECT_F)> {
        let s = self.s(hwnd);
        match self.flyout {
            Some(Item::Color) => {
                let a = self.item_rect(hwnd, Item::Color);
                (0..PALETTE.len()).map(|i| (i, rf(a.left + 8.0 * s + i as f32 * 32.0 * s, a.bottom + 14.0 * s, 32.0 * s, 32.0 * s))).collect()
            }
            Some(Item::Speed) => {
                let a = self.item_rect(hwnd, Item::Speed);
                (0..SPEEDS.len()).map(|i| (i, rf(a.left + 4.0 * s, a.bottom + 14.0 * s + i as f32 * 32.0 * s, 132.0 * s, 32.0 * s))).collect()
            }
            _ => vec![],
        }
    }

    fn flyout_rect(&self, hwnd: HWND) -> D2D_RECT_F {
        let items = self.flyout_items(hwnd);
        let s = self.s(hwnd);
        match (items.first(), items.last()) {
            (Some(a), Some(b)) => D2D_RECT_F { left: a.1.left - (if self.flyout == Some(Item::Color) { 8.0 } else { 4.0 }) * s, top: a.1.top - 8.0 * s, right: b.1.right + 8.0 * s, bottom: b.1.bottom + 8.0 * s },
            _ => D2D_RECT_F::default(),
        }
    }

    fn sel_rect_src(&self) -> Option<D2D_RECT_F> {
        match self.sel? {
            Sel::Over(i) => self.overs.get(i).map(|o| o.a.bounds()),
            Sel::Zoom(i) => self.zooms.get(i).map(|z| rf(z.r.x as f32, z.r.y as f32, z.r.w as f32, z.r.h as f32)),
        }
    }

    // Painting ---------------------------------------------------------------------------------

    fn paint(&mut self, hwnd: HWND) {
        if self.rt.is_none() {
            let (w, h) = win::client_size(hwnd);
            self.rt = gfx::hwnd_target(hwnd, w as u32, h as u32).ok();
            self.frame_dirty = true;
            self.thumb_bmps.clear();
            self.cache.clear();
        }
        let Some(rt) = self.rt.clone() else { return };
        let Ok(p) = Painter::new(&rt) else { return };
        let t = theme::current();
        let s = self.s(hwnd);
        if self.frame_dirty {
            self.frame_bmp = self.frame.as_ref().and_then(|f| gfx::bitmap(&p.rt, f).ok());
            self.frame_dirty = false;
        }
        // Thumbnails that have arrived since the last paint.
        if let Ok(th) = self.thumbs.lock() {
            if self.thumb_bmps.len() < th.len() {
                self.thumb_bmps.resize(th.len(), None);
            }
            for (i, img) in th.iter().enumerate() {
                if self.thumb_bmps[i].is_none() {
                    if let Some(img) = img {
                        self.thumb_bmps[i] = gfx::bitmap(&p.rt, img).ok();
                    }
                }
            }
        }
        let mut cache = std::mem::take(&mut self.cache);
        unsafe {
            rt.BeginDraw();
            rt.SetTransform(&gfx::identity());
            rt.Clear(Some(&theme::rgb(t.backdrop_rgb)));
            let canvas = self.canvas(hwnd);
            p.fill(D2D_RECT_F { left: 0.0, top: canvas.top, right: canvas.right, bottom: canvas.bottom }, t.backdrop);
            p.line(0.0, canvas.top + 0.5, canvas.right, canvas.top + 0.5, t.divider, 1.0);

            // Video with overlays.
            let vr = self.video_rect(hwnd);
            p.panel(gfx::inset(vr, -1.0), 2.0, rgba(0, 0.0), rgba(0, 0.0), 12.0 * s);
            p.fill(vr, theme::rgb(0x000000));
            if let (Some(bmp), Some(frame)) = (&self.frame_bmp, &self.frame) {
                composite(&p, bmp, frame, self.t, self.crop, &self.zooms, &self.overs, vr, &mut cache);
            }
            // In-progress drawing and selection, in crop coordinates.
            let sc = (vr.right - vr.left) / self.crop.w as f32;
            let m = gfx::scale_translate(sc, vr.left - self.crop.x as f32 * sc, vr.top - self.crop.y as f32 * sc);
            rt.SetTransform(&m);
            match &self.drag {
                Some(Drag::Draw(a, b)) => {
                    let r = D2D_RECT_F { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) };
                    match self.tool {
                        Tool::Arrow => annot::draw(&p, &self.annot(Shape::Arrow(*a, *b)), &mut cache),
                        Tool::Rect => annot::draw(&p, &self.annot(Shape::Rect(*a, *b)), &mut cache),
                        Tool::Spotlight => {
                            let sp = Annot { style: 0, ..self.annot(Shape::Spotlight(*a, *b)) };
                            annot::draw_all(&p, std::iter::once(&sp), &mut cache);
                        }
                        Tool::Zoom => {
                            let z = self.zoom_rect(*a, *b);
                            p.fill(rf(z.x as f32, z.y as f32, z.w as f32, z.h as f32), rgba(0xFFFFFF, 0.12));
                            p.stroke(rf(z.x as f32, z.y as f32, z.w as f32, z.h as f32), t.accent, 2.0 / sc);
                        }
                        _ => {
                            p.fill(r, rgba(0x808080, 0.3));
                            p.stroke(r, if self.tool == Tool::Crop { theme::rgb(0xFFFFFF) } else { t.accent }, 2.0 / sc);
                        }
                    }
                }
                Some(Drag::Stroke(pts)) => {
                    let shape = if self.tool == Tool::Highlighter { Shape::Highlighter(pts.clone()) } else { Shape::Pen(pts.clone()) };
                    annot::draw(&p, &self.annot(shape), &mut cache);
                }
                _ => {}
            }
            if let Some(r) = self.sel_rect_src() {
                let dash = gfx::stroke_style(D2D1_CAP_STYLE_FLAT, D2D1_LINE_JOIN_MITER, D2D1_DASH_STYLE_DASH);
                rt.DrawRectangle(&r, p.b(t.accent), 1.5 / sc, &dash);
            }
            if let Some(i) = self.editing {
                if let Some(o) = self.overs.get(i) {
                    if let Shape::Text { at, text } = &o.a.shape {
                        let (cx, cy, chh) = annot::caret_pos(text, o.a.ts());
                        p.line(at.0 + cx + 1.0, at.1 + cy, at.0 + cx + 1.0, at.1 + cy + chh, theme::rgb(o.a.color), 2.0 / sc);
                    }
                }
            }
            rt.SetTransform(&gfx::identity());

            self.draw_timeline(&p, &t, hwnd);
            self.draw_toolbar(&p, &t, hwnd);
            self.draw_flyout(&p, &t, hwnd);
            if rt.EndDraw(None, None).is_err() {
                // Device lost: recreate the target and everything made from it on the next paint.
                self.rt = None;
                win::invalidate(hwnd);
            }
        }
        self.cache = cache;
    }

    fn draw_toolbar(&self, p: &Painter, t: &Theme, hwnd: HWND) {
        let s = self.s(hwnd);
        for (it, r) in self.items(hwnd) {
            let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
            let active = matches!(it, Item::Tool(tt) if tt == self.tool) || self.flyout == Some(it);
            if it == Item::Export {
                let label = match &self.export {
                    Some(e) => format!("{}%  Cancel", e.progress.load(Ordering::Relaxed) / 10),
                    None => "Export".to_string(),
                };
                if let Some(e) = &self.export {
                    p.round(r, 4.0 * s, t.selected);
                    let f = e.progress.load(Ordering::Relaxed) as f32 / 1000.0;
                    p.round(rf(r.left, r.top, (r.right - r.left) * f, r.bottom - r.top), 4.0 * s, theme::with_alpha(t.accent, 0.5));
                    p.text(&label, r, 13.0 * s, 600, t.text, Align::Center);
                } else {
                    p.round(r, 4.0 * s, if self.hover == Some(it) { theme::with_alpha(t.accent, 0.9) } else { t.accent });
                    icons::draw(p, Icon::Film, r.left + 20.0 * s, cy, 16.0 * s, t.on_accent);
                    p.text(&label, rf(r.left + 32.0 * s, r.top, r.right - r.left - 38.0 * s, r.bottom - r.top), 14.0 * s, 600, t.on_accent, Align::Center);
                }
                continue;
            }
            if active {
                p.round(r, 4.0 * s, t.selected);
            } else if self.hover == Some(it) {
                p.round(r, 4.0 * s, t.hover);
            }
            let col = if matches!(it, Item::Tool(tt) if tt == self.tool) { t.accent } else { t.text };
            match it {
                Item::Tool(tt) => {
                    let icon = match tt {
                        Tool::Select => Icon::Pointer,
                        Tool::Text => Icon::Text,
                        Tool::Arrow => Icon::Arrow,
                        Tool::Rect => Icon::Rect,
                        Tool::Pen => Icon::Pen,
                        Tool::Highlighter => Icon::Highlighter,
                        Tool::Step => Icon::Step,
                        Tool::Spotlight => Icon::Spotlight,
                        Tool::Blur => Icon::Blur,
                        Tool::Zoom => Icon::Zoom,
                        Tool::Crop => Icon::Crop,
                    };
                    icons::draw(p, icon, cx, cy, 16.0 * s, col);
                    if tt == self.tool {
                        p.round(rf(cx - 7.0 * s, r.bottom - 3.0 * s, 14.0 * s, 3.0 * s), 1.5 * s, t.accent);
                    }
                }
                Item::Color => {
                    p.ellipse(cx, cy, 8.0 * s, 8.0 * s, theme::rgb(self.color));
                    p.ellipse_stroke(cx, cy, 8.0 * s, 8.0 * s, t.surface_border, 1.0);
                }
                Item::Split => icons::draw(p, Icon::Scissors, cx, cy, 16.0 * s, t.text),
                Item::Delete => icons::draw(p, Icon::Trash, cx, cy, 16.0 * s, t.text),
                Item::Speed => {
                    p.text(&format!("{}×", self.speed()), rf(r.left, r.top, r.right - r.left - 14.0 * s, r.bottom - r.top), 13.0 * s, 600, t.text, Align::Center);
                    icons::draw(p, Icon::ChevronDown, r.right - 12.0 * s, cy, 9.0 * s, t.text_dim);
                }
                Item::Mute => {
                    let muted = self.volume <= 0.0;
                    icons::draw(p, Icon::Speaker, cx, cy, 16.0 * s, if muted { t.text_dim } else { t.text });
                    if muted {
                        p.line(cx - 7.0 * s, cy + 7.0 * s, cx + 7.0 * s, cy - 7.0 * s, t.text_dim, 1.5 * s);
                    }
                }
                Item::Gif => p.text("GIF", r, 13.0 * s, 700, t.text, Align::Center),
                Item::Play => {
                    p.ellipse(cx, cy, 17.0 * s, 17.0 * s, if self.hover == Some(it) { theme::with_alpha(t.accent, 0.9) } else { t.accent });
                    icons::draw(p, if self.playing { Icon::Pause } else { Icon::Play }, cx + if self.playing { 0.0 } else { 1.0 * s }, cy, 14.0 * s, t.on_accent);
                }
                Item::Export => {}
            }
        }
        if let Some((_, r)) = self.kfocus.and_then(|i| self.items(hwnd).get(i).copied()) {
            p.round_stroke(gfx::inset(r, -2.0 * s), 6.0 * s, t.text, 2.0 * s);
        }
        let div = |x: f32| p.line(x, 14.0 * s, x, self.bar_h(hwnd) - 14.0 * s, t.divider, 1.0);
        div(self.item_rect(hwnd, Item::Color).left - 6.0 * s);
        div(self.item_rect(hwnd, Item::Split).left - 6.0 * s);
        // Tooltip.
        if let (Some(it), None, None) = (self.hover, self.flyout, &self.drag) {
            let tip = match it {
                Item::Tool(Tool::Select) => "Select and move  (V)",
                Item::Tool(Tool::Text) => "Text  (T)",
                Item::Tool(Tool::Arrow) => "Arrow  (A)",
                Item::Tool(Tool::Rect) => "Box  (R)",
                Item::Tool(Tool::Pen) => "Pen  (P)",
                Item::Tool(Tool::Highlighter) => "Highlighter  (H)",
                Item::Tool(Tool::Step) => "Numbered step  (N)",
                Item::Tool(Tool::Spotlight) => "Spotlight: darken everything else  (L)",
                Item::Tool(Tool::Blur) => "Blur an area  (B)",
                Item::Tool(Tool::Zoom) => "Zoom in on an area  (Z)",
                Item::Tool(Tool::Crop) => "Crop the whole video  (C)",
                Item::Color => "Colour",
                Item::Split => "Split at the playhead  (S)",
                Item::Delete => "Delete the selected part or item  (Delete)",
                Item::Speed => "Speed of the selected part",
                Item::Mute => "Mute audio  (M)",
                Item::Gif => "Export as GIF",
                Item::Export => "Export as MP4  (Ctrl+E)",
                Item::Play => "Play / pause  (Space)",
            };
            let r = self.item_rect(hwnd, it);
            let (tw, _) = gfx::measure(tip, 12.0 * s, 400);
            let (w, h) = (tw + 18.0 * s, 28.0 * s);
            let (cw, _) = win::client_size(hwnd);
            let x = ((r.left + r.right) / 2.0 - w / 2.0).clamp(4.0, cw as f32 - w - 4.0);
            let y = if it == Item::Play { r.top - h - 6.0 * s } else { r.bottom + 8.0 * s };
            p.panel(rf(x, y, w, h), 6.0 * s, t.surface, t.surface_border, 6.0 * s);
            p.text(tip, rf(x, y, w, h), 12.0 * s, 400, t.text, Align::Center);
        }
    }

    fn draw_flyout(&self, p: &Painter, t: &Theme, hwnd: HWND) {
        if self.flyout.is_none() {
            return;
        }
        let s = self.s(hwnd);
        p.panel(self.flyout_rect(hwnd), 8.0 * s, t.surface, t.surface_border, 12.0 * s);
        let (mx, my) = (self.mouse.0 as f32, self.mouse.1 as f32);
        for (i, r) in self.flyout_items(hwnd) {
            let hover = gfx::rect_contains(&r, mx, my);
            let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
            if self.flyout == Some(Item::Color) {
                if PALETTE[i] == self.color {
                    p.ellipse_stroke(cx, cy, 13.0 * s, 13.0 * s, t.text, 2.0 * s);
                } else if hover {
                    p.ellipse_stroke(cx, cy, 13.0 * s, 13.0 * s, t.text_dim, 1.0 * s);
                }
                p.ellipse(cx, cy, 10.0 * s, 10.0 * s, theme::rgb(PALETTE[i]));
            } else {
                if hover {
                    p.round(r, 4.0 * s, t.hover);
                }
                if (SPEEDS[i] - self.speed()).abs() < 1e-9 {
                    icons::draw(p, Icon::Check, r.left + 16.0 * s, cy, 14.0 * s, t.accent);
                }
                p.text(&format!("{}×", SPEEDS[i]), rf(r.left + 34.0 * s, r.top, 90.0 * s, r.bottom - r.top), 13.0 * s, 400, t.text, Align::Left);
            }
        }
    }

    fn draw_timeline(&self, p: &Painter, t: &Theme, hwnd: HWND) {
        let s = self.s(hwnd);
        let (transport, ruler, segs_area, lane) = self.timeline(hwnd);
        let (w, h) = win::client_size(hwnd);
        p.fill(rf(0.0, transport.top, w as f32, h as f32 - transport.top), theme::rgb(t.backdrop_rgb));
        p.line(0.0, transport.top + 0.5, w as f32, transport.top + 0.5, t.divider, 1.0);
        // Time and info.
        let label = format!("{}  /  {}", fmt_time(self.t), fmt_time(self.total()));
        p.text(&label, rf(62.0 * s, transport.top, 220.0 * s, transport.bottom - transport.top), 14.0 * s, 600, t.text, Align::Left);
        let info = format!(
            "{} × {}{}",
            self.crop.w,
            self.crop.h,
            if self.volume <= 0.0 { "  ·  muted" } else { "" }
        );
        p.text(&info, rf(w as f32 - 320.0 * s, transport.top, 304.0 * s, transport.bottom - transport.top), 12.0 * s, 400, t.text_dim, Align::Right);

        // Everything on the timeline is clipped to the track area (it can be zoomed and scrolled).
        let track = D2D_RECT_F { left: segs_area.left - 2.0, top: ruler.top, right: segs_area.right + 2.0, bottom: lane.bottom + 2.0 };
        unsafe {
            p.rt.PushAxisAlignedClip(&track, D2D1_ANTIALIAS_MODE_ALIASED);
        }
        let (vstart, vlen) = self.view();
        if self.view_len > 0.0 {
            let z = format!("Timeline {:.0}×  ·  Ctrl+scroll to zoom, scroll to move", self.total() / vlen);
            p.text(&z, rf(w as f32 - 640.0 * s, transport.top, 300.0 * s, transport.bottom - transport.top), 11.5 * s, 400, t.text_dim, Align::Right);
        }
        // Ruler ticks.
        let pps = self.pps(hwnd);
        let step = [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0].into_iter().find(|st| *st as f32 * pps >= 70.0 * s).unwrap_or(600.0);
        let mut k = (vstart / step).floor() * step;
        while k <= vstart + vlen + 1e-6 {
            let x = self.t_to_x(hwnd, k);
            p.line(x, ruler.bottom - 6.0 * s, x, ruler.bottom, t.text_dim, 1.0);
            p.text(&fmt_time(k), rf(x + 3.0 * s, ruler.top, 60.0 * s, ruler.bottom - ruler.top - 4.0 * s), 10.5 * s, 400, t.text_dim, Align::Left);
            k += step;
        }

        // Segments with thumbnails.
        for (i, seg) in self.segs.iter().enumerate() {
            let r = self.seg_rect(hwnd, i);
            let inner = gfx::inset(r, 1.0);
            p.round(inner, 6.0 * s, theme::rgb(0x101010));
            unsafe {
                p.rt.PushAxisAlignedClip(&inner, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            let th = (inner.bottom - inner.top).max(1.0);
            let tw = (th * self.info.w as f32 / self.info.h.max(1) as f32).max(1.0);
            // Only draw the thumbnails that are on screen.
            let mut x = inner.left;
            if x < track.left - tw {
                x += ((track.left - x) / tw).floor() * tw;
            }
            while x < inner.right.min(track.right) {
                let src = seg.start + ((x + tw / 2.0 - r.left) / pps) as f64 * seg.speed;
                let idx = (src / self.thumb_step).round() as usize;
                if let Some(Some(b)) = self.thumb_bmps.get(idx.min(self.thumb_bmps.len().saturating_sub(1))) {
                    unsafe {
                        p.rt.DrawBitmap(b, Some(&rf(x, inner.top, tw, th)), 0.9, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    }
                }
                x += tw;
            }
            unsafe {
                p.rt.PopAxisAlignedClip();
            }
            let selected = self.sel_seg == Some(i);
            p.round_stroke(inner, 6.0 * s, if selected { t.accent } else { rgba(0xFFFFFF, 0.25) }, if selected { 2.5 * s } else { 1.0 });
            // Trim handles.
            for hx in [inner.left + 4.0 * s, inner.right - 4.0 * s] {
                p.round(rf(hx - 2.0 * s, inner.top + th / 2.0 - 10.0 * s, 4.0 * s, 20.0 * s), 2.0 * s, rgba(0xFFFFFF, if selected { 0.95 } else { 0.6 }));
            }
            if (seg.speed - 1.0).abs() > 1e-9 {
                let lbl = format!("{}×", seg.speed);
                let lr = rf(inner.left + 10.0 * s, inner.top + 4.0 * s, 40.0 * s, 18.0 * s);
                p.round(lr, 9.0 * s, rgba(0x000000, 0.7));
                p.text(&lbl, lr, 11.0 * s, 700, theme::rgb(0xFFFFFF), Align::Center);
            }
        }

        // Overlay and zoom bars.
        p.round(lane, 4.0 * s, theme::with_alpha(t.text, 0.04));
        for (sel, r) in self.time_bars(hwnd) {
            let selected = self.sel == Some(sel);
            let (col, label) = match sel {
                Sel::Zoom(_) => (t.accent, "Zoom".to_string()),
                Sel::Over(i) => {
                    let o = &self.overs[i];
                    let l = match &o.a.shape {
                        Shape::Text { text, .. } => format!("“{}”", text.lines().next().unwrap_or("")),
                        Shape::Arrow(..) => "Arrow".into(),
                        Shape::Rect(..) => "Box".into(),
                        Shape::Blur { .. } => "Blur".into(),
                        _ => "Drawing".into(),
                    };
                    let c = if matches!(o.a.shape, Shape::Blur { .. }) { 0x8A8A8A } else { o.a.color };
                    (theme::rgb(c), l)
                }
            };
            p.round(r, 3.0 * s, theme::with_alpha(col, if selected { 0.95 } else { 0.6 }));
            if selected {
                p.round_stroke(r, 3.0 * s, theme::rgb(0xFFFFFF), 1.5 * s);
            }
            p.text(&label, rf(r.left + 5.0 * s, r.top, (r.right - r.left - 8.0 * s).max(0.0), r.bottom - r.top), 10.0 * s, 600, theme::rgb(0xFFFFFF), Align::Left);
        }

        unsafe {
            p.rt.PopAxisAlignedClip();
        }
        // Playhead.
        let x = self.t_to_x(hwnd, self.t);
        if x < track.left || x > track.right {
            return;
        }
        p.line(x, ruler.top, x, lane.bottom, t.accent, 2.0 * s);
        if let Some(g) = gfx::path(&[(x - 6.0 * s, ruler.top), (x + 6.0 * s, ruler.top), (x, ruler.top + 8.0 * s)], true, true) {
            p.geom_fill(&g, t.accent);
        }
    }

    // Input ------------------------------------------------------------------------------------

    /// A zoom rectangle from two corners, with the crop's aspect ratio, kept inside the crop.
    fn zoom_rect(&self, a: (f32, f32), b: (f32, f32)) -> Rect {
        let aspect = self.crop.w as f32 / self.crop.h as f32;
        let mut w = (a.0 - b.0).abs().max(16.0);
        let mut h = (a.1 - b.1).abs().max(16.0);
        if w / h > aspect {
            h = w / aspect;
        } else {
            w = h * aspect;
        }
        w = w.min(self.crop.w as f32);
        h = h.min(self.crop.h as f32);
        let x = if b.0 < a.0 { a.0 - w } else { a.0 };
        let y = if b.1 < a.1 { a.1 - h } else { a.1 };
        let x = x.clamp(self.crop.x as f32, (self.crop.right() as f32 - w).max(self.crop.x as f32));
        let y = y.clamp(self.crop.y as f32, (self.crop.bottom() as f32 - h).max(self.crop.y as f32));
        Rect::new(x as i32, y as i32, w as i32, h as i32)
    }

    fn hit_canvas(&self, x: f32, y: f32) -> Option<Sel> {
        if let Some(i) = self.overs.iter().rposition(|o| self.t >= o.start && self.t <= o.end && o.a.hit(x, y)) {
            return Some(Sel::Over(i));
        }
        self.zooms
            .iter()
            .position(|z| self.t >= z.start && self.t <= z.end && z.r.contains(x as i32, y as i32))
            .map(Sel::Zoom)
    }

    fn commit_text(&mut self) {
        if let Some(i) = self.editing.take() {
            if let Some(o) = self.overs.get(i) {
                if o.a.is_degenerate() {
                    self.overs.remove(i);
                    self.sel = None;
                }
            }
        }
    }

    fn on_down(&mut self, hwnd: HWND, x: i32, y: i32, dbl: bool) {
        self.mouse = (x, y);
        let (fx, fy) = (x as f32, y as f32);
        if self.flyout.is_some() {
            let fr = self.flyout_rect(hwnd);
            if gfx::rect_contains(&fr, fx, fy) {
                if let Some((i, _)) = self.flyout_items(hwnd).into_iter().find(|(_, r)| gfx::rect_contains(r, fx, fy)) {
                    if self.flyout == Some(Item::Color) {
                        self.color = PALETTE[i];
                        if let Some(Sel::Over(o)) = self.sel.filter(|s| matches!(s, Sel::Over(o) if *o < self.overs.len())) {
                            self.push_undo();
                            self.overs[o].a.color = self.color;
                        }
                    } else {
                        self.set_speed(SPEEDS[i]);
                    }
                    self.flyout = None;
                }
                win::invalidate(hwnd);
                return;
            }
            let opener = self.item_at(hwnd, x, y);
            let same = opener == self.flyout;
            self.flyout = None;
            win::invalidate(hwnd);
            if same || !matches!(opener, Some(Item::Color) | Some(Item::Speed)) {
                return;
            }
        }
        if let Some(it) = self.item_at(hwnd, x, y) {
            self.press(hwnd, it);
            return;
        }
        if self.export.is_some() {
            return;
        }
        let (_, ruler, segs, lane) = self.timeline(hwnd);
        unsafe {
            SetCapture(hwnd);
        }
        // Timeline.
        if gfx::rect_contains(&ruler, fx, fy) {
            self.play(hwnd, false);
            self.drag = Some(Drag::Scrub);
            self.set_t(self.x_to_t(hwnd, fx));
            win::invalidate(hwnd);
            return;
        }
        if gfx::rect_contains(&segs, fx, fy) {
            let grip = 8.0 * self.s(hwnd);
            for i in 0..self.segs.len() {
                let r = self.seg_rect(hwnd, i);
                if fx >= r.left - grip && fx <= r.right + grip {
                    let edge = if (fx - r.left).abs() <= grip {
                        Some(Edge::Start)
                    } else if (fx - r.right).abs() <= grip {
                        Some(Edge::End)
                    } else {
                        None
                    };
                    if let Some(edge) = edge {
                        self.push_undo();
                        self.sel_seg = Some(i);
                        self.drag = Some(Drag::TrimSeg { idx: i, edge });
                        win::invalidate(hwnd);
                        return;
                    }
                    if fx >= r.left && fx <= r.right {
                        self.sel_seg = Some(i);
                        self.sel = None;
                        self.play(hwnd, false);
                        self.set_t(self.x_to_t(hwnd, fx));
                        self.drag = Some(Drag::Scrub);
                        win::invalidate(hwnd);
                        return;
                    }
                }
            }
        }
        if gfx::rect_contains(&lane, fx, fy) {
            let grip = 6.0 * self.s(hwnd);
            if let Some((sel, r)) = self.time_bars(hwnd).into_iter().rev().find(|(_, r)| fx >= r.left - grip && fx <= r.right + grip && fy >= r.top && fy <= r.bottom) {
                let edge = if (fx - r.left).abs() <= grip { Edge::Start } else if (fx - r.right).abs() <= grip { Edge::End } else { Edge::Whole };
                self.push_undo();
                self.sel = Some(sel);
                self.sel_seg = None;
                self.drag = Some(Drag::TimeBar { sel, edge, last_t: self.x_to_t(hwnd, fx) });
            } else {
                self.sel = None;
            }
            win::invalidate(hwnd);
            return;
        }
        // Canvas.
        if !gfx::rect_contains(&self.canvas(hwnd), fx, fy) {
            return;
        }
        self.play(hwnd, false);
        let pnt = self.to_src(hwnd, fx, fy);
        match self.tool {
            Tool::Select => {
                self.commit_text();
                self.sel = self.hit_canvas(pnt.0, pnt.1);
                if let Some(sel) = self.sel {
                    if let (true, Sel::Over(i)) = (dbl, sel) {
                        if matches!(self.overs[i].a.shape, Shape::Text { .. }) {
                            self.editing = Some(i);
                            win::invalidate(hwnd);
                            return;
                        }
                    }
                    self.push_undo();
                    self.drag = Some(Drag::MoveOver { idx: sel, last: pnt });
                }
            }
            Tool::Text => {
                // Commit first: it may remove an empty text box and shift the indices.
                self.commit_text();
                if let Some(Sel::Over(i)) = self.hit_canvas(pnt.0, pnt.1).filter(|s| matches!(s, Sel::Over(i) if matches!(self.overs[*i].a.shape, Shape::Text { .. }))) {
                    self.editing = Some(i);
                    self.sel = Some(Sel::Over(i));
                } else {
                    self.push_undo();
                    let (start, end) = self.default_span();
                    let size = annot::text_size(self.weight) * self.k;
                    self.overs.push(Over { a: self.annot(Shape::Text { at: (pnt.0, pnt.1 - size * 0.65), text: String::new() }), start, end });
                    self.editing = Some(self.overs.len() - 1);
                    self.sel = Some(Sel::Over(self.overs.len() - 1));
                }
            }
            Tool::Pen | Tool::Highlighter => self.drag = Some(Drag::Stroke(vec![pnt])),
            Tool::Step => {
                let n = self.overs.iter().filter_map(|o| if let Shape::Step { n, .. } = o.a.shape { Some(n) } else { None }).max().unwrap_or(0) + 1;
                let (start, end) = self.default_span();
                self.add_over(self.annot(Shape::Step { at: pnt, n }), start, end);
            }
            _ => self.drag = Some(Drag::Draw(pnt, pnt)),
        }
        win::invalidate(hwnd);
    }

    fn on_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        self.mouse = (x, y);
        let h = if self.drag.is_none() { self.item_at(hwnd, x, y) } else { None };
        if h != self.hover || self.flyout.is_some() {
            self.hover = h;
            win::invalidate(hwnd);
        }
        let Some(mut drag) = self.drag.take() else { return };
        let fx = x as f32;
        match &mut drag {
            Drag::Scrub => self.set_t(self.x_to_t(hwnd, fx)),
            Drag::Draw(_, b) => *b = self.to_src(hwnd, fx, y as f32),
            Drag::Stroke(pts) => {
                let p2 = self.to_src(hwnd, fx, y as f32);
                if let Some(l) = pts.last() {
                    if (l.0 - p2.0).abs() + (l.1 - p2.1).abs() >= 1.5 {
                        pts.push(p2);
                    }
                }
            }
            Drag::MoveOver { idx, last } => {
                let pnt = self.to_src(hwnd, fx, y as f32);
                let (dx, dy) = (pnt.0 - last.0, pnt.1 - last.1);
                match *idx {
                    Sel::Over(i) => {
                        if let Some(o) = self.overs.get_mut(i) {
                            o.a.translate(dx, dy);
                        }
                    }
                    Sel::Zoom(i) => {
                        if let Some(z) = self.zooms.get_mut(i) {
                            let c = self.crop;
                            z.r.x = (z.r.x + dx.round() as i32).clamp(c.x, c.right() - z.r.w);
                            z.r.y = (z.r.y + dy.round() as i32).clamp(c.y, c.bottom() - z.r.h);
                        }
                    }
                }
                *last = pnt;
            }
            Drag::TrimSeg { idx, edge } => {
                let i = *idx;
                let start_out = seg_out_start(&self.segs, i);
                let seg = self.segs[i];
                // Not x_to_t: that is clamped to the current length, which would stop the last
                // part from being extended.
                let t_mouse = self.view().0 + ((fx - self.timeline(hwnd).2.left) / self.pps(hwnd)) as f64;
                match edge {
                    Edge::Start => {
                        // Moving the left edge changes where this part starts in the source.
                        let delta = (t_mouse - start_out) * seg.speed;
                        self.segs[i].start = clamp(seg.start + delta, 0.0, seg.end - 0.1);
                    }
                    _ => {
                        let new_end = seg.start + (t_mouse - start_out).max(0.1) * seg.speed;
                        self.segs[i].end = clamp(new_end, seg.start + 0.1, self.info.duration);
                    }
                }
                let t = if *edge == Edge::Start { seg_out_start(&self.segs, i) } else { seg_out_start(&self.segs, i) + self.segs[i].out_len() - 0.001 };
                self.set_t(t);
            }
            Drag::TimeBar { sel, edge, last_t } => {
                let t = self.x_to_t(hwnd, fx);
                let dt = t - *last_t;
                *last_t = t;
                let total = self.total();
                let apply = |start: &mut f64, end: &mut f64| match edge {
                    Edge::Start => *start = clamp(*start + dt, 0.0, *end - 0.1),
                    Edge::End => *end = clamp(*end + dt, *start + 0.1, total),
                    Edge::Whole => {
                        let len = *end - *start;
                        *start = (*start + dt).clamp(0.0, (total - len).max(0.0));
                        *end = *start + len;
                    }
                };
                match *sel {
                    Sel::Over(i) => {
                        if let Some(o) = self.overs.get_mut(i) {
                            apply(&mut o.start, &mut o.end);
                        }
                    }
                    Sel::Zoom(i) => {
                        if let Some(z) = self.zooms.get_mut(i) {
                            apply(&mut z.start, &mut z.end);
                        }
                    }
                }
                self.set_t(t);
            }
        }
        self.drag = Some(drag);
        win::invalidate(hwnd);
    }

    fn on_up(&mut self, hwnd: HWND) {
        unsafe {
            let _ = ReleaseCapture();
        }
        match self.drag.take() {
            Some(Drag::Stroke(pts)) if pts.len() > 1 => {
                let shape = if self.tool == Tool::Highlighter { Shape::Highlighter(pts) } else { Shape::Pen(pts) };
                let (start, end) = self.default_span();
                self.add_over(self.annot(shape), start, end);
            }
            Some(Drag::Draw(a, b)) => {
                let small = (a.0 - b.0).abs() < 4.0 && (a.1 - b.1).abs() < 4.0;
                let (start, end) = self.default_span();
                match self.tool {
                    _ if small => {}
                    Tool::Arrow => self.add_over(self.annot(Shape::Arrow(a, b)), start, end),
                    Tool::Rect => self.add_over(self.annot(Shape::Rect(a, b)), start, end),
                    Tool::Spotlight => self.add_over(self.annot(Shape::Spotlight(a, b)), start, end),
                    Tool::Blur => {
                        let r = Rect::from_points(a.0 as i32, a.1 as i32, b.0 as i32, b.1 as i32);
                        let blur = Annot { shape: Shape::Blur { r, patch: Rc::new(Image::new(0, 0)) }, color: 0, weight: 0, k: 1.0, style: 0 };
                        self.add_over(blur, 0.0, self.total());
                        toast::show("Blur added for the whole video", "Drag its ends in the timeline to shorten it", Badge::Info, None);
                    }
                    Tool::Zoom => {
                        let r = self.zoom_rect(a, b);
                        self.push_undo();
                        self.zooms.push(Zoom { r, start, end });
                        self.sel = Some(Sel::Zoom(self.zooms.len() - 1));
                    }
                    Tool::Crop => {
                        let r = Rect::from_points(a.0 as i32, a.1 as i32, b.0 as i32, b.1 as i32)
                            .intersect(&Rect::new(0, 0, self.info.w, self.info.h));
                        if r.w >= 32 && r.h >= 32 {
                            self.push_undo();
                            self.crop = Rect::new(r.x, r.y, r.w & !1, r.h & !1);
                            self.zooms.clear();
                            self.tool = Tool::Select;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        win::invalidate(hwnd);
    }

    /// A new annotation in the current colour, size and style.
    fn annot(&self, shape: Shape) -> Annot {
        Annot { shape, color: self.color, weight: self.weight, k: self.k, style: self.style }
    }

    /// Adds an overlay (undoably) and selects it.
    fn add_over(&mut self, a: Annot, start: f64, end: f64) {
        self.push_undo();
        self.overs.push(Over { a, start, end });
        self.sel = Some(Sel::Over(self.overs.len() - 1));
    }

    fn on_key(&mut self, hwnd: HWND, vk: VIRTUAL_KEY) -> bool {
        let ctrl = win::ctrl();
        if self.editing.is_some() && !ctrl {
            if vk == VK_ESCAPE {
                self.commit_text();
                win::invalidate(hwnd);
                return true;
            }
            return false;
        }
        if ctrl {
            if vk == VK_OEM_PLUS || vk == VK_ADD || vk == VK_OEM_MINUS || vk == VK_SUBTRACT {
                self.zoom_timeline(if vk == VK_OEM_PLUS || vk == VK_ADD { 1.5 } else { 1.0 / 1.5 }, self.t);
                win::invalidate(hwnd);
                return true;
            }
            match vk.0 as u8 {
                b'0' => self.view_len = 0.0,
                b'Z' if win::shift() => self.redo(),
                b'Z' => self.undo(),
                b'Y' => self.redo(),
                b'E' => self.start_export(hwnd, win::shift()),
                _ => return false,
            }
            win::invalidate(hwnd);
            return true;
        }
        let frame = 1.0 / self.info.fps;
        match vk {
            VK_TAB => {
                let n = self.items(hwnd).len();
                self.kfocus = Some(match (self.kfocus, win::shift()) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                });
            }
            VK_RETURN | VK_SPACE if self.kfocus.is_some() => {
                if let Some((it, _)) = self.items(hwnd).get(self.kfocus.unwrap()).copied() {
                    self.press(hwnd, it);
                }
            }
            VK_ESCAPE if self.kfocus.is_some() => self.kfocus = None,
            VK_SPACE => self.play(hwnd, !self.playing),
            VK_LEFT => {
                self.play(hwnd, false);
                self.set_t(self.t - if win::shift() { 1.0 } else { frame });
            }
            VK_RIGHT => {
                self.play(hwnd, false);
                self.set_t(self.t + if win::shift() { 1.0 } else { frame });
            }
            VK_HOME => self.set_t(0.0),
            VK_END => self.set_t(self.total()),
            VK_DELETE | VK_BACK => self.delete(),
            VK_ESCAPE => {
                if self.flyout.is_some() {
                    self.flyout = None;
                } else if self.sel.is_some() || self.sel_seg.is_some() {
                    self.sel = None;
                    self.sel_seg = None;
                } else {
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            _ => {
                let tool = match vk.0 as u8 {
                    b'V' => Some(Tool::Select),
                    b'T' => Some(Tool::Text),
                    b'A' => Some(Tool::Arrow),
                    b'R' => Some(Tool::Rect),
                    b'B' => Some(Tool::Blur),
                    b'Z' => Some(Tool::Zoom),
                    b'C' => Some(Tool::Crop),
                    b'P' => Some(Tool::Pen),
                    b'H' => Some(Tool::Highlighter),
                    b'N' => Some(Tool::Step),
                    b'L' => Some(Tool::Spotlight),
                    _ => None,
                };
                if let Some(t) = tool {
                    self.tool = t;
                } else if vk.0 as u8 == b'S' {
                    self.split();
                } else if vk.0 as u8 == b'M' {
                    self.press(hwnd, Item::Mute);
                } else if (b'1'..=b'8').contains(&(vk.0 as u8)) {
                    self.color = PALETTE[(vk.0 as u8 - b'1') as usize];
                } else {
                    return false;
                }
            }
        }
        win::invalidate(hwnd);
        true
    }

    fn on_char(&mut self, hwnd: HWND, ch: u32) {
        let Some(i) = self.editing else { return };
        let Some(Over { a: Annot { shape: Shape::Text { text, .. }, .. }, .. }) = self.overs.get_mut(i) else { return };
        match ch {
            8 => {
                text.pop();
            }
            13 => {
                if win::shift() {
                    text.push('\n');
                } else {
                    self.commit_text();
                }
            }
            c if c >= 32 => {
                if let Some(c) = char::from_u32(c) {
                    text.push(c);
                }
            }
            _ => {}
        }
        win::invalidate(hwnd);
    }
}

impl Handler for VEditor {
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
                        let _ = rt.Resize(&D2D_SIZE_U { width: w.max(1) as u32, height: h.max(1) as u32 });
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_DPICHANGED => {
                    let r = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                    Some(LRESULT(0))
                }
                WM_GETMINMAXINFO => {
                    let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                    let s = self.s(hwnd);
                    mmi.ptMinTrackSize.x = (900.0 * s) as i32;
                    mmi.ptMinTrackSize.y = (520.0 * s) as i32;
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == TIMER_PLAY => {
                    // Cuts, speed or volume changed while playing: restart from here so the
                    // clock and the sound match the new edit.
                    if self.played.0 != self.segs || self.played.1 != self.volume {
                        self.play(hwnd, true);
                    }
                    let t = self.play_from.1 + self.play_from.0.elapsed().as_secs_f64();
                    if t >= self.total() {
                        self.set_t(self.total());
                        self.play(hwnd, false);
                    } else {
                        self.set_t(t);
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == TIMER_PROGRESS => {
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_THUMBS => {
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_EXPORT_DONE => {
                    let r = *Box::from_raw(lp.0 as *mut Result<PathBuf, String>);
                    let _ = KillTimer(Some(hwnd), TIMER_PROGRESS);
                    let gif = self.export.take().map(|e| e.gif).unwrap_or(false);
                    match &r {
                        Ok(p) => info!("exported {}", p.display()),
                        Err(e) => warn!("export failed: {e}"),
                    }
                    match r {
                        Ok(p) => {
                            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            toast::show(if gif { "GIF exported" } else { "Video exported" }, &format!("{name}  ·  click to show"), Badge::Check, Some(p));
                        }
                        Err(e) if e == "cancelled" => toast::show("Export cancelled", "", Badge::Info, None),
                        Err(e) => {
                            MessageBoxW(Some(hwnd), &util::hstr(&format!("The export didn't finish:\n\n{e}")), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
                        }
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                    let (x, y) = self.mouse;
                    let (_, _, segs, lane) = self.timeline(hwnd);
                    let (fx, fy) = (x as f32, y as f32);
                    let grip = 8.0 * self.s(hwnd);
                    let on_edge = (gfx::rect_contains(&segs, fx, fy) && (0..self.segs.len()).any(|i| {
                        let r = self.seg_rect(hwnd, i);
                        (fx - r.left).abs() <= grip || (fx - r.right).abs() <= grip
                    })) || (gfx::rect_contains(&lane, fx, fy) && self.time_bars(hwnd).iter().any(|(_, r)| fy >= r.top && fy <= r.bottom && ((fx - r.left).abs() <= grip || (fx - r.right).abs() <= grip)));
                    let in_video = gfx::rect_contains(&self.video_rect(hwnd), fx, fy) && self.item_at(hwnd, x, y).is_none();
                    let cur = if on_edge {
                        IDC_SIZEWE
                    } else if in_video {
                        match self.tool {
                            Tool::Select => IDC_ARROW,
                            Tool::Text => IDC_IBEAM,
                            _ => IDC_CROSS,
                        }
                    } else {
                        IDC_ARROW
                    };
                    win::set_cursor(cur);
                    Some(LRESULT(1))
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    let (x, y) = util::lparam_point(lp);
                    self.on_down(hwnd, x, y, msg == WM_LBUTTONDBLCLK);
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    let (x, y) = util::lparam_point(lp);
                    self.on_move(hwnd, x, y);
                    Some(LRESULT(0))
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f64 / 120.0;
                    let (sx, sy) = util::lparam_point(lp);
                    let mut pt = windows::Win32::Foundation::POINT { x: sx, y: sy };
                    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                    let (_, ruler, _, lane) = self.timeline(hwnd);
                    if (pt.y as f32) >= ruler.top && (pt.y as f32) <= lane.bottom {
                        if win::ctrl() {
                            let anchor = self.x_to_t(hwnd, pt.x as f32);
                            self.zoom_timeline(1.25f64.powf(delta), anchor);
                        } else if self.view_len > 0.0 {
                            let (start, len) = self.view();
                            self.view_start = (start - delta * len * 0.15).max(0.0);
                        }
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    self.on_up(hwnd);
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    if self.on_key(hwnd, VIRTUAL_KEY(wp.0 as u16)) {
                        Some(LRESULT(0))
                    } else {
                        None
                    }
                }
                WM_CHAR => {
                    self.on_char(hwnd, wp.0 as u32);
                    Some(LRESULT(0))
                }
                WM_SETTINGCHANGE | WM_THEMECHANGED => {
                    theme::invalidate();
                    theme::style_window(hwnd, &theme::current());
                    win::invalidate(hwnd);
                    None
                }
                _ => None,
            }
        }
    }
}

/// Builds small preview frames for the timeline in the background.
fn make_thumbs(path: PathBuf, step: f64, count: usize, out: Arc<Mutex<Vec<Option<Image>>>>, notify: isize) {
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        media::startup();
        let Ok(mut dec) = Decoder::open(&path) else { return };
        let mut last = None;
        for i in 0..count {
            // Stop if the editor was closed.
            if Arc::strong_count(&out) == 1 {
                return;
            }
            let Some(img) = dec.frame_at(i as f64 * step, last.as_ref()) else { break };
            let th = (THUMB_W as f32 * img.h as f32 / img.w.max(1) as f32) as i32;
            let small = img.resize(THUMB_W, th.max(1));
            last = Some(img);
            if let Ok(mut v) = out.lock() {
                v[i] = Some(small);
            }
            if i % 6 == 5 || i + 1 == count {
                unsafe {
                    let _ = PostMessageW(Some(HWND(notify as *mut _)), WM_THUMBS, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
}

/// Opens the video editor for an MP4 file.
pub fn open(path: &Path) {
    media::startup();
    let mut dec = match Decoder::open(path) {
        Ok(d) => d,
        Err(e) => {
            warn!("couldn't open video {}: {}", path.display(), e.message());
            unsafe {
                MessageBoxW(None, &util::hstr(&format!("Couldn't open the video:\n\n{}", e.message())), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
            }
            return;
        }
    };
    let info = dec.info;
    let first = dec.next().map(|(_, f)| f);
    let mons = capture::monitors();
    let c = util::cursor_pos();
    let mon = capture::monitor_at(&mons, c.x, c.y);
    let s = mon.scale();
    let work = mon.work;
    let (cw, ch) = ((work.w as f32 * 0.8) as i32, (work.h as f32 * 0.85) as i32);
    let style = WS_OVERLAPPEDWINDOW;
    let mut r = RECT { left: 0, top: 0, right: cw.max((900.0 * s) as i32), bottom: ch.max((560.0 * s) as i32) };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), mon.dpi);
    }
    let (w, h) = ((r.right - r.left).min(work.w), (r.bottom - r.top).min(work.h));
    let duration = info.duration.max(0.1);
    let step = (duration / 150.0).max(0.25);
    let count = (duration / step).ceil() as usize + 1;
    let thumbs = Arc::new(Mutex::new(vec![None; count]));
    let ed = VEditor {
        path: path.to_path_buf(),
        info,
        dec,
        frame: first,
        frame_bmp: None,
        frame_dirty: true,
        thumbs: thumbs.clone(),
        thumb_step: step,
        thumb_bmps: vec![],
        segs: vec![Seg { start: 0.0, end: duration, speed: 1.0 }],
        overs: vec![],
        zooms: vec![],
        crop: Rect::new(0, 0, info.w, info.h),
        volume: 1.0,
        sel: None,
        sel_seg: None,
        editing: None,
        t: 0.0,
        playing: false,
        play_from: (Instant::now(), 0.0),
        tool: Tool::Select,
        color: PALETTE[0],
        weight: 1,
        style: 0,
        k: s,
        undo: vec![],
        redo: vec![],
        drag: None,
        flyout: None,
        hover: None,
        mouse: (0, 0),
        export: None,
        rt: None,
        cache: BitmapCache::default(),
        view_start: 0.0,
        view_len: 0.0,
        player: None,
        played: (vec![], 1.0),
        kfocus: None,
    };
    let title = format!("{} – Snip", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
    let hwnd = win::create("SnipVideoEditor", WINDOW_EX_STYLE(0), style, &title, work.x + (work.w - w) / 2, work.y + (work.h - h) / 2, w, h, None, ed);
    theme::style_window(hwnd, &theme::current());
    make_thumbs(path.to_path_buf(), step, count, thumbs, hwnd.0 as isize);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        win::force_foreground(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_output_time_through_cuts_and_speed() {
        // 0–4 s at normal speed, then 10–20 s at double speed (5 s of output).
        let segs = vec![Seg { start: 0.0, end: 4.0, speed: 1.0 }, Seg { start: 10.0, end: 20.0, speed: 2.0 }];
        assert!((total(&segs) - 9.0).abs() < 1e-9);
        assert_eq!(out_to_src(&segs, 1.0), Some((0, 1.0)));
        let (i, src) = out_to_src(&segs, 6.0).unwrap();
        assert_eq!(i, 1);
        assert!((src - 14.0).abs() < 1e-9);
        assert!((seg_out_start(&segs, 1) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn zoom_eases_in() {
        let crop = Rect::new(0, 0, 1000, 500);
        let z = [Zoom { r: Rect::new(100, 100, 200, 100), start: 1.0, end: 3.0 }];
        assert_eq!(view_at(0.5, crop, &z), (0.0, 0.0, 1000.0, 500.0));
        let mid = view_at(2.0, crop, &z);
        assert_eq!(mid, (100.0, 100.0, 200.0, 100.0));
    }
}

// ---- Sound during preview ------------------------------------------------------------------

/// Plays the edited audio (cuts, speed and volume applied) from an output time, on a
/// background thread, through the default speakers. Dropping it stops playback.
struct AudioPreview {
    stop: Arc<AtomicBool>,
}

impl AudioPreview {
    fn start(path: PathBuf, segs: Vec<Seg>, volume: f32, from: f64) -> AudioPreview {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        std::thread::spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            }
            media::startup();
            if let Err(e) = play(&path, &segs, volume, from, &s2) {
                crate::warn!("preview audio: {e}");
            }
        });
        AudioPreview { stop }
    }
}

impl Drop for AudioPreview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn play(path: &Path, segs: &[Seg], volume: f32, from: f64, stop: &AtomicBool) -> Result<(), String> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
    let mut reader = media::AudioReader::open(path).ok_or("no audio track")?;
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.message().to_string())?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|e| e.message().to_string())?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(|e| e.message().to_string())?;
        let wf = client.GetMixFormat().map_err(|e| e.message().to_string())?;
        let (rate, channels, bits) = ((*wf).nSamplesPerSec, (*wf).nChannels as usize, (*wf).wBitsPerSample);
        let init = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, wf, None);
        CoTaskMemFree(Some(wf as *const _));
        init.map_err(|e| e.message().to_string())?;
        // The shared-mode mix format is 32-bit float on practically every PC.
        if bits != 32 {
            return Err("unsupported output format".into());
        }
        let render: IAudioRenderClient = client.GetService().map_err(|e| e.message().to_string())?;
        let buf_frames = client.GetBufferSize().map_err(|e| e.message().to_string())?;

        // Produce the edited stream in 0.25 s pieces, converted to the device's rate/channels.
        let mut pending: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
        let mut cursor = from;
        let total_out = total(segs);
        let ratio = 48_000.0 / rate as f64;
        let mut started = false;
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            // Keep about half a second ready.
            while pending.len() < rate as usize * channels / 2 && cursor < total_out {
                let Some((i, src)) = out_to_src(segs, cursor) else { break };
                let seg = segs[i];
                let seg_end_out = seg_out_start(segs, i) + seg.out_len();
                let piece_out = (seg_end_out - cursor).min(0.25).max(0.0);
                if piece_out <= 1e-6 {
                    cursor = seg_end_out + 1e-6;
                    continue;
                }
                let raw = reader.read(src, src + piece_out * seg.speed);
                // Speed and device rate in one linear resample: output frame j comes from
                // input position j * speed * 48000 / rate.
                let frames_in = raw.len() / 2;
                let step = seg.speed * ratio;
                let n_out = (piece_out * rate as f64).round() as usize;
                for j in 0..n_out {
                    let x = j as f64 * step;
                    let k = (x as usize).min(frames_in.saturating_sub(1));
                    let f = (x - k as f64) as f32;
                    for c in 0..channels {
                        let ch = c.min(1);
                        let a0 = raw.get(k * 2 + ch).copied().unwrap_or(0.0);
                        let a1 = raw.get((k + 1) * 2 + ch).copied().unwrap_or(a0);
                        pending.push_back(if c < 2 { (a0 + (a1 - a0) * f) * volume } else { 0.0 });
                    }
                }
                cursor += piece_out;
            }
            let padding = client.GetCurrentPadding().unwrap_or(0);
            let room = (buf_frames - padding) as usize;
            let frames = room.min(pending.len() / channels);
            if frames > 0 {
                if let Ok(p) = render.GetBuffer(frames as u32) {
                    let out = std::slice::from_raw_parts_mut(p as *mut f32, frames * channels);
                    for o in out.iter_mut() {
                        *o = pending.pop_front().unwrap_or(0.0);
                    }
                    let _ = render.ReleaseBuffer(frames as u32, 0);
                }
                if !started {
                    let _ = client.Start();
                    started = true;
                }
            } else if pending.is_empty() && cursor >= total_out {
                // Let the last of the buffer play out.
                std::thread::sleep(std::time::Duration::from_millis(250));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = client.Stop();
    }
    Ok(())
}
