//! Direct2D / DirectWrite / WIC set-up and a small painter used by every window.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::{Interface, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows_numerics::{Matrix3x2, Vector2};

use crate::image::Image;
use crate::util;

pub const FONT: &str = "Segoe UI Variable Text";

struct Factories {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    wic: IWICImagingFactory,
    formats: HashMap<(u32, i32, i32, bool), IDWriteTextFormat>,
    strokes: HashMap<(i32, i32, i32), ID2D1StrokeStyle>,
}

thread_local! {
    static F: RefCell<Option<Factories>> = const { RefCell::new(None) };
}

pub fn init() -> Result<()> {
    unsafe {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        F.with(|f| *f.borrow_mut() = Some(Factories { d2d, dw, wic, formats: HashMap::new(), strokes: HashMap::new() }));
    }
    Ok(())
}

pub fn d2d() -> ID2D1Factory {
    F.with(|f| f.borrow().as_ref().unwrap().d2d.clone())
}

pub fn dwrite() -> IDWriteFactory {
    F.with(|f| f.borrow().as_ref().unwrap().dw.clone())
}

pub fn wic() -> IWICImagingFactory {
    F.with(|f| f.borrow().as_ref().unwrap().wic.clone())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A cached single-line text format, vertically centred in its box. `size` is in pixels.
pub fn text_format(size: f32, weight: i32, align: Align) -> IDWriteTextFormat {
    text_format_ex(size, weight, align, false)
}

/// `top`: multi-line text that starts at the top of its box (used for text annotations).
pub fn text_format_ex(size: f32, weight: i32, align: Align, top: bool) -> IDWriteTextFormat {
    let key = ((size * 10.0) as u32, weight, align as i32, top);
    if let Some(f) = F.with(|f| f.borrow().as_ref().unwrap().formats.get(&key).cloned()) {
        return f;
    }
    let fmt = unsafe {
        let f = dwrite()
            .CreateTextFormat(
                &util::hstr(FONT),
                None,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &util::hstr("en-us"),
            )
            .expect("text format");
        let _ = f.SetTextAlignment(match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        });
        let _ = f.SetParagraphAlignment(if top { DWRITE_PARAGRAPH_ALIGNMENT_NEAR } else { DWRITE_PARAGRAPH_ALIGNMENT_CENTER });
        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        f
    };
    F.with(|f| f.borrow_mut().as_mut().unwrap().formats.insert(key, fmt.clone()));
    fmt
}

/// Width and height of a single line of text.
pub fn measure(s: &str, size: f32, weight: i32) -> (f32, f32) {
    unsafe {
        let fmt = text_format(size, weight, Align::Left);
        let Ok(layout) = dwrite().CreateTextLayout(&util::utf16(s), &fmt, 10000.0, 10000.0) else {
            return (0.0, size);
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = layout.GetMetrics(&mut m);
        (m.widthIncludingTrailingWhitespace, m.height)
    }
}

pub fn rf(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn pt(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

pub fn inset(r: D2D_RECT_F, d: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d }
}

pub fn rect_contains(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// A render target for a window, using 96 DPI so one Direct2D unit equals one physical pixel.
pub fn hwnd_target(hwnd: HWND, w: u32, h: u32) -> Result<ID2D1HwndRenderTarget> {
    unsafe {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width: w.max(1), height: h.max(1) },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let rt = d2d().CreateHwndRenderTarget(&props, &hprops)?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        Ok(rt)
    }
}

/// Uploads `img`; an empty image gives a 1x1 transparent bitmap.
pub fn bitmap(rt: &ID2D1RenderTarget, img: &Image) -> Result<ID2D1Bitmap> {
    let empty = img.w <= 0 || img.h <= 0;
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        if empty {
            return rt.CreateBitmap(D2D_SIZE_U { width: 1, height: 1 }, Some([0u8; 4].as_ptr() as *const _), 4, &props);
        }
        rt.CreateBitmap(D2D_SIZE_U { width: img.w as u32, height: img.h as u32 }, Some(img.px.as_ptr() as *const _), img.stride() as u32, &props)
    }
}

/// A cached stroke style. Stroke styles belong to the factory, so they outlive render targets.
pub fn stroke_style(cap: D2D1_CAP_STYLE, join: D2D1_LINE_JOIN, dash: D2D1_DASH_STYLE) -> ID2D1StrokeStyle {
    let key = (cap.0, join.0, dash.0);
    if let Some(s) = F.with(|f| f.borrow().as_ref().unwrap().strokes.get(&key).cloned()) {
        return s;
    }
    let style = unsafe {
        d2d()
            .CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: cap,
                    endCap: cap,
                    dashCap: cap,
                    lineJoin: join,
                    miterLimit: 10.0,
                    dashStyle: dash,
                    dashOffset: 0.0,
                },
                None,
            )
            .expect("stroke style")
    };
    F.with(|f| f.borrow_mut().as_mut().unwrap().strokes.insert(key, style.clone()));
    style
}

pub fn round_style() -> ID2D1StrokeStyle {
    stroke_style(D2D1_CAP_STYLE_ROUND, D2D1_LINE_JOIN_ROUND, D2D1_DASH_STYLE_SOLID)
}

/// Builds a path geometry from points; `close` joins the ends, `filled` makes it fillable.
pub fn path(points: &[(f32, f32)], close: bool, filled: bool) -> Option<ID2D1PathGeometry> {
    if points.is_empty() {
        return None;
    }
    unsafe {
        let g = d2d().CreatePathGeometry().ok()?;
        let sink = g.Open().ok()?;
        sink.BeginFigure(
            pt(points[0].0, points[0].1),
            if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW },
        );
        for p in &points[1..] {
            sink.AddLine(pt(p.0, p.1));
        }
        sink.EndFigure(if close { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        sink.Close().ok()?;
        Some(g)
    }
}

/// A smooth path through `points` (Catmull-Rom converted to Béziers) for the pen tools.
pub fn smooth_path(points: &[(f32, f32)]) -> Option<ID2D1PathGeometry> {
    if points.len() < 3 {
        return path(points, false, false);
    }
    unsafe {
        let g = d2d().CreatePathGeometry().ok()?;
        let sink = g.Open().ok()?;
        sink.BeginFigure(pt(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
        let n = points.len();
        for i in 0..n - 1 {
            let p0 = points[if i == 0 { 0 } else { i - 1 }];
            let p1 = points[i];
            let p2 = points[i + 1];
            let p3 = points[(i + 2).min(n - 1)];
            let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
            let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(c1.0, c1.1),
                point2: pt(c2.0, c2.1),
                point3: pt(p2.0, p2.1),
            });
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close().ok()?;
        Some(g)
    }
}

pub fn translate(x: f32, y: f32) -> Matrix3x2 {
    Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: x, M32: y }
}

pub fn scale_translate(s: f32, x: f32, y: f32) -> Matrix3x2 {
    Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: x, M32: y }
}

pub fn identity() -> Matrix3x2 {
    translate(0.0, 0.0)
}

/// Thin wrapper that keeps one brush around and offers the shapes the UI needs.
pub struct Painter {
    pub rt: ID2D1RenderTarget,
    pub brush: ID2D1SolidColorBrush,
}

impl Painter {
    pub fn new<T: Interface>(rt: &T) -> Result<Painter> {
        let rt: ID2D1RenderTarget = rt.cast()?;
        let brush = unsafe { rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None)? };
        Ok(Painter { rt, brush })
    }

    pub fn b(&self, c: D2D1_COLOR_F) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c) };
        &self.brush
    }

    pub fn fill(&self, r: D2D_RECT_F, c: D2D1_COLOR_F) {
        unsafe { self.rt.FillRectangle(&r, self.b(c)) }
    }

    pub fn stroke(&self, r: D2D_RECT_F, c: D2D1_COLOR_F, w: f32) {
        unsafe { self.rt.DrawRectangle(&r, self.b(c), w, None) }
    }

    pub fn round(&self, r: D2D_RECT_F, rad: f32, c: D2D1_COLOR_F) {
        unsafe { self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, self.b(c)) }
    }

    pub fn round_stroke(&self, r: D2D_RECT_F, rad: f32, c: D2D1_COLOR_F, w: f32) {
        unsafe {
            self.rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, self.b(c), w, None)
        }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: D2D1_COLOR_F, w: f32) {
        unsafe { self.rt.DrawLine(pt(x0, y0), pt(x1, y1), self.b(c), w, None) }
    }

    pub fn line_styled(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: D2D1_COLOR_F, w: f32, s: &ID2D1StrokeStyle) {
        unsafe { self.rt.DrawLine(pt(x0, y0), pt(x1, y1), self.b(c), w, s) }
    }

    pub fn ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: D2D1_COLOR_F) {
        unsafe { self.rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rx, radiusY: ry }, self.b(c)) }
    }

    pub fn ellipse_stroke(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: D2D1_COLOR_F, w: f32) {
        unsafe {
            self.rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rx, radiusY: ry }, self.b(c), w, None)
        }
    }

    pub fn geom_fill(&self, g: &ID2D1PathGeometry, c: D2D1_COLOR_F) {
        unsafe { self.rt.FillGeometry(g, self.b(c), None) }
    }

    pub fn geom_stroke(&self, g: &ID2D1PathGeometry, c: D2D1_COLOR_F, w: f32, s: Option<&ID2D1StrokeStyle>) {
        unsafe { self.rt.DrawGeometry(g, self.b(c), w, s) }
    }

    pub fn text(&self, s: &str, r: D2D_RECT_F, size: f32, weight: i32, c: D2D1_COLOR_F, align: Align) {
        unsafe {
            let fmt = text_format(size, weight, align);
            self.rt.DrawText(
                &util::utf16(s),
                &fmt,
                &r,
                self.b(c),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// A flyout-style surface: rounded panel, 1px border and a soft drop shadow.
    pub fn panel(&self, r: D2D_RECT_F, rad: f32, fill: D2D1_COLOR_F, border: D2D1_COLOR_F, shadow: f32) {
        if shadow > 0.0 {
            let steps = 6;
            for i in 0..steps {
                let d = shadow * (i as f32 + 1.0) / steps as f32;
                let a = 0.10 * (1.0 - i as f32 / steps as f32);
                let sr = D2D_RECT_F { left: r.left - d, top: r.top - d + shadow * 0.4, right: r.right + d, bottom: r.bottom + d + shadow * 0.4 };
                self.round(sr, rad + d, D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: a * 0.5 });
            }
        }
        self.round(r, rad, fill);
        self.round_stroke(inset(r, 0.5), rad, border, 1.0);
    }
}
