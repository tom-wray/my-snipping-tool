//! Webcam bubble for recordings: a background thread reads the default webcam with Media
//! Foundation and keeps the latest frame, cropped square and scaled, ready to be stamped into
//! each recorded frame.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use crate::image::Image;
use crate::util::Rect;

pub const STARTING: u8 = 1;
pub const LIVE: u8 = 2;
pub const FAILED: u8 = 3;

pub struct Webcam {
    pub latest: Arc<Mutex<Option<Image>>>,
    /// STARTING, LIVE (frames arriving) or FAILED.
    pub state: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
}

impl Webcam {
    /// Starts reading the default webcam; `size` is the bubble diameter in pixels.
    pub fn start(size: i32) -> Webcam {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(AtomicU8::new(STARTING));
        let (l2, s2, st2) = (latest.clone(), stop.clone(), state.clone());
        std::thread::spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
                let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            }
            if let Err(e) = run(size, &l2, &s2, &st2) {
                crate::warn!("webcam unavailable: {e}");
                st2.store(FAILED, Ordering::Relaxed);
            }
            unsafe {
                let _ = MFShutdown();
            }
        });
        Webcam { latest, state, stop }
    }
}

impl Drop for Webcam {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn msg(e: windows::core::Error) -> String {
    e.message().to_string()
}

fn run(size: i32, latest: &Mutex<Option<Image>>, stop: &AtomicBool, state: &AtomicU8) -> Result<(), String> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(msg)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID).map_err(msg)?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut list, &mut count).map_err(msg)?;
        if count == 0 || list.is_null() {
            return Err("no webcam found".into());
        }
        let devices = std::slice::from_raw_parts_mut(list, count as usize);
        let source: Option<IMFMediaSource> = devices[0].as_ref().and_then(|a| a.ActivateObject().ok());
        for d in devices.iter_mut() {
            drop(d.take());
        }
        CoTaskMemFree(Some(list as *const _));
        let source = source.ok_or("couldn't open the webcam")?;
        // Shut the source down on every path, or the camera can stay on.
        let r = read_frames(&source, size, latest, stop, state);
        let _ = source.Shutdown();
        r
    }
}

fn read_frames(source: &IMFMediaSource, size: i32, latest: &Mutex<Option<Image>>, stop: &AtomicBool, state: &AtomicU8) -> Result<(), String> {
    unsafe {
        let mut rattrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut rattrs, 1).map_err(msg)?;
        let rattrs = rattrs.unwrap();
        rattrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(msg)?;
        let reader = MFCreateSourceReaderFromMediaSource(source, &rattrs).map_err(msg)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let t = MFCreateMediaType().map_err(msg)?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(msg)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(msg)?;
        reader.SetCurrentMediaType(stream, None, &t).map_err(msg)?;
        // Frame size and row pitch; the camera may change them after it starts.
        let format = || -> Result<(i32, i32, i32), String> {
            let cur = reader.GetCurrentMediaType(stream).map_err(msg)?;
            let fs = cur.GetUINT64(&MF_MT_FRAME_SIZE).map_err(msg)?;
            let (w, h) = ((fs >> 32) as i32, (fs & 0xFFFF_FFFF) as i32);
            Ok((w, h, cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(w * 4)))
        };
        let (mut w, mut h, mut stride) = format()?;
        crate::info!("webcam started at {w}x{h}");

        while !stop.load(Ordering::Relaxed) {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            if reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample)).is_err() || crate::media::stream_done(flags) {
                break;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                (w, h, stride) = format()?;
            }
            let Some(sample) = sample else { continue };
            // Webcam buffers are often plain (not 2D) buffers, so this needs the stride.
            let Some(img) = crate::media::sample_image(&sample, w, h, stride) else { continue };
            // Centre square, flipped horizontally (what people expect from a selfie view).
            let side = w.min(h);
            let sq = img.crop(Rect::new((w - side) / 2, (h - side) / 2, side, side));
            let mut small = sq.resize(size, size);
            let n = size as usize;
            for row in small.px.chunks_exact_mut(n * 4) {
                for i in 0..n / 2 {
                    let j = n - 1 - i;
                    for k in 0..4 {
                        row.swap(i * 4 + k, j * 4 + k);
                    }
                }
                for p in row.chunks_exact_mut(4) {
                    p[3] = 255;
                }
            }
            if let Ok(mut l) = latest.lock() {
                *l = Some(small);
            }
            state.store(LIVE, Ordering::Relaxed);
        }
        Ok(())
    }
}

/// A webcam started during the recording countdown, so it's live when recording begins.
static WARM: Mutex<Option<Webcam>> = Mutex::new(None);

/// Starts the webcam ahead of a recording of a w×h area.
pub fn warm_up(w: i32, h: i32) {
    if let Ok(mut c) = WARM.lock() {
        *c = Some(Webcam::start(bubble_size(w, h)));
    }
}

/// Frames from the webcam started by `warm_up`, for a preview during the countdown.
pub fn warm_frames() -> Option<Arc<Mutex<Option<Image>>>> {
    WARM.lock().ok().and_then(|c| c.as_ref().map(|w| w.latest.clone()))
}

/// The webcam started by `warm_up`, if any (dropping it stops it).
pub fn take_warm() -> Option<Webcam> {
    WARM.lock().ok().and_then(|mut c| c.take())
}

pub fn bubble_margin(scale: f32) -> i32 {
    (16.0 * scale) as i32
}

/// Bubble diameter for a recorded area.
pub fn bubble_size(w: i32, h: i32) -> i32 {
    ((w.min(h) as f32 * 0.24) as i32).clamp(96, 320)
}

/// Space around the bubble for its soft shadow.
pub fn bubble_pad(scale: f32) -> i32 {
    (6.0 * scale).round().max(4.0) as i32
}

/// How much of the pixel at (px, py) lies inside a circle of radius `r` around (cx, cy).
/// Exact 0/1 away from the edge; 4×4 supersampled within a pixel of it, so edges are smooth.
fn coverage(px: i32, py: i32, cx: f32, cy: f32, r: f32) -> f32 {
    let (fx, fy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
    let d = (fx * fx + fy * fy).sqrt();
    if d <= r - 0.75 {
        return 1.0;
    }
    if d >= r + 0.75 || r <= 0.0 {
        return 0.0;
    }
    let mut n = 0;
    for sy in 0..4 {
        for sx in 0..4 {
            let x = px as f32 + (sx as f32 + 0.5) / 4.0 - cx;
            let y = py as f32 + (sy as f32 + 0.5) / 4.0 - cy;
            if x * x + y * y <= r * r {
                n += 1;
            }
        }
    }
    n as f32 / 16.0
}

/// The finished bubble as a premultiplied BGRA image with transparency around it: the camera
/// picture (or a dark placeholder) in a circle of diameter `d`, a white rim and a soft shadow.
/// Used both for the recording and for the on-screen preview, so they look identical.
pub fn render_bubble(cam: Option<&Image>, d: i32, scale: f32) -> Image {
    let pad = bubble_pad(scale);
    let size = d + 2 * pad;
    let mut out = Image::new(size, size);
    let r = d as f32 / 2.0;
    let c = pad as f32 + r;
    let rim = (2.5 * scale).max(2.0);
    let drop = 1.5 * scale;
    for y in 0..size {
        for x in 0..size {
            let outer = coverage(x, y, c, c, r);
            let inner = coverage(x, y, c, c, r - rim);
            // Soft shadow below the bubble, fading out over `pad` pixels.
            let (sx, sy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c - drop);
            let sd = (sx * sx + sy * sy).sqrt();
            let shadow = (1.0 - ((sd - r + 1.0) / pad as f32).clamp(0.0, 1.0)).powi(2) * 0.35;
            // Camera pixel (the camera image is d×d; mapped 1:1 inside the circle).
            let (cb, cg, cr) = match cam {
                Some(img) if img.w > 0 => {
                    let ix = ((x - pad) * img.w / d.max(1)).clamp(0, img.w - 1);
                    let iy = ((y - pad) * img.h / d.max(1)).clamp(0, img.h - 1);
                    let i = ((iy * img.w + ix) * 4) as usize;
                    (img.px[i] as f32, img.px[i + 1] as f32, img.px[i + 2] as f32)
                }
                _ => (42.0, 42.0, 42.0),
            };
            // Composite (premultiplied): shadow, then white disk, then camera inside the rim.
            let mut a = shadow * (1.0 - outer);
            let (mut b, mut g, mut rr) = (0.0f32, 0.0f32, 0.0f32);
            b += 255.0 * outer;
            g += 255.0 * outer;
            rr += 255.0 * outer;
            a += outer;
            b += (cb - 255.0) * inner;
            g += (cg - 255.0) * inner;
            rr += (cr - 255.0) * inner;
            let i = ((y * size + x) * 4) as usize;
            out.px[i] = b.clamp(0.0, 255.0) as u8;
            out.px[i + 1] = g.clamp(0.0, 255.0) as u8;
            out.px[i + 2] = rr.clamp(0.0, 255.0) as u8;
            out.px[i + 3] = (a.clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    out
}

/// Blends a rendered bubble into a bottom-up 32-bit frame of size w×h, in the bottom-right
/// corner.
pub fn stamp(bits: &mut [u8], w: i32, h: i32, cam: &Image, scale: f32) {
    let bubble = render_bubble(Some(cam), cam.w, scale);
    let pad = bubble_pad(scale);
    let x0 = w - bubble_margin(scale) - cam.w - pad;
    let y0 = h - bubble_margin(scale) - cam.w - pad; // top-down
    for y in 0..bubble.h {
        let fy = y0 + y;
        if fy < 0 || fy >= h {
            continue;
        }
        let row = (h - 1 - fy) as usize; // bottom-up
        for x in 0..bubble.w {
            let fx = x0 + x;
            if fx < 0 || fx >= w {
                continue;
            }
            let si = ((y * bubble.w + x) * 4) as usize;
            let a = bubble.px[si + 3] as u32;
            if a == 0 {
                continue;
            }
            let di = (row * w as usize + fx as usize) * 4;
            for k in 0..3 {
                bits[di + k] = (bubble.px[si + k] as u32 + bits[di + k] as u32 * (255 - a) / 255).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubble_edges_are_soft() {
        let cam = Image::new(100, 100);
        let b = render_bubble(Some(&cam), 100, 1.0);
        // Somewhere along the rim there are partly covered pixels (anti-aliasing).
        let partial = b.px.chunks_exact(4).filter(|p| p[3] > 20 && p[3] < 235).count();
        assert!(partial > 100, "{partial}");
        // The centre is fully opaque and the corners fully clear.
        let c = ((b.h / 2 * b.w + b.w / 2) * 4 + 3) as usize;
        assert_eq!(b.px[c], 255);
        assert_eq!(b.px[3], 0);
    }
}

// ---- On-screen preview ---------------------------------------------------------------------------

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A live view of the webcam on screen, exactly where (and exactly as) the bubble appears in
/// the recording. It's a per-pixel-alpha window, so the edges are as smooth as in the video;
/// excluded from capture, and clicks go through it.
struct Preview {
    frames: Arc<Mutex<Option<Image>>>,
    /// Top-left of the recorded area (moves when following a window).
    pos: Arc<Mutex<(i32, i32)>>,
    area: Rect,
    d: i32,
    scale: f32,
}

const PREVIEW_TICK: usize = 1;

impl Preview {
    fn origin(&self) -> (i32, i32) {
        let (x, y) = self.pos.lock().map(|p| *p).unwrap_or((self.area.x, self.area.y));
        let off = bubble_margin(self.scale) + self.d + bubble_pad(self.scale);
        (x + self.area.w - off, y + self.area.h - off)
    }

    fn update(&self, hwnd: HWND) {
        let frame = self.frames.lock().ok().and_then(|f| f.clone());
        let b = render_bubble(frame.as_ref(), self.d, self.scale);
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: b.w,
                    biHeight: -b.h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(dib) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                std::ptr::copy_nonoverlapping(b.px.as_ptr(), bits as *mut u8, b.px.len());
                let old = SelectObject(mem, dib.into());
                let (x, y) = self.origin();
                let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen),
                    Some(&POINT { x, y }),
                    Some(&SIZE { cx: b.w, cy: b.h }),
                    Some(mem),
                    Some(&POINT { x: 0, y: 0 }),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(mem, old);
                let _ = DeleteObject(dib.into());
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
    }
}

impl crate::win::Handler for Preview {
    fn msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TIMER if wp.0 == PREVIEW_TICK => {
                self.update(hwnd);
                Some(LRESULT(0))
            }
            WM_NCHITTEST => Some(LRESULT(HTTRANSPARENT as isize)),
            _ => None,
        }
    }
}

/// Shows the preview for a recording of `area`. Destroy the returned window to remove it.
pub fn open_preview(frames: Arc<Mutex<Option<Image>>>, pos: Arc<Mutex<(i32, i32)>>, area: Rect, scale: f32) -> HWND {
    let d = bubble_size(area.w & !1, area.h & !1);
    let pv = Preview { frames, pos, area, d, scale };
    let size = d + 2 * bubble_pad(scale);
    let (x, y) = pv.origin();
    let hwnd = crate::win::create(
        "SnipCamPreview",
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        WS_POPUP,
        "",
        x,
        y,
        size,
        size,
        None,
        pv,
    );
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = SendMessageW(hwnd, WM_TIMER, Some(WPARAM(PREVIEW_TICK)), Some(LPARAM(0)));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), PREVIEW_TICK, 50, None);
    }
    hwnd
}
