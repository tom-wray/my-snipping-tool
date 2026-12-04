//! Reading and writing video for the video editor: a Media Foundation decoder (frames as
//! images, audio as 48 kHz stereo PCM), an MP4 writer, and a small GIF encoder.

use std::io::Write;
use std::path::Path;

use windows::core::{Interface, Result};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

use crate::image::Image;
use crate::util;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub fn startup() {
    unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub w: i32,
    pub h: i32,
    /// Seconds.
    pub duration: f64,
    pub fps: f64,
    pub has_audio: bool,
}

/// Copies an RGB32 sample into an image. `stride` is the media type's row pitch (negative:
/// bottom-up), used when the buffer has no 2D access.
pub fn sample_image(sample: &IMFSample, w: i32, h: i32, stride: i32) -> Option<Image> {
    if w <= 0 || h <= 0 {
        return None;
    }
    unsafe {
        // Prefer the frame's own buffer: it knows its row pitch. ConvertToContiguousBuffer can
        // return a plain buffer that doesn't.
        let buf = match sample.GetBufferCount() {
            Ok(1) => sample.GetBufferByIndex(0).ok()?,
            _ => sample.ConvertToContiguousBuffer().ok()?,
        };
        let mut img = Image::new(w, h);
        let row = w as usize * 4;
        if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut p, &mut pitch).ok()?;
            for y in 0..h as usize {
                let src = p.offset(y as isize * pitch as isize);
                std::ptr::copy_nonoverlapping(src, img.px.as_mut_ptr().add(y * row), row);
            }
            let _ = b2.Unlock2D();
        } else {
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len)).ok()?;
            let mut pitch = stride.unsigned_abs() as usize;
            if pitch < row || pitch * h as usize > len as usize {
                // The stride didn't fit this buffer; work it out from its size.
                pitch = (len as usize / h as usize).max(row);
            }
            if pitch * (h as usize - 1) + row <= len as usize {
                for y in 0..h as usize {
                    let src_row = if stride < 0 { len as usize / pitch - 1 - y } else { y };
                    std::ptr::copy_nonoverlapping(p.add(src_row * pitch), img.px.as_mut_ptr().add(y * row), row);
                }
            }
            let _ = buf.Unlock();
        }
        for px in img.px.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Some(img)
    }
}

/// True when ReadSample's flags say the stream has nothing more to give (end or error).
/// Without this check a reader that keeps returning no sample spins forever.
pub fn stream_done(flags: u32) -> bool {
    flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0
}

/// Sequential video frame reader with seeking.
pub struct Decoder {
    reader: IMFSourceReader,
    pub info: Info,
    /// Bytes from one row to the next (negative: bottom-up), for buffers without 2D access.
    stride: i32,
    /// Timestamp (s) of the last frame returned.
    pub pos: f64,
    eof: bool,
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Decoder> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.unwrap();
            // Lets the reader convert decoded frames to RGB32 for us.
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromURL(&util::hstr(&path.to_string_lossy()), &attrs)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO, None, &t)?;
            let cur = reader.GetCurrentMediaType(VIDEO)?;
            let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as i32, (size & 0xFFFF_FFFF) as i32);
            // Rows in decoded frames are often padded (e.g. 1002 pixels stored as 1024), and may
            // be stored bottom-up; the stride says which.
            let stride = cur
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| v as i32)
                .or_else(|_| MFGetStrideForBitmapInfoHeader(MFVideoFormat_RGB32.data1, w as u32))
                .unwrap_or(w * 4);
            let fps = cur
                .GetUINT64(&MF_MT_FRAME_RATE)
                .map(|r| (r >> 32) as f64 / ((r & 0xFFFF_FFFF).max(1)) as f64)
                .unwrap_or(30.0);
            let dur = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|v| u64::try_from(&v).ok())
                .unwrap_or(0) as f64
                / 1e7;
            let has_audio = reader.GetNativeMediaType(AUDIO, 0).is_ok();
            Ok(Decoder { reader, stride, info: Info { w, h, duration: dur, fps: if fps > 0.0 { fps } else { 30.0 }, has_audio }, pos: -1.0, eof: false })
        }
    }

    pub fn seek(&mut self, t: f64) {
        unsafe {
            let v = PROPVARIANT::from((t.max(0.0) * 1e7) as i64);
            let _ = self.reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &v);
        }
        self.pos = -1.0;
        self.eof = false;
    }

    /// The next frame and its time, or None at the end.
    pub fn next(&mut self) -> Option<(f64, Image)> {
        if self.eof {
            return None;
        }
        unsafe {
            loop {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                if self.reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).is_err() || stream_done(flags) {
                    self.eof = true;
                    return None;
                }
                if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                    // The decoder pads frames to whole macroblocks (1002 wide -> 1008) once it
                    // starts, so the row pitch read at open no longer holds.
                    if let Ok(s) = self.reader.GetCurrentMediaType(VIDEO).and_then(|t| t.GetUINT32(&MF_MT_DEFAULT_STRIDE)) {
                        self.stride = s as i32;
                    }
                }
                let Some(sample) = sample else { continue };
                let img = sample_image(&sample, self.info.w, self.info.h, self.stride)?;
                self.pos = ts as f64 / 1e7;
                return Some((self.pos, img));
            }
        }
    }

    /// The frame showing at time `t` (seeks if needed, then decodes forward).
    pub fn frame_at(&mut self, t: f64, last: Option<&Image>) -> Option<Image> {
        let half = 0.5 / self.info.fps;
        if self.pos < 0.0 || t < self.pos - half || t > self.pos + 1.5 {
            self.seek(t);
        } else if t < self.pos + half {
            return last.cloned();
        }
        let mut best = None;
        while let Some((ts, img)) = self.next() {
            best = Some(img);
            if ts + half >= t {
                break;
            }
        }
        best.or_else(|| last.cloned())
    }
}

/// Audio as interleaved 48 kHz stereo f32.
pub struct AudioReader {
    reader: IMFSourceReader,
}

impl AudioReader {
    pub fn open(path: &Path) -> Option<AudioReader> {
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&util::hstr(&path.to_string_lossy()), None).ok()?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ok()?;
            reader.SetStreamSelection(AUDIO, true).ok()?;
            let t = MFCreateMediaType().ok()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).ok()?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).ok()?;
            t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000).ok()?;
            t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).ok()?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32).ok()?;
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8).ok()?;
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 8).ok()?;
            reader.SetCurrentMediaType(AUDIO, None, &t).ok()?;
            Some(AudioReader { reader })
        }
    }

    /// Samples covering source time [start, end), padded or trimmed to the exact length.
    pub fn read(&mut self, start: f64, end: f64) -> Vec<f32> {
        let want = (((end - start) * 48_000.0).round().max(0.0) as usize) * 2;
        let mut out = Vec::with_capacity(want);
        unsafe {
            let v = PROPVARIANT::from((start.max(0.0) * 1e7) as i64);
            let _ = self.reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &v);
            let mut first = true;
            while out.len() < want {
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample: Option<IMFSample> = None;
                if self.reader.ReadSample(AUDIO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).is_err() || stream_done(flags) {
                    break;
                }
                let Some(sample) = sample else { continue };
                let Ok(buf) = sample.ConvertToContiguousBuffer() else { continue };
                let mut p: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                if buf.Lock(&mut p, None, Some(&mut len)).is_err() {
                    continue;
                }
                let data = std::slice::from_raw_parts(p as *const f32, len as usize / 4);
                // Seeking lands on a packet boundary: skip what comes before `start`, or pad with
                // silence when the audio starts later than `start`, so it stays in sync.
                let mut skip = 0usize;
                if first {
                    let t = ts as f64 / 1e7;
                    if t < start {
                        skip = (((start - t) * 48_000.0) as usize * 2).min(data.len());
                    } else if t > start {
                        out.resize((((t - start) * 48_000.0).round() as usize * 2).min(want), 0.0);
                    }
                    first = false;
                }
                out.extend_from_slice(&data[skip..]);
                let _ = buf.Unlock();
            }
        }
        out.resize(want, 0.0);
        out
    }
}

/// MP4 writer for exports: top-down BGRA frames and float audio.
pub struct Mp4Writer {
    writer: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    w: u32,
    h: u32,
}

impl Mp4Writer {
    pub fn create(path: &Path, w: u32, h: u32, fps: u32, with_audio: bool) -> Result<Mp4Writer> {
        let writer = sink_writer(path)?;
        let bitrate = (w as u64 * h as u64 * 5).clamp(1_500_000, 40_000_000) as u32;
        let video = add_video_stream(&writer, w, h, fps, bitrate, None)?;
        let audio = if with_audio { Some(add_audio_stream(&writer)?) } else { None };
        unsafe { writer.BeginWriting()? };
        Ok(Mp4Writer { writer, video, audio, w, h })
    }

    pub fn video(&self, img: &Image, time: f64, dur: f64) -> Result<()> {
        let row = self.w as usize * 4;
        let h = self.h as usize;
        write_sample(&self.writer, self.video, row * h, (time * 1e7) as i64, (dur * 1e7) as i64, |dst| {
            // RGB32 is bottom-up.
            for (y, src) in img.px.chunks_exact(row).take(h).enumerate() {
                dst[(h - 1 - y) * row..(h - y) * row].copy_from_slice(src);
            }
        })
    }

    pub fn audio(&self, samples: &[f32], time: f64) -> Result<()> {
        match self.audio {
            Some(a) => write_audio(&self.writer, a, samples, (time * 1e7) as i64),
            None => Ok(()),
        }
    }

    pub fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize() }
    }
}

/// A sink writer for `path` that may use hardware encoders.
pub fn sink_writer(path: &Path) -> Result<IMFSinkWriter> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        MFCreateSinkWriterFromURL(&util::hstr(&path.to_string_lossy()), None, &attrs)
    }
}

/// Adds an H.264 stream fed with bottom-up RGB32 frames of exactly w*4 bytes per row.
pub fn add_video_stream(writer: &IMFSinkWriter, w: u32, h: u32, fps: u32, bitrate: u32, keyframe_spacing: Option<u32>) -> Result<u32> {
    unsafe {
        let size = ((w as u64) << 32) | h as u64;
        let rate = ((fps as u64) << 32) | 1;
        let aspect = (1u64 << 32) | 1;
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, aspect)?;
        if let Some(k) = keyframe_spacing {
            out.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, k)?;
        }
        let stream = writer.AddStream(&out)?;
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, aspect)?;
        // Negative stride: bottom-up rows.
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, (-(w as i32 * 4)) as u32)?;
        writer.SetInputMediaType(stream, &input, None)?;
        Ok(stream)
    }
}

/// Adds an AAC stream (192 kbit/s) fed with 48 kHz stereo 16-bit PCM.
pub fn add_audio_stream(writer: &IMFSinkWriter) -> Result<u32> {
    unsafe {
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
        out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
        let stream = writer.AddStream(&out)?;
        let input = MFCreateMediaType()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
        input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 4)?;
        writer.SetInputMediaType(stream, &input, None)?;
        Ok(stream)
    }
}

/// Writes one sample of `len` bytes filled in by `fill`; times are in 100 ns units.
pub fn write_sample(writer: &IMFSinkWriter, stream: u32, len: usize, time: i64, duration: i64, fill: impl FnOnce(&mut [u8])) -> Result<()> {
    unsafe {
        let buf = MFCreateMemoryBuffer(len as u32)?;
        let mut p: *mut u8 = std::ptr::null_mut();
        buf.Lock(&mut p, None, None)?;
        fill(std::slice::from_raw_parts_mut(p, len));
        buf.Unlock()?;
        buf.SetCurrentLength(len as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buf)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        writer.WriteSample(stream, &sample)
    }
}

/// Writes interleaved 48 kHz stereo float samples as 16-bit PCM at `time` (100 ns units).
pub fn write_audio(writer: &IMFSinkWriter, stream: u32, samples: &[f32], time: i64) -> Result<()> {
    if samples.is_empty() {
        return Ok(());
    }
    let duration = (samples.len() / 2) as i64 * 10_000_000 / 48_000;
    write_sample(writer, stream, samples.len() * 2, time, duration, |dst| {
        for (o, s) in dst.chunks_exact_mut(2).zip(samples) {
            o.copy_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    })
}

// ---- GIF ----------------------------------------------------------------------------------------
//
// Screen recordings have few distinct colours, so each frame gets its own palette of its 255
// most common colours (15-bit buckets) and index 255 marks pixels unchanged since the previous
// frame, which keeps files small.

pub struct GifWriter {
    out: std::io::BufWriter<std::fs::File>,
    w: u16,
    h: u16,
    prev: Option<Vec<u8>>,
}

impl GifWriter {
    pub fn create(path: &Path, w: u16, h: u16) -> std::io::Result<GifWriter> {
        let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
        out.write_all(b"GIF89a")?;
        out.write_all(&w.to_le_bytes())?;
        out.write_all(&h.to_le_bytes())?;
        out.write_all(&[0x00, 0, 0])?; // no global colour table
        // Loop forever (NETSCAPE2.0 extension).
        out.write_all(&[0x21, 0xFF, 11])?;
        out.write_all(b"NETSCAPE2.0")?;
        out.write_all(&[3, 1, 0, 0, 0])?;
        Ok(GifWriter { out, w, h, prev: None })
    }

    /// Adds a frame (premultiplied BGRA, opaque) shown for `delay_cs` hundredths of a second.
    pub fn frame(&mut self, img: &Image, delay_cs: u16) -> std::io::Result<()> {
        let n = img.w as usize * img.h as usize;
        // 1. Palette: the most common colours.
        let key = |p: &[u8]| ((p[2] as usize >> 3) << 10) | ((p[1] as usize >> 3) << 5) | (p[0] as usize >> 3);
        let mut counts = vec![0u32; 32768];
        let changed: Vec<bool> = match &self.prev {
            Some(prev) => (0..n).map(|i| prev[i * 4..i * 4 + 3] != img.px[i * 4..i * 4 + 3]).collect(),
            None => vec![true; n],
        };
        for i in 0..n {
            if changed[i] {
                counts[key(&img.px[i * 4..])] += 1;
            }
        }
        let mut order: Vec<usize> = (0..32768).filter(|&k| counts[k] > 0).collect();
        order.sort_by(|a, b| counts[*b].cmp(&counts[*a]));
        order.truncate(255);
        if order.is_empty() {
            order.push(0);
        }
        let pal: Vec<[u8; 3]> = order
            .iter()
            .map(|&k| {
                let (r, g, b) = ((k >> 10) & 31, (k >> 5) & 31, k & 31);
                [(r << 3 | r >> 2) as u8, (g << 3 | g >> 2) as u8, (b << 3 | b >> 2) as u8]
            })
            .collect();
        // 2. Nearest palette entry for every 15-bit colour actually used.
        let mut map = vec![u8::MAX; 32768];
        for (i, &k) in order.iter().enumerate() {
            map[k] = i as u8;
        }
        let nearest = |k: usize, map: &mut Vec<u8>| -> u8 {
            if map[k] != u8::MAX {
                return map[k];
            }
            let (r, g, b) = (((k >> 10) & 31) as i32 * 8, ((k >> 5) & 31) as i32 * 8, (k & 31) as i32 * 8);
            let mut best = (i32::MAX, 0u8);
            for (i, c) in pal.iter().enumerate() {
                let d = (c[0] as i32 - r).pow(2) * 3 + (c[1] as i32 - g).pow(2) * 4 + (c[2] as i32 - b).pow(2) * 2;
                if d < best.0 {
                    best = (d, i as u8);
                }
            }
            map[k] = best.1;
            best.1
        };
        // 3. Indices; 255 = transparent (unchanged).
        let mut idx = vec![255u8; n];
        let mut cur = self.prev.clone().unwrap_or_else(|| vec![0u8; n * 4]);
        for i in 0..n {
            if changed[i] {
                let p = &img.px[i * 4..i * 4 + 4];
                let ix = nearest(key(p), &mut map);
                idx[i] = ix;
                let c = pal[ix as usize];
                cur[i * 4] = c[2];
                cur[i * 4 + 1] = c[1];
                cur[i * 4 + 2] = c[0];
            }
        }
        // The previous frame we compare against is what the viewer now shows (quantised).
        self.prev = Some(cur);

        let o = &mut self.out;
        // Graphic control: delay, keep previous frame, transparent index 255.
        o.write_all(&[0x21, 0xF9, 4, 0b0000_0101])?;
        o.write_all(&delay_cs.to_le_bytes())?;
        o.write_all(&[255, 0])?;
        // Image descriptor with a 256-entry local colour table.
        o.write_all(&[0x2C, 0, 0, 0, 0])?;
        o.write_all(&self.w.to_le_bytes())?;
        o.write_all(&self.h.to_le_bytes())?;
        o.write_all(&[0x87])?;
        for i in 0..256 {
            let c = pal.get(i).copied().unwrap_or([0, 0, 0]);
            o.write_all(&c)?;
        }
        o.write_all(&[8])?; // LZW minimum code size
        let data = lzw(&idx);
        for chunk in data.chunks(255) {
            o.write_all(&[chunk.len() as u8])?;
            o.write_all(chunk)?;
        }
        o.write_all(&[0])
    }

    pub fn finish(mut self) -> std::io::Result<()> {
        self.out.write_all(&[0x3B])?;
        self.out.flush()
    }
}

/// GIF-flavoured LZW for 8-bit indices.
fn lzw(data: &[u8]) -> Vec<u8> {
    use std::collections::HashMap;
    const CLEAR: u16 = 256;
    const END: u16 = 257;
    let mut out = Vec::new();
    let (mut acc, mut nbits) = (0u32, 0u32);
    let mut emit = |code: u16, size: u32, out: &mut Vec<u8>| {
        acc |= (code as u32) << nbits;
        nbits += size;
        while nbits >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            nbits -= 8;
        }
    };
    let mut dict: HashMap<(u16, u8), u16> = HashMap::new();
    let mut next = 258u16;
    let mut size = 9u32;
    emit(CLEAR, size, &mut out);
    let mut cur: Option<u16> = None;
    for &b in data {
        match cur {
            None => cur = Some(b as u16),
            Some(c) => {
                if let Some(&code) = dict.get(&(c, b)) {
                    cur = Some(code);
                } else {
                    emit(c, size, &mut out);
                    if next < 4096 {
                        dict.insert((c, b), next);
                        next += 1;
                        if next > (1 << size) && size < 12 {
                            size += 1;
                        }
                    } else {
                        emit(CLEAR, size, &mut out);
                        dict.clear();
                        next = 258;
                        size = 9;
                    }
                    cur = Some(b as u16);
                }
            }
        }
    }
    if let Some(c) = cur {
        emit(c, size, &mut out);
    }
    emit(END, size, &mut out);
    if nbits > 0 {
        out.push(acc as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal GIF LZW decoder to check the encoder round-trips.
    fn unlzw(data: &[u8]) -> Vec<u8> {
        let mut dict: Vec<Vec<u8>> = (0..256).map(|i| vec![i as u8]).collect();
        dict.push(vec![]);
        dict.push(vec![]);
        let (mut pos, mut size) = (0usize, 9usize);
        let read = |pos: &mut usize, size: usize| -> u16 {
            let mut v = 0u16;
            for i in 0..size {
                let bit = (data[(*pos + i) / 8] >> ((*pos + i) % 8)) & 1;
                v |= (bit as u16) << i;
            }
            *pos += size;
            v
        };
        let mut out = vec![];
        let mut prev: Option<Vec<u8>> = None;
        loop {
            let code = read(&mut pos, size);
            if code == 256 {
                dict.truncate(258);
                size = 9;
                prev = None;
                continue;
            }
            if code == 257 {
                break;
            }
            let entry = if (code as usize) < dict.len() {
                dict[code as usize].clone()
            } else {
                let p = prev.clone().unwrap();
                let mut e = p.clone();
                e.push(p[0]);
                e
            };
            out.extend_from_slice(&entry);
            if let Some(p) = prev {
                let mut e = p.clone();
                e.push(entry[0]);
                dict.push(e);
                if dict.len() == (1 << size) && size < 12 {
                    size += 1;
                }
            }
            prev = Some(entry);
        }
        out
    }

    #[test]
    fn lzw_round_trips() {
        let mut data = vec![];
        for i in 0..20000u32 {
            data.push(((i * 7919) % 13 + (i / 500) % 3) as u8);
        }
        data.extend(std::iter::repeat(255).take(5000));
        assert_eq!(unlzw(&lzw(&data)), data);
    }

    /// A vertical stripe must stay vertical through encode + decode at widths that aren't a
    /// multiple of 16 (recordings came out sheared). Sizes are even, as
    /// recording and export round them. Leaves the files in %TEMP% for ffmpeg checks.
    #[test]
    fn odd_sizes_round_trip_unsheared() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        startup();
        for (w, h) in [(1002, 480), (1364, 778), (1250, 702), (640, 360)] {
            let path = std::env::temp_dir().join(format!("snip-shear-{w}x{h}.mp4"));
            let _ = std::fs::remove_file(&path);
            let mut img = Image::new(w, h);
            let x0 = w / 2;
            for y in 0..h as usize {
                for x in x0..x0 + 8 {
                    let i = y * w as usize * 4 + x as usize * 4;
                    img.px[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
            let wr = Mp4Writer::create(&path, w as u32, h as u32, 30, false).unwrap();
            for f in 0..10 {
                wr.video(&img, f as f64 / 30.0, 1.0 / 30.0).unwrap();
            }
            wr.finish().unwrap();
            let mut dec = Decoder::open(&path).unwrap();
            assert_eq!((dec.info.w, dec.info.h), (w, h));
            let (_, out) = dec.next().unwrap();
            // Brightest column in a row should be inside the stripe at the top and the bottom.
            let peak = |y: i32| (0..w).max_by_key(|&x| out.px[(y * w + x) as usize * 4 + 1]).unwrap();
            for y in [2, h / 2, h - 3] {
                let px = peak(y);
                assert!((x0..x0 + 8).contains(&px), "{w}x{h}: row {y} stripe at {px}, expected {x0}..{}", x0 + 8);
            }
        }
    }
}
