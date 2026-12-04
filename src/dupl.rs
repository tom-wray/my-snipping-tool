//! Fast screen capture for recording with DXGI Desktop Duplication: the GPU hands over each new
//! desktop frame and only the recorded area is copied back to memory. Used when the area is on
//! a single (non-rotated) monitor; otherwise the recorder falls back to GDI.

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Foundation::HMODULE;

use crate::util::Rect;

pub struct Dupl {
    output: IDXGIOutput1,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: Option<IDXGIOutputDuplication>,
    staging: ID3D11Texture2D,
    /// The area relative to the monitor's top-left corner.
    local: Rect,
}

impl Dupl {
    pub fn new(area: Rect) -> Option<Dupl> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut ai = 0;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                ai += 1;
                let mut oi = 0;
                while let Ok(out) = adapter.EnumOutputs(oi) {
                    oi += 1;
                    let Ok(desc) = out.GetDesc() else { continue };
                    let mon = Rect::from_win(desc.DesktopCoordinates);
                    if mon.intersect(&area) != area {
                        continue;
                    }
                    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                        return None;
                    }
                    let mut device = None;
                    let mut ctx = None;
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut ctx),
                    )
                    .ok()?;
                    let (device, ctx) = (device?, ctx?);
                    let output: IDXGIOutput1 = out.cast().ok()?;
                    let dup = output.DuplicateOutput(&device).ok()?;
                    let td = D3D11_TEXTURE2D_DESC {
                        Width: area.w as u32,
                        Height: area.h as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    device.CreateTexture2D(&td, None, Some(&mut staging)).ok()?;
                    return Some(Dupl {
                        output,
                        device,
                        ctx,
                        dup: Some(dup),
                        staging: staging?,
                        local: area.offset(-mon.x, -mon.y),
                    });
                }
            }
            None
        }
    }

    /// Copies a new desktop frame into `dst` (bottom-up 32-bit rows of the area) if there is
    /// one. Returns Ok(false) when nothing changed, Err when duplication stopped working.
    pub fn frame(&mut self, dst: &mut [u8]) -> Result<bool, ()> {
        unsafe {
            if self.dup.is_none() {
                // Lost earlier (display change, secure desktop); try to get it back.
                self.dup = self.output.DuplicateOutput(&self.device).ok();
            }
            let Some(dup) = self.dup.as_ref() else { return Ok(false) };
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match dup.AcquireNextFrame(0, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    self.dup = None;
                    return Ok(false);
                }
                Err(_) => return Err(()),
            }
            // LastPresentTime 0: only the pointer moved, the desktop image is unchanged.
            let copied = info.LastPresentTime != 0 && (|| {
                let tex: ID3D11Texture2D = res.as_ref()?.cast().ok()?;
                let l = self.local;
                let b = D3D11_BOX { left: l.x as u32, top: l.y as u32, front: 0, right: l.right() as u32, bottom: l.bottom() as u32, back: 1 };
                self.ctx.CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &tex, 0, Some(&b));
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
                let row = l.w as usize * 4;
                let h = l.h as usize;
                for y in 0..h {
                    let src = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), row);
                    let d = (h - 1 - y) * row; // flip to bottom-up
                    dst[d..d + row].copy_from_slice(src);
                }
                self.ctx.Unmap(&self.staging, 0);
                Some(())
            })()
            .is_some();
            let _ = dup.ReleaseFrame();
            Ok(copied)
        }
    }
}
