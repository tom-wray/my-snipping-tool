//! Screen recording to MP4 (H.264) with Media Foundation.
//!
//! A background thread copies the chosen area off the screen at a steady frame rate, draws the
//! mouse pointer in, and hands each frame to a Media Foundation sink writer, which converts it
//! and uses the PC's hardware video encoder when there is one. A small control bar (excluded
//! from the recording) shows the time and has pause and stop buttons.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::audio;
use crate::dupl;
use crate::frame;
use crate::icons::{self, Icon};
use crate::gfx::{self, rf, Align, Painter};
use crate::settings;
use crate::theme::{self, rgb};
use crate::toast::{self, Badge};
use crate::util::{self, Rect};
use crate::win::{self, Handler};

const WM_DONE: u32 = WM_APP + 1;
const TICK: usize = 1;

static BAR: AtomicIsize = AtomicIsize::new(0);

struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    /// Live toggles from the control bar.
    sys_on: AtomicBool,
    mic_on: AtomicBool,
    /// Whether each audio device could be opened (set by the recording thread).
    sys_ok: AtomicBool,
    mic_ok: AtomicBool,
    /// Recorded time (pauses excluded), in milliseconds.
    elapsed_ms: AtomicU64,
}

pub fn is_active() -> bool {
    BAR.load(Ordering::Relaxed) != 0
}

/// Stops the current recording (the file is finished and saved).
pub fn stop() {
    let bar = HWND(BAR.load(Ordering::Relaxed) as *mut _);
    if !bar.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(bar), WM_COMMAND, WPARAM(2), LPARAM(0));
        }
    }
}

// ---- Encoder ------------------------------------------------------------------------------------

fn video_path() -> PathBuf {
    let dir = settings::get().video_dir;
    let _ = std::fs::create_dir_all(&dir);
    let stamp = util::timestamp();
    let mut p = dir.join(format!("Recording {stamp}.mp4"));
    let mut i = 2;
    while p.exists() {
        p = dir.join(format!("Recording {stamp} ({i}).mp4"));
        i += 1;
    }
    p
}

struct Encoder {
    writer: IMFSinkWriter,
    stream: u32,
    audio: u32,
    w: u32,
    h: u32,
}

impl Encoder {
    fn new(path: &std::path::Path, w: u32, h: u32, fps: u32) -> Result<Encoder> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            let writer = MFCreateSinkWriterFromURL(&util::hstr(&path.to_string_lossy()), None, &attrs)?;

            let size = ((w as u64) << 32) | h as u64;
            let rate = ((fps as u64) << 32) | 1;
            let aspect = (1u64 << 32) | 1;

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            // Screen content compresses well; roughly 4 bits per pixel per second.
            let bitrate = ((w as u64 * h as u64 * 4).clamp(1_500_000, 40_000_000) * fps as u64 / 30) as u32;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, aspect)?;
            // A keyframe every second keeps seeking quick in the video editor.
            out.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps)?;
            let stream = writer.AddStream(&out)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, aspect)?;
            writer.SetInputMediaType(stream, &input, None)?;

            // Audio: 48 kHz stereo 16-bit PCM in, AAC 192 kbit/s out.
            let aout = MFCreateMediaType()?;
            aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            aout.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio::RATE)?;
            aout.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            aout.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
            let audio_stream = writer.AddStream(&aout)?;
            let ain = MFCreateMediaType()?;
            ain.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            ain.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            ain.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            ain.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio::RATE)?;
            ain.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            ain.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            ain.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, audio::RATE * 4)?;
            writer.SetInputMediaType(audio_stream, &ain, None)?;

            writer.BeginWriting()?;
            Ok(Encoder { writer, stream, audio: audio_stream, w, h })
        }
    }

    /// `bits` is a bottom-up 32-bit frame (the native RGB32 layout).
    fn write(&self, bits: &[u8], time: i64, duration: i64) -> Result<()> {
        unsafe {
            let len = self.w * self.h * 4;
            let buf = MFCreateMemoryBuffer(len)?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(bits.as_ptr(), p, len as usize);
            buf.Unlock()?;
            buf.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            self.writer.WriteSample(self.stream, &sample)
        }
    }

    /// Interleaved stereo float samples -> 16-bit PCM sample at `time` (100 ns units).
    fn write_audio(&self, samples: &[f32], time: i64) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        unsafe {
            let len = (samples.len() * 2) as u32;
            let buf = MFCreateMemoryBuffer(len)?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            let out = std::slice::from_raw_parts_mut(p as *mut i16, samples.len());
            for (o, s) in out.iter_mut().zip(samples) {
                *o = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            }
            buf.Unlock()?;
            buf.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration((samples.len() / 2) as i64 * 10_000_000 / audio::RATE as i64)?;
            self.writer.WriteSample(self.audio, &sample)
        }
    }

    fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize() }
    }
}

/// Copies the screen area into a bottom-up DIB and draws the mouse pointer on top.
struct Grabber {
    screen: HDC,
    mem: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    area: Rect,
    /// Desktop Duplication, when the area is on one monitor; GDI otherwise.
    dupl: Option<dupl::Dupl>,
    /// The latest screen content without the pointer (Desktop Duplication only sends changes).
    clean: Vec<u8>,
}

impl Grabber {
    fn new(area: Rect) -> Option<Grabber> {
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: area.w,
                    biHeight: area.h, // bottom-up, as Media Foundation's RGB32 expects
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(mem, dib.into());
            let dupl = dupl::Dupl::new(area);
            let mut clean = Vec::new();
            if dupl.is_some() {
                // Start from a normal copy; duplication only delivers frames when something changes.
                let _ = BitBlt(mem, 0, 0, area.w, area.h, Some(screen), area.x, area.y, SRCCOPY);
                let _ = GdiFlush();
                clean = std::slice::from_raw_parts(bits as *const u8, (area.w * area.h * 4) as usize).to_vec();
            }
            Some(Grabber { screen, mem, dib, old, bits: bits as *mut u8, area, dupl, clean })
        }
    }

    fn grab(&mut self) -> &[u8] {
        unsafe {
            let a = self.area;
            let len = (a.w * a.h * 4) as usize;
            let mut used_dupl = false;
            if let Some(d) = self.dupl.as_mut() {
                match d.frame(&mut self.clean) {
                    Ok(_) => {
                        std::ptr::copy_nonoverlapping(self.clean.as_ptr(), self.bits, len);
                        used_dupl = true;
                    }
                    Err(()) => self.dupl = None,
                }
            }
            if !used_dupl {
                let _ = BitBlt(self.mem, 0, 0, a.w, a.h, Some(self.screen), a.x, a.y, SRCCOPY);
            }
            let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
            if GetCursorInfo(&mut ci).is_ok() && ci.flags.0 & CURSOR_SHOWING.0 != 0 {
                let mut ii = ICONINFO::default();
                if GetIconInfo(ci.hCursor.into(), &mut ii).is_ok() {
                    let x = ci.ptScreenPos.x - a.x - ii.xHotspot as i32;
                    let y = ci.ptScreenPos.y - a.y - ii.yHotspot as i32;
                    let _ = DrawIconEx(self.mem, x, y, ci.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
                    if !ii.hbmMask.is_invalid() {
                        let _ = DeleteObject(ii.hbmMask.into());
                    }
                    if !ii.hbmColor.is_invalid() {
                        let _ = DeleteObject(ii.hbmColor.into());
                    }
                }
            }
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, (a.w * a.h * 4) as usize)
        }
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.mem);
            ReleaseDC(None, self.screen);
        }
    }
}

fn run(area: Rect, fps: u32, shared: Arc<Shared>) -> std::result::Result<PathBuf, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("Media Foundation isn't available: {}", e.message()))?;
    }
    let path = video_path();
    let result = (|| {
        let enc = Encoder::new(&path, area.w as u32, area.h as u32, fps).map_err(|e| format!("Couldn't start the video encoder: {}", e.message()))?;
        let mut grabber = Grabber::new(area).ok_or("Couldn't capture the screen")?;
        let mut sys = audio::Source::open(true);
        let mut mic = audio::Source::open(false);
        shared.sys_ok.store(sys.is_some(), Ordering::Relaxed);
        shared.mic_ok.store(mic.is_some(), Ordering::Relaxed);
        let mut audio_written: u64 = 0; // frames
        let mut mix: Vec<f32> = Vec::new();
        // Mix audio up to `until` (recorded seconds), keeping a little behind real time so the
        // devices have delivered what belongs there.
        let mut pump_audio = |until: f64, sys: &mut Option<audio::Source>, mic: &mut Option<audio::Source>, enc: &Encoder| -> std::result::Result<(), String> {
            let sys_on = shared.sys_on.load(Ordering::Relaxed);
            let mic_on = shared.mic_on.load(Ordering::Relaxed);
            if let Some(s) = sys.as_mut() {
                s.pump(sys_on);
            }
            if let Some(m) = mic.as_mut() {
                m.pump(mic_on);
            }
            let target = (until.max(0.0) * audio::RATE as f64) as u64;
            if target <= audio_written {
                return Ok(());
            }
            let n = (target - audio_written) as usize;
            mix.clear();
            mix.resize(n * 2, 0.0);
            if let (Some(s), true) = (sys.as_mut(), sys_on) {
                s.take(n, &mut mix, 1.0);
            }
            if let (Some(m), true) = (mic.as_mut(), mic_on) {
                m.take(n, &mut mix, 1.0);
            }
            let t = audio_written as i64 * 10_000_000 / audio::RATE as i64;
            enc.write_audio(&mix, t).map_err(|e| format!("Audio encoding failed: {}", e.message()))?;
            audio_written = target;
            Ok(())
        };
        let frame_100ns = 10_000_000 / fps as i64;
        let frame_dur = Duration::from_nanos(1_000_000_000 / fps as u64);
        let mut recorded = Duration::ZERO; // excludes pauses
        let mut last = Instant::now();
        let mut next_due = Instant::now();
        let mut frames = 0i64;
        while !shared.stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if shared.paused.load(Ordering::Relaxed) {
                // Throw away audio captured while paused.
                if let Some(s) = sys.as_mut() {
                    s.pump(false);
                }
                if let Some(m) = mic.as_mut() {
                    m.pump(false);
                }
                last = now;
                std::thread::sleep(Duration::from_millis(30));
                next_due = Instant::now();
                continue;
            }
            recorded += now - last;
            last = now;
            shared.elapsed_ms.store(recorded.as_millis() as u64, Ordering::Relaxed);
            // Timestamps follow real time, so a slow frame doesn't speed the video up.
            let t = (recorded.as_nanos() / 100) as i64;
            enc.write(grabber.grab(), t, frame_100ns).map_err(|e| format!("Encoding failed: {}", e.message()))?;
            frames += 1;
            pump_audio(recorded.as_secs_f64() - 0.15, &mut sys, &mut mic, &enc)?;
            next_due += frame_dur;
            let now = Instant::now();
            if next_due > now {
                std::thread::sleep(next_due - now);
            } else if now - next_due > frame_dur * 4 {
                next_due = now; // fell far behind; don't try to catch up in a burst
            }
        }
        // Flush the audio to the end of the video.
        std::thread::sleep(Duration::from_millis(160));
        pump_audio(recorded.as_secs_f64(), &mut sys, &mut mic, &enc)?;
        drop(sys);
        drop(mic);
        drop(grabber);
        if frames == 0 {
            return Err("Nothing was recorded".to_string());
        }
        enc.finish().map_err(|e| format!("Couldn't finish the video file: {}", e.message()))
    })();
    unsafe {
        let _ = MFShutdown();
    }
    match result {
        Ok(()) => Ok(path),
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            Err(e)
        }
    }
}

// ---- Control bar --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Sys,
    Mic,
    Pause,
    Stop,
}

struct Bar {
    shared: Arc<Shared>,
    frame: HWND,
    scale: f32,
    hover: Option<Btn>,
    blink: bool,
    stopping: bool,
    rt: Option<ID2D1HwndRenderTarget>,
}

impl Bar {
    fn buttons(&self, hwnd: HWND) -> [(Btn, D2D_RECT_F); 4] {
        let s = self.scale;
        let (w, h) = win::client_size(hwnd);
        let b = 32.0 * s;
        let y = (h as f32 - b) / 2.0;
        let x = |i: f32| w as f32 - 6.0 * s - (4.0 - i) * b - if i < 2.0 { 10.0 * s } else { 0.0 };
        [
            (Btn::Sys, rf(x(0.0), y, b, b)),
            (Btn::Mic, rf(x(1.0), y, b, b)),
            (Btn::Pause, rf(x(2.0), y, b, b)),
            (Btn::Stop, rf(x(3.0), y, b, b)),
        ]
    }

    fn btn_at(&self, hwnd: HWND, x: i32, y: i32) -> Option<Btn> {
        self.buttons(hwnd).iter().find(|(_, r)| gfx::rect_contains(r, x as f32, y as f32)).map(|(b, _)| *b)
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
        let paused = self.shared.paused.load(Ordering::Relaxed);
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&t.surface));
            p.stroke(gfx::inset(rf(0.0, 0.0, w as f32, h as f32), 0.5), t.surface_border, 1.0);
            let cy = h as f32 / 2.0;
            let dot = if paused { theme::with_alpha(t.text, 0.5) } else if self.blink { rgb(0xE81123) } else { theme::rgba(0xE81123, 0.45) };
            p.ellipse(18.0 * s, cy, 6.0 * s, 6.0 * s, dot);
            let ms = self.shared.elapsed_ms.load(Ordering::Relaxed);
            let secs = ms / 1000;
            let label = if self.stopping {
                "Saving…".to_string()
            } else {
                format!("{:02}:{:02}{}", secs / 60, secs % 60, if paused { "  Paused" } else { "" })
            };
            p.text(&label, rf(32.0 * s, 0.0, 120.0 * s, h as f32), 14.0 * s, 600, t.text, Align::Left);
            for (b, r) in self.buttons(hwnd) {
                if self.hover == Some(b) {
                    p.round(r, 4.0 * s, t.hover);
                }
                let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                match b {
                    Btn::Pause if paused => {
                        if let Some(g) = gfx::path(&[(cx - 4.0 * s, cy - 6.0 * s), (cx + 6.0 * s, cy), (cx - 4.0 * s, cy + 6.0 * s)], true, true) {
                            p.geom_fill(&g, t.text);
                        }
                    }
                    Btn::Pause => {
                        p.round(rf(cx - 5.0 * s, cy - 6.0 * s, 3.5 * s, 12.0 * s), 1.0 * s, t.text);
                        p.round(rf(cx + 1.5 * s, cy - 6.0 * s, 3.5 * s, 12.0 * s), 1.0 * s, t.text);
                    }
                    Btn::Stop => p.round(rf(cx - 6.0 * s, cy - 6.0 * s, 12.0 * s, 12.0 * s), 2.0 * s, rgb(0xE81123)),
                    Btn::Sys | Btn::Mic => {
                        let (on, ok) = if b == Btn::Sys {
                            (self.shared.sys_on.load(Ordering::Relaxed), self.shared.sys_ok.load(Ordering::Relaxed))
                        } else {
                            (self.shared.mic_on.load(Ordering::Relaxed), self.shared.mic_ok.load(Ordering::Relaxed))
                        };
                        let col = if !ok { theme::with_alpha(t.text, 0.3) } else if on { t.accent } else { t.text_dim };
                        if on && ok {
                            p.round(gfx::inset(r, 2.0 * s), 4.0 * s, t.selected);
                        }
                        icons::draw(&p, if b == Btn::Sys { Icon::Speaker } else { Icon::Mic }, cx, cy, 16.0 * s, col);
                        if !on || !ok {
                            p.line(cx - 7.0 * s, cy + 7.0 * s, cx + 7.0 * s, cy - 7.0 * s, col, 1.5 * s);
                        }
                    }
                }
            }
            let _ = rt.EndDraw(None, None);
        }
    }

    fn stop(&mut self, hwnd: HWND) {
        if !self.stopping {
            self.stopping = true;
            self.shared.stop.store(true, Ordering::Relaxed);
            win::invalidate(hwnd);
        }
    }
}

impl Handler for Bar {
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
                WM_TIMER if wp.0 == TICK => {
                    self.blink = !self.blink;
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_NCHITTEST => {
                    // Drag the bar by anything that isn't a button.
                    let (sx, sy) = util::lparam_point(lp);
                    let mut pt = POINT { x: sx, y: sy };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    if self.btn_at(hwnd, pt.x, pt.y).is_some() {
                        Some(LRESULT(HTCLIENT as isize))
                    } else {
                        Some(LRESULT(HTCAPTION as isize))
                    }
                }
                WM_MOUSEMOVE => {
                    let (x, y) = util::lparam_point(lp);
                    let h = self.btn_at(hwnd, x, y);
                    if h != self.hover {
                        self.hover = h;
                        win::invalidate(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    let (x, y) = util::lparam_point(lp);
                    match self.btn_at(hwnd, x, y) {
                        Some(Btn::Pause) => {
                            let p = !self.shared.paused.load(Ordering::Relaxed);
                            self.shared.paused.store(p, Ordering::Relaxed);
                            win::invalidate(hwnd);
                        }
                        Some(Btn::Stop) => self.stop(hwnd),
                        Some(b @ (Btn::Sys | Btn::Mic)) => {
                            let (flag, key) = if b == Btn::Sys { (&self.shared.sys_on, "RecordSystemAudio") } else { (&self.shared.mic_on, "RecordMicrophone") };
                            let on = !flag.load(Ordering::Relaxed);
                            flag.store(on, Ordering::Relaxed);
                            util::reg_set_dword("Software\\Snip", key, on as u32);
                            win::invalidate(hwnd);
                        }
                        None => {}
                    }
                    Some(LRESULT(0))
                }
                WM_MOUSEACTIVATE => Some(LRESULT(MA_NOACTIVATE as isize)),
                WM_COMMAND if wp.0 == 2 => {
                    self.stop(hwnd);
                    Some(LRESULT(0))
                }
                WM_DONE => {
                    let r = *Box::from_raw(lp.0 as *mut std::result::Result<PathBuf, String>);
                    let _ = DestroyWindow(self.frame);
                    let _ = DestroyWindow(hwnd);
                    match r {
                        Ok(p) => {
                            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            toast::show("Recording saved", &format!("{name}  ·  click to show"), Badge::Check, Some(p.clone()));
                            if settings::get().edit_after_record {
                                crate::vedit::open(&p);
                            }
                        }
                        Err(e) => {
                            MessageBoxW(None, &util::hstr(&format!("The recording couldn't be saved:\n\n{e}")), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_DESTROY => {
                    BAR.store(0, Ordering::Relaxed);
                    None
                }
                _ => None,
            }
        }
    }
}

/// Starts recording `area` (virtual-desktop pixels).
pub fn start(area: Rect) {
    if is_active() {
        return;
    }
    // H.264 needs even dimensions.
    let area = Rect::new(area.x, area.y, area.w & !1, area.h & !1);
    if area.w < 16 || area.h < 16 {
        toast::show("That area is too small to record", "", Badge::Info, None);
        return;
    }
    let mons = capture::monitors();
    let mon = capture::monitor_at(&mons, area.x + area.w / 2, area.y + area.h / 2);
    let s = mon.scale();
    // Audio choices are remembered between recordings: system sound on, microphone off at first.
    let sys_on = util::reg_get_dword("Software\\Snip", "RecordSystemAudio").map(|v| v != 0).unwrap_or(true);
    let mic_on = util::reg_get_dword("Software\\Snip", "RecordMicrophone").map(|v| v != 0).unwrap_or(false);
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        sys_on: AtomicBool::new(sys_on),
        mic_on: AtomicBool::new(mic_on),
        sys_ok: AtomicBool::new(true),
        mic_ok: AtomicBool::new(true),
        elapsed_ms: AtomicU64::new(0),
    });
    let frame = frame::show(area);
    let (w, h) = ((290.0 * s) as i32, (44.0 * s) as i32);
    let gap = (12.0 * s) as i32;
    let x = (area.x + (area.w - w) / 2).clamp(mon.work.x + 8, mon.work.right() - w - 8);
    let y = if area.bottom() + gap + h <= mon.work.bottom() {
        area.bottom() + gap
    } else if area.y - gap - h >= mon.work.y {
        area.y - gap - h
    } else {
        area.bottom() - gap - h
    };
    let bar = Bar { shared: shared.clone(), frame, scale: s, hover: None, blink: true, stopping: false, rt: None };
    let hwnd = win::create("SnipRecordBar", WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "Snip recording", x, y, w, h, None, bar);
    theme::style_popup(hwnd, false);
    BAR.store(hwnd.0 as isize, Ordering::Relaxed);
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TICK, 500, None);
    }
    let fps = settings::get().video_fps;
    let bar_ptr = hwnd.0 as isize;
    std::thread::spawn(move || {
        let r = run(area, fps, shared);
        let ptr = Box::into_raw(Box::new(r));
        unsafe {
            let _ = PostMessageW(Some(HWND(bar_ptr as *mut _)), WM_DONE, WPARAM(0), LPARAM(ptr as isize));
        }
    });
}
