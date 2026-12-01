//! Text recognition with the OCR engine built into Windows (offline, uses the user's languages).

use windows::core::Result;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

use crate::image::Image;

/// Runs OCR on a background thread and calls `done` on that thread with the text.
pub fn recognize_async(img: Image, done: impl FnOnce(Option<String>) + Send + 'static) {
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        done(recognize(&img).ok());
    });
}

pub fn recognize(img: &Image) -> Result<String> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    // Small text reads much better when enlarged; very large images must be shrunk to the limit.
    let max = OcrEngine::MaxImageDimension().unwrap_or(10000) as i32;
    let mut work = if img.h < 120 || img.w < 120 {
        img.resize(img.w * 3, img.h * 3)
    } else if img.h < 400 {
        img.resize(img.w * 2, img.h * 2)
    } else {
        img.clone()
    };
    if work.w > max || work.h > max {
        let f = max as f32 / work.w.max(work.h) as f32;
        work = work.resize((work.w as f32 * f) as i32, (work.h as f32 * f) as i32);
    }
    // Transparent areas (freeform captures) become white so they don't read as dark blobs.
    for p in work.px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 255 {
            for c in 0..3 {
                p[c] = (p[c] as u32 + 255 - a).min(255) as u8;
            }
            p[3] = 255;
        }
    }
    let writer = DataWriter::new()?;
    writer.WriteBytes(&work.px)?;
    let buf = writer.DetachBuffer()?;
    let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, work.w, work.h, BitmapAlphaMode::Premultiplied)?;
    let result = engine.RecognizeAsync(&bmp)?.join()?;
    let mut out = String::new();
    for line in result.Lines()? {
        if !out.is_empty() {
            out.push_str("\r\n");
        }
        out.push_str(&line.Text()?.to_string_lossy());
    }
    Ok(out)
}
