//! Audio for recordings: system sound (WASAPI loopback of the default output) and the default
//! microphone, both converted to 48 kHz stereo and mixed by the recorder.

use std::collections::VecDeque;

use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};

pub const RATE: u32 = 48_000;

#[derive(Clone, Copy)]
enum Fmt {
    F32,
    I16,
    I32,
}

/// Streaming linear resampler to 48 kHz stereo.
struct Resampler {
    step: f64,
    pos: f64,
    buf: Vec<[f32; 2]>,
}

impl Resampler {
    fn new(in_rate: u32) -> Self {
        Resampler { step: in_rate as f64 / RATE as f64, pos: 0.0, buf: Vec::new() }
    }

    fn feed(&mut self, input: &[[f32; 2]], out: &mut VecDeque<f32>) {
        if (self.step - 1.0).abs() < 1e-9 {
            for f in input {
                out.push_back(f[0]);
                out.push_back(f[1]);
            }
            return;
        }
        self.buf.extend_from_slice(input);
        while self.pos + 1.0 < self.buf.len() as f64 {
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            let (a, b) = (self.buf[i], self.buf[i + 1]);
            out.push_back(a[0] + (b[0] - a[0]) * t);
            out.push_back(a[1] + (b[1] - a[1]) * t);
            self.pos += self.step;
        }
        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
    }
}

pub struct Source {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    channels: usize,
    fmt: Fmt,
    rs: Resampler,
    /// Interleaved 48 kHz stereo samples waiting to be mixed.
    pub queue: VecDeque<f32>,
}

impl Source {
    /// `loopback`: the sound the PC is playing; otherwise the default microphone.
    pub fn open(loopback: bool) -> Option<Source> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = en.GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole).ok()?;
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
            let wf = client.GetMixFormat().ok()?;
            let w = &*wf;
            let channels = w.nChannels.max(1) as usize;
            let rate = w.nSamplesPerSec;
            let tag = w.wFormatTag as u32;
            let float = tag == WAVE_FORMAT_IEEE_FLOAT
                || (tag == WAVE_FORMAT_EXTENSIBLE && {
                    let ext = &*(wf as *const WAVEFORMATEXTENSIBLE);
                    let sub = ext.SubFormat;
                    sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
                });
            let fmt = match (float, w.wBitsPerSample) {
                (true, 32) => Some(Fmt::F32),
                (false, 16) => Some(Fmt::I16),
                (false, 32) => Some(Fmt::I32),
                _ => None,
            };
            let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
            let ok = fmt.is_some() && client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, wf, None).is_ok();
            CoTaskMemFree(Some(wf as *const _));
            if !ok {
                return None;
            }
            let capture: IAudioCaptureClient = client.GetService().ok()?;
            client.Start().ok()?;
            Some(Source { client, capture, channels, fmt: fmt.unwrap(), rs: Resampler::new(rate), queue: VecDeque::new() })
        }
    }

    /// Reads everything the device has buffered. With `keep` false (paused or muted) it is
    /// thrown away so it can't build up.
    pub fn pump(&mut self, keep: bool) {
        unsafe {
            let mut frames_buf: Vec<[f32; 2]> = Vec::new();
            while let Ok(n) = self.capture.GetNextPacketSize() {
                if n == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                    break;
                }
                if keep {
                    let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                    let ch = self.channels;
                    for f in 0..frames as usize {
                        let sample = |c: usize| -> f32 {
                            if silent || data.is_null() {
                                return 0.0;
                            }
                            let i = f * ch + c.min(ch - 1);
                            match self.fmt {
                                Fmt::F32 => *(data as *const f32).add(i),
                                Fmt::I16 => *(data as *const i16).add(i) as f32 / 32768.0,
                                Fmt::I32 => *(data as *const i32).add(i) as f32 / 2147483648.0,
                            }
                        };
                        frames_buf.push([sample(0), sample(1)]);
                    }
                }
                let _ = self.capture.ReleaseBuffer(frames);
            }
            if keep && !frames_buf.is_empty() {
                self.rs.feed(&frames_buf, &mut self.queue);
            }
        }
    }

    /// Takes `n` stereo frames, padding with silence if the device delivered fewer (loopback
    /// sends nothing at all while the PC is silent).
    pub fn take(&mut self, n: usize, out: &mut [f32], gain: f32) {
        // Stay in sync: never let more than half a second pile up.
        let max = RATE as usize; // samples (0.5 s stereo)
        if self.queue.len() > max + n * 2 {
            let extra = self.queue.len() - max;
            self.queue.drain(..extra & !1);
        }
        for s in out.iter_mut().take(n * 2) {
            *s += self.queue.pop_front().unwrap_or(0.0) * gain;
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_duration() {
        let mut rs = Resampler::new(44_100);
        let mut out = VecDeque::new();
        let input = vec![[0.5f32, -0.5]; 44_100];
        rs.feed(&input, &mut out);
        let frames = out.len() / 2;
        assert!((frames as i64 - 48_000).abs() < 3, "{frames}");
    }
}
