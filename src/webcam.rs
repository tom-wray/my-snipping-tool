//! Webcam bubble for recordings: a background thread reads the default webcam with Media
//! Foundation and keeps the latest frame, cropped square and scaled, ready to be stamped into
//! each recorded frame.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

use crate::image::Image;

pub const STARTING: u8 = 1;
pub const LIVE: u8 = 2;
pub const FAILED: u8 = 3;

pub struct Webcam {
    pub latest: Arc<Mutex<Option<Image>>>,
    /// STARTING, LIVE (frames arriving) or FAILED.
    pub state: Arc<std::sync::atomic::AtomicU8>,
    stop: Arc<AtomicBool>,
}

impl Webcam {
    /// Starts reading the default webcam; `size` is the bubble diameter in pixels.
    pub fn start(size: i32) -> Webcam {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(std::sync::atomic::AtomicU8::new(STARTING));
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

fn run(size: i32, latest: &Mutex<Option<Image>>, stop: &AtomicBool, state: &std::sync::atomic::AtomicU8) -> Result<(), String> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(|e| e.message().to_string())?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID).map_err(|e| e.message().to_string())?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut list, &mut count).map_err(|e| e.message().to_string())?;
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

        let mut rattrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut rattrs, 1).map_err(|e| e.message().to_string())?;
        let rattrs = rattrs.unwrap();
        rattrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(|e| e.message().to_string())?;
        let reader = MFCreateSourceReaderFromMediaSource(&source, &rattrs).map_err(|e| e.message().to_string())?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let t = MFCreateMediaType().map_err(|e| e.message().to_string())?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.message().to_string())?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(|e| e.message().to_string())?;
        reader.SetCurrentMediaType(stream, None, &t).map_err(|e| e.message().to_string())?;
        // Frame size and row pitch; the camera may change them after it starts.
        let format = || -> Result<(i32, i32, i32), String> {
            let cur = reader.GetCurrentMediaType(stream).map_err(|e| e.message().to_string())?;
            let fs = cur.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|e| e.message().to_string())?;
            let (w, h) = ((fs >> 32) as i32, (fs & 0xFFFF_FFFF) as i32);
            Ok((w, h, cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(w * 4)))
        };
        let (mut w, mut h, mut stride) = format()?;
        crate::info!("webcam started at {w}x{h}");

        while !stop.load(Ordering::Relaxed) {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            if reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample)).is_err() {
                break;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                (w, h, stride) = format()?;
            }
            let Some(sample) = sample else { continue };
            // Webcam buffers are often plain (not 2D) buffers, so this needs the stride.
            let Some(img) = crate::media::sample_image(&sample, w, h, stride) else { continue };
            // Centre square, mirrored like a mirror (what people expect from a selfie view).
            let side = w.min(h);
            let sq = img.crop(crate::util::Rect::new((w - side) / 2, (h - side) / 2, side, side));
            let mut small = sq.resize(size, size);
            for y in 0..size as usize {
                let r = &mut small.px[y * size as usize * 4..(y + 1) * size as usize * 4];
                let px: Vec<[u8; 4]> = r.chunks_exact(4).map(|c| [c[0], c[1], c[2], 255]).rev().collect();
                for (i, p) in px.iter().enumerate() {
                    r[i * 4..i * 4 + 4].copy_from_slice(p);
                }
            }
            if let Ok(mut l) = latest.lock() {
                *l = Some(small);
            }
            state.store(LIVE, Ordering::Relaxed);
        }
        let _ = source.Shutdown();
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

/// Draws `cam` as a round bubble into a bottom-up 32-bit frame of size w×h, in the
/// bottom-right corner, with a white ring.
pub fn stamp(bits: &mut [u8], w: i32, h: i32, cam: &Image, scale: f32) {
    let d = cam.w;
    let margin = bubble_margin(scale);
    let x0 = w - d - margin;
    let y0 = h - d - margin; // top-down
    if x0 < 0 || y0 < 0 {
        return;
    }
    let r = d as f32 / 2.0;
    let ring = (3.0 * scale).max(2.0);
    for y in 0..d {
        for x in 0..d {
            let dx = x as f32 + 0.5 - r;
            let dy = y as f32 + 0.5 - r;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > r {
                continue;
            }
            // Anti-aliased outer edge; white ring just inside it.
            let edge = (r - dist).clamp(0.0, 1.0);
            let si = ((y * d + x) * 4) as usize;
            let (mut b, mut g, mut rr) = (cam.px[si] as f32, cam.px[si + 1] as f32, cam.px[si + 2] as f32);
            if dist > r - ring {
                b = 255.0;
                g = 255.0;
                rr = 255.0;
            }
            let fy = h - 1 - (y0 + y); // bottom-up
            let di = ((fy * w + x0 + x) * 4) as usize;
            if di + 3 >= bits.len() {
                continue;
            }
            bits[di] = (bits[di] as f32 * (1.0 - edge) + b * edge) as u8;
            bits[di + 1] = (bits[di + 1] as f32 * (1.0 - edge) + g * edge) as u8;
            bits[di + 2] = (bits[di + 2] as f32 * (1.0 - edge) + rr * edge) as u8;
        }
    }
}
