//! Encoding (PNG/JPEG via the Windows Imaging Component), the Save As dialog and capture history.

use std::path::{Path, PathBuf};

use windows::core::{Interface, Result, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, GENERIC_READ};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IStream, CLSCTX_INPROC_SERVER, STATSTG, STATFLAG_NONAME, STREAM_SEEK_SET};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileSaveDialog, IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, SHCreateMemStream,
    FOS_OVERWRITEPROMPT, FOS_STRICTFILETYPES, SIGDN_FILESYSPATH,
};

use crate::image::Image;
use crate::settings;
use crate::util;

fn wic() -> Result<IWICImagingFactory> {
    // A fresh factory per call keeps this usable from background threads.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

fn write_to(stream: &IStream, img: &Image, format: &str, quality: u8) -> Result<()> {
    unsafe {
        let jpg = format == "jpg";
        let container: GUID = if jpg { GUID_ContainerFormatJpeg } else { GUID_ContainerFormatPng };
        let enc = wic()?.CreateEncoder(&container, std::ptr::null())?;
        enc.Initialize(stream, WICBitmapEncoderNoCache)?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        let mut props: Option<IPropertyBag2> = None;
        enc.CreateNewFrame(&mut frame, &mut props)?;
        let frame = frame.unwrap();
        if jpg {
            if let Some(p) = &props {
                let mut name = util::wide("ImageQuality");
                let bag = PROPBAG2 { pstrName: PWSTR(name.as_mut_ptr()), ..Default::default() };
                let v = VARIANT::from(quality as f32 / 100.0);
                let _ = p.Write(1, &bag, &v);
            }
        }
        frame.Initialize(props.as_ref())?;
        frame.SetSize(img.w as u32, img.h as u32)?;
        let alpha = !jpg && img.has_transparency();
        let (mut fmt, buf, stride) = if alpha {
            (GUID_WICPixelFormat32bppBGRA, img.to_straight(), img.w as usize * 4)
        } else {
            let mut v = Vec::with_capacity(img.w as usize * img.h as usize * 3);
            for p in img.px.chunks_exact(4) {
                v.extend_from_slice(&p[..3]);
            }
            (GUID_WICPixelFormat24bppBGR, v, img.w as usize * 3)
        };
        let wanted = fmt;
        frame.SetPixelFormat(&mut fmt)?;
        if fmt == wanted {
            frame.WritePixels(img.h as u32, stride as u32, &buf)?;
        } else {
            // The encoder asked for something else; let WIC convert.
            let f = wic()?;
            let bmp = f.CreateBitmapFromMemory(img.w as u32, img.h as u32, &wanted, stride as u32, &buf)?;
            let conv = WICConvertBitmapSource(&fmt, &bmp)?;
            frame.WriteSource(&conv, std::ptr::null())?;
        }
        frame.Commit()?;
        enc.Commit()?;
        Ok(())
    }
}

/// Encodes to an in-memory PNG or JPEG.
pub fn encode(img: &Image, format: &str, quality: u8) -> Result<Vec<u8>> {
    unsafe {
        let stream = SHCreateMemStream(None).ok_or_else(windows::core::Error::empty)?;
        write_to(&stream, img, format, quality)?;
        let mut st = STATSTG::default();
        stream.Stat(&mut st, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut out = vec![0u8; st.cbSize as usize];
        let mut read = 0u32;
        let _ = stream.Read(out.as_mut_ptr() as *mut _, out.len() as u32, Some(&mut read));
        out.truncate(read as usize);
        Ok(out)
    }
}

pub fn save_file(img: &Image, path: &Path) -> Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
    let format = if ext == "jpg" || ext == "jpeg" { "jpg" } else { "png" };
    let bytes = encode(img, format, settings::get().jpg_quality)?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(path, bytes).map_err(|_| windows::core::Error::empty())
}

/// A free file name in `dir` such as `Screenshot 2026-12-01 14.03.22.png`.
pub fn unique_path(dir: &Path, ext: &str) -> PathBuf {
    let stamp = util::timestamp();
    let mut p = dir.join(format!("Screenshot {stamp}.{ext}"));
    let mut i = 2;
    while p.exists() {
        p = dir.join(format!("Screenshot {stamp} ({i}).{ext}"));
        i += 1;
    }
    p
}

/// Saves to the configured folder with an automatic name.
pub fn quick_save(img: &Image) -> Option<PathBuf> {
    let s = settings::get();
    let p = unique_path(&s.save_dir, &s.format);
    save_file(img, &p).ok().map(|_| p)
}

/// Shows the Windows Save As dialog and saves there.
pub fn save_as(owner: HWND, img: &Image) -> Option<PathBuf> {
    let s = settings::get();
    unsafe {
        let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let png_name = util::wide("PNG image");
        let png_spec = util::wide("*.png");
        let jpg_name = util::wide("JPEG image");
        let jpg_spec = util::wide("*.jpg;*.jpeg");
        let types = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(png_name.as_ptr()), pszSpec: PCWSTR(png_spec.as_ptr()) },
            COMDLG_FILTERSPEC { pszName: PCWSTR(jpg_name.as_ptr()), pszSpec: PCWSTR(jpg_spec.as_ptr()) },
        ];
        let _ = dlg.SetFileTypes(&types);
        let _ = dlg.SetFileTypeIndex(if s.format == "jpg" { 2 } else { 1 });
        let _ = dlg.SetDefaultExtension(&util::hstr(&s.format));
        let name = unique_path(&s.save_dir, &s.format);
        if let Some(n) = name.file_name().and_then(|n| n.to_str()) {
            let _ = dlg.SetFileName(&util::hstr(n));
        }
        let _ = std::fs::create_dir_all(&s.save_dir);
        if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&util::hstr(&s.save_dir.to_string_lossy()), None) {
            let _ = dlg.SetFolder(&folder);
        }
        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_STRICTFILETYPES);
        }
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(p.to_string().unwrap_or_default());
        CoTaskMemFree(Some(p.0 as *const _));
        save_file(img, &path).ok().map(|_| path)
    }
}

/// A Save As dialog for other file types. `filters` are (description, pattern) pairs.
pub fn save_dialog(owner: HWND, dir: &Path, name: &str, filters: &[(&str, &str)], ext: &str) -> Option<PathBuf> {
    unsafe {
        let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let wide: Vec<(Vec<u16>, Vec<u16>)> = filters.iter().map(|(n, p)| (util::wide(n), util::wide(p))).collect();
        let specs: Vec<COMDLG_FILTERSPEC> = wide.iter().map(|(n, p)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(p.as_ptr()) }).collect();
        let _ = dlg.SetFileTypes(&specs);
        let _ = dlg.SetDefaultExtension(&util::hstr(ext));
        let _ = dlg.SetFileName(&util::hstr(name));
        let _ = std::fs::create_dir_all(dir);
        if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&util::hstr(&dir.to_string_lossy()), None) {
            let _ = dlg.SetFolder(&folder);
        }
        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_STRICTFILETYPES);
        }
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(p.to_string().unwrap_or_default());
        CoTaskMemFree(Some(p.0 as *const _));
        Some(path)
    }
}

/// The Windows folder picker.
pub fn pick_folder(owner: HWND, start: &Path) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_PICKFOLDERS};
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if let Ok(opts) = dlg.GetOptions() {
            let _ = dlg.SetOptions(opts | FOS_PICKFOLDERS);
        }
        let _ = std::fs::create_dir_all(start);
        if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&util::hstr(&start.to_string_lossy()), None) {
            let _ = dlg.SetFolder(&folder);
        }
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(p.to_string().unwrap_or_default());
        CoTaskMemFree(Some(p.0 as *const _));
        Some(path)
    }
}

/// Loads any image Windows can decode, as premultiplied BGRA.
pub fn load(path: &Path) -> Option<Image> {
    unsafe {
        let f = wic().ok()?;
        let dec = f
            .CreateDecoderFromFilename(&util::hstr(&path.to_string_lossy()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let src: IWICBitmapSource = frame.cast().ok()?;
        let conv = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &src).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h).ok()?;
        let mut img = Image::new(w as i32, h as i32);
        conv.CopyPixels(std::ptr::null(), w * 4, &mut img.px).ok()?;
        Some(img)
    }
}

// ---- History -------------------------------------------------------------------------------

/// Saves a capture into the history folder on a background thread and prunes old entries.
pub fn add_to_history(img: Image) {
    let s = settings::get();
    if !s.history {
        return;
    }
    let dir = settings::history_dir();
    let max = s.history_max.max(1);
    std::thread::spawn(move || unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        let _ = std::fs::create_dir_all(&dir);
        let p = unique_path(&dir, "png");
        if let Ok(bytes) = encode(&img, "png", 100) {
            let _ = std::fs::write(&p, bytes);
        }
        let list = history_in(&dir);
        for old in list.iter().skip(max) {
            let _ = std::fs::remove_file(old);
        }
    });
}

fn history_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().extension().map(|x| x == "png").unwrap_or(false))
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, p)| p).collect()
}

/// History files, newest first.
pub fn history() -> Vec<PathBuf> {
    history_in(&settings::history_dir())
}
