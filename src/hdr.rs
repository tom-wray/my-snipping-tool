//! Correct screenshots of HDR screens.
//!
//! With HDR on, Windows composes the desktop in a wide, bright colour space and the ordinary
//! screen copy comes out washed out. For each HDR screen this grabs the real (16-bit float)
//! desktop with Desktop Duplication and maps it back to normal brightness using the screen's
//! own "SDR content brightness" setting, so screenshots look like what you see.

use windows::core::Interface;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::image::Image;
use crate::util::Rect;

/// The brightness (nits) Windows uses for SDR content on the display named `gdi_name`.
fn sdr_white_nits(gdi_name: &[u16; 32]) -> f32 {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() {
            return 200.0;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).is_err() {
            return 200.0;
        }
        for p in &paths[..np as usize] {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            name.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            name.header.adapterId = p.sourceInfo.adapterId;
            name.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0 {
                continue;
            }
            let a = name.viewGdiDeviceName.iter().take_while(|&&c| c != 0);
            let b = gdi_name.iter().take_while(|&&c| c != 0);
            if !a.eq(b) {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            white.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            white.header.size = std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32;
            white.header.adapterId = p.targetInfo.adapterId;
            white.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0 {
                // 1000 means 80 nits.
                return white.SDRWhiteLevel as f32 / 1000.0 * 80.0;
            }
        }
        200.0
    }
}

fn half_to_f32(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1F) as i32;
    let m = (h & 0x3FF) as f32;
    s * match e {
        0 => m / 1024.0 * 2f32.powi(-14),
        31 => f32::INFINITY,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Linear light -> sRGB byte, rolling off highlights above SDR white gently.
fn encode(v: f32) -> u8 {
    let v = v.max(0.0);
    let v = if v <= 0.8 { v } else { 0.8 + 0.2 * (1.0 - (-(v - 0.8) / 0.2).exp()) };
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Replaces the parts of `img` (a screen copy of `vs`, in virtual-desktop pixels) that are on
/// HDR screens.
fn fix(img: &mut Image, vs: Rect) {
    let started = std::time::Instant::now();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return };
        let mut ai = 0;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut device_ctx: Option<(ID3D11Device, ID3D11DeviceContext)> = None;
            let mut oi = 0;
            while let Ok(out) = adapter.EnumOutputs(oi) {
                oi += 1;
                let Ok(out6) = out.cast::<IDXGIOutput6>() else { continue };
                let Ok(desc) = out6.GetDesc1() else { continue };
                if desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                    continue;
                }
                if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                    continue;
                }
                let mon = Rect::from_win(desc.DesktopCoordinates);
                if mon.intersect(&vs).is_empty() {
                    continue;
                }
                if device_ctx.is_none() {
                    let (mut d, mut c) = (None, None);
                    if D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, Some(&mut c)).is_err() {
                        break;
                    }
                    if let (Some(d), Some(c)) = (d, c) {
                        device_ctx = Some((d, c));
                    }
                }
                let Some((device, ctx)) = &device_ctx else { break };
                let white = sdr_white_nits(&desc.DeviceName);
                if grab_output(&out6, device, ctx, mon, img, vs, 80.0 / white).is_some() {
                    crate::info!("HDR screen {:?} captured (SDR white {white:.0} nits) in {:.0} ms", mon, started.elapsed().as_secs_f64() * 1000.0);
                } else {
                    crate::warn!("HDR capture of {:?} failed; using the normal screen copy", mon);
                }
            }
        }
    }
}

unsafe fn grab_output(out: &IDXGIOutput6, device: &ID3D11Device, ctx: &ID3D11DeviceContext, mon: Rect, img: &mut Image, vs: Rect, scale: f32) -> Option<()> {
    unsafe {
        let dup = out.DuplicateOutput1(device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT]).ok()?;
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        // The first frame after starting duplication is the current desktop.
        dup.AcquireNextFrame(500, &mut info, &mut res).ok()?;
        let result = (|| {
            let tex: ID3D11Texture2D = res.as_ref()?.cast().ok()?;
            let mut td = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut td);
            if td.Format != DXGI_FORMAT_R16G16B16A16_FLOAT {
                return None;
            }
            let sd = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                MipLevels: 1,
                ArraySize: 1,
                ..td
            };
            let mut staging = None;
            device.CreateTexture2D(&sd, None, Some(&mut staging)).ok()?;
            let staging = staging?;
            ctx.CopyResource(&staging, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
            // The part of the texture that lands inside `img`, in texture coordinates.
            let tex_area = Rect::new(mon.x, mon.y, (td.Width as i32).min(mon.w), (td.Height as i32).min(mon.h));
            let dst = Rect::new(vs.x, vs.y, img.w, img.h);
            let part = tex_area.intersect(&dst).offset(-mon.x, -mon.y);
            for y in part.y..part.bottom() {
                let dy = mon.y - vs.y + y;
                let row = (m.pData as *const u8).add(y as usize * m.RowPitch as usize) as *const u16;
                for x in part.x..part.right() {
                    let dx = mon.x - vs.x + x;
                    let p = row.add(x as usize * 4);
                    let (r, g, b) = (half_to_f32(*p) * scale, half_to_f32(*p.add(1)) * scale, half_to_f32(*p.add(2)) * scale);
                    let i = ((dy * img.w + dx) * 4) as usize;
                    img.px[i..i + 4].copy_from_slice(&[encode(b), encode(g), encode(r), 255]);
                }
            }
            ctx.Unmap(&staging, 0);
            Some(())
        })();
        let _ = dup.ReleaseFrame();
        result
    }
}

static HDR_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Re-checks whether any screen has HDR on (at startup and when displays change).
pub fn refresh() {
    let on = any_hdr();
    HDR_ON.store(on, std::sync::atomic::Ordering::Relaxed);
    crate::info!("HDR screens: {}", if on { "yes" } else { "no" });
}

/// Like capture::grab, but corrects HDR screens.
pub fn grab(r: Rect) -> Image {
    let mut img = crate::capture::grab(r);
    if HDR_ON.load(std::sync::atomic::Ordering::Relaxed) {
        fix(&mut img, r);
    }
    img
}

fn any_hdr() -> bool {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
        let mut ai = 0;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0;
            while let Ok(out) = adapter.EnumOutputs(oi) {
                oi += 1;
                if let Ok(o6) = out.cast::<IDXGIOutput6>() {
                    if o6.GetDesc1().map(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_and_encoding() {
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert_eq!(half_to_f32(0xC000), -2.0);
        assert_eq!(encode(0.0), 0);
        assert_eq!(encode(-1.0), 0);
        assert!(encode(0.5) > 180 && encode(0.5) < 195);
        assert!(encode(5.0) >= 250, "bright highlights roll off to near white");
    }
}
