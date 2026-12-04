//! Annotations drawn on top of a capture, in image pixel coordinates.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};

use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::{DWRITE_HIT_TEST_METRICS, DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_METRICS};

use crate::gfx::{self, pt, Align, Painter};
use crate::image::Image;
use crate::theme;
use crate::util::{self, Rect};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Pen,
    Highlighter,
    Text,
    Step,
    Blur,
    Spotlight,
    Magnify,
    Crop,
    /// Drag an area to copy its text (temporary tool behind the editor's OCR button).
    Ocr,
}

pub type P = (f32, f32);

#[derive(Clone)]
pub enum Shape {
    Arrow(P, P),
    Line(P, P),
    Rect(P, P),
    Ellipse(P, P),
    Pen(Vec<P>),
    Highlighter(Vec<P>),
    Text { at: P, text: String },
    Step { at: P, n: u32 },
    Blur { r: Rect, patch: Rc<Image> },
    /// Darkens everything except this area.
    Spotlight(P, P),
    /// A round lens at `at` showing `src` (the area under it) enlarged 2×.
    Magnify { at: P, r: f32, src: Rc<Image> },
}

#[derive(Clone)]
pub struct Annot {
    pub shape: Shape,
    pub color: u32,
    /// Size level 0..=3 (stroke width, text size).
    pub weight: usize,
    /// Look variant: shapes 0 outline / 1 tinted fill / 2 solid; arrows 0 normal / 1 double /
    /// 2 open head; lines 0 solid / 1 dashed / 2 dotted; text 0 outlined / 1 on a label / 2 plain.
    pub style: u8,
    /// Display scaling of the captured screen (1.5 at 150%), so strokes look the same
    /// thickness as on screen.
    pub k: f32,
}

/// The editor's colour palette (Fluent-ish, readable on screenshots).
pub const PALETTE: [u32; 8] = [0xE81123, 0xFF8C00, 0xFFD400, 0x16C60C, 0x0078D4, 0x8764B8, 0xFFFFFF, 0x1B1B1B];

pub const SIZES: usize = 4;

pub fn stroke_w(weight: usize) -> f32 {
    [2.5, 4.0, 7.0, 11.0][weight.min(SIZES - 1)]
}

pub fn text_size(weight: usize) -> f32 {
    [16.0, 22.0, 32.0, 48.0][weight.min(SIZES - 1)]
}

pub fn step_radius(weight: usize) -> f32 {
    [12.0, 15.0, 20.0, 27.0][weight.min(SIZES - 1)]
}

fn norm(a: P, b: P) -> D2D_RECT_F {
    D2D_RECT_F { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) }
}

/// Whether white or black text reads better on `c`.
fn contrast_text(c: u32) -> D2D1_COLOR_F {
    let r = ((c >> 16) & 0xFF) as f32;
    let g = ((c >> 8) & 0xFF) as f32;
    let b = (c & 0xFF) as f32;
    if 0.299 * r + 0.587 * g + 0.114 * b > 165.0 {
        theme::rgb(0x111111)
    } else {
        theme::rgb(0xFFFFFF)
    }
}

impl Annot {
    pub fn sw(&self) -> f32 {
        stroke_w(self.weight) * self.k
    }
    pub fn ts(&self) -> f32 {
        text_size(self.weight) * self.k
    }
    pub fn sr(&self) -> f32 {
        step_radius(self.weight) * self.k
    }
    pub fn hw(&self) -> f32 {
        highlighter_w(self.weight) * self.k
    }

    pub fn bounds(&self) -> D2D_RECT_F {
        let pad = self.sw() * 2.0;
        let grow = |r: D2D_RECT_F, d: f32| D2D_RECT_F { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d };
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) | Shape::Rect(a, b) | Shape::Ellipse(a, b) => grow(norm(*a, *b), pad + 6.0),
            Shape::Pen(pts) | Shape::Highlighter(pts) => {
                let mut r = D2D_RECT_F { left: f32::MAX, top: f32::MAX, right: f32::MIN, bottom: f32::MIN };
                for p in pts {
                    r.left = r.left.min(p.0);
                    r.top = r.top.min(p.1);
                    r.right = r.right.max(p.0);
                    r.bottom = r.bottom.max(p.1);
                }
                grow(r, pad * 2.0)
            }
            Shape::Text { at, text } => {
                let (w, h) = text_extent(text, self.ts());
                D2D_RECT_F { left: at.0 - 4.0, top: at.1 - 4.0, right: at.0 + w.max(12.0) + 4.0, bottom: at.1 + h + 4.0 }
            }
            Shape::Step { at, .. } => {
                let r = self.sr() + 2.0;
                D2D_RECT_F { left: at.0 - r, top: at.1 - r, right: at.0 + r, bottom: at.1 + r }
            }
            Shape::Blur { r, .. } => D2D_RECT_F { left: r.x as f32, top: r.y as f32, right: r.right() as f32, bottom: r.bottom() as f32 },
            Shape::Spotlight(a, b) => norm(*a, *b),
            Shape::Magnify { at, r, .. } => D2D_RECT_F { left: at.0 - r, top: at.1 - r, right: at.0 + r, bottom: at.1 + r },
        }
    }

    /// Whether (x, y) is on the annotation (with a little tolerance).
    pub fn hit(&self, x: f32, y: f32) -> bool {
        let tol = self.sw() / 2.0 + 5.0;
        let seg = |a: P, b: P| dist_to_segment((x, y), a, b) <= tol;
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => seg(*a, *b),
            Shape::Rect(a, b) if self.style > 0 => gfx::rect_contains(&norm(*a, *b), x, y),
            Shape::Rect(a, b) | Shape::Spotlight(a, b) => {
                let r = norm(*a, *b);
                let (tl, tr, br, bl) = ((r.left, r.top), (r.right, r.top), (r.right, r.bottom), (r.left, r.bottom));
                seg(tl, tr) || seg(tr, br) || seg(br, bl) || seg(bl, tl)
            }
            Shape::Magnify { at, r, .. } => ((x - at.0).powi(2) + (y - at.1).powi(2)).sqrt() <= *r,
            Shape::Ellipse(a, b) => {
                let r = norm(*a, *b);
                let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                let (rx, ry) = (((r.right - r.left) / 2.0).max(1.0), ((r.bottom - r.top) / 2.0).max(1.0));
                let d = (((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2)).sqrt();
                (d - 1.0).abs() * rx.min(ry) <= tol || (self.style > 0 && d <= 1.0)
            }
            Shape::Pen(pts) | Shape::Highlighter(pts) => {
                let extra = if matches!(self.shape, Shape::Highlighter(_)) { self.hw() / 2.0 } else { 0.0 };
                pts.windows(2).any(|w| dist_to_segment((x, y), w[0], w[1]) <= tol + extra)
                    || pts.first().map(|p| ((p.0 - x).powi(2) + (p.1 - y).powi(2)).sqrt() <= tol + extra).unwrap_or(false)
            }
            Shape::Text { .. } | Shape::Step { .. } | Shape::Blur { .. } => gfx::rect_contains(&self.bounds(), x, y),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        let m = |p: &mut P| {
            p.0 += dx;
            p.1 += dy;
        };
        match &mut self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) | Shape::Rect(a, b) | Shape::Ellipse(a, b) | Shape::Spotlight(a, b) => {
                m(a);
                m(b);
            }
            Shape::Pen(pts) | Shape::Highlighter(pts) => pts.iter_mut().for_each(m),
            // The magnified view is rebuilt by the editor after the move.
            Shape::Text { at, .. } | Shape::Step { at, .. } | Shape::Magnify { at, .. } => m(at),
            Shape::Blur { r, .. } => {
                // The pixelated patch is rebuilt by the editor after the move.
                *r = r.offset(dx.round() as i32, dy.round() as i32);
            }
        }
    }

    /// True for annotations too small to keep (an accidental click).
    pub fn is_degenerate(&self) -> bool {
        match &self.shape {
            Shape::Arrow(a, b) | Shape::Line(a, b) => (a.0 - b.0).abs() + (a.1 - b.1).abs() < 4.0,
            Shape::Rect(a, b) | Shape::Ellipse(a, b) | Shape::Spotlight(a, b) => (a.0 - b.0).abs() < 3.0 || (a.1 - b.1).abs() < 3.0,
            Shape::Magnify { r, .. } => *r < 12.0,
            Shape::Pen(p) | Shape::Highlighter(p) => p.is_empty(),
            Shape::Text { text, .. } => text.trim().is_empty(),
            Shape::Step { .. } => false,
            Shape::Blur { r, .. } => r.w < 3 || r.h < 3,
        }
    }
}

/// Ramer–Douglas–Peucker: drops points that are within `eps` of the line through their
/// neighbours, which removes hand jitter so wide strokes keep a steady direction.
pub fn simplify(pts: &[P], eps: f32) -> Vec<P> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    // Iterative, so a long winding stroke can't exhaust the stack.
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut todo = vec![(0, pts.len() - 1)];
    while let Some((s, e)) = todo.pop() {
        let (mut idx, mut far) = (0, 0.0f32);
        for i in s + 1..e {
            let d = dist_to_segment(pts[i], pts[s], pts[e]);
            if d > far {
                far = d;
                idx = i;
            }
        }
        if far > eps {
            keep[idx] = true;
            todo.push((s, idx));
            todo.push((idx, e));
        }
    }
    pts.iter().zip(&keep).filter(|(_, k)| **k).map(|(p, _)| *p).collect()
}

fn highlighter_w(weight: usize) -> f32 {
    [14.0, 20.0, 30.0, 42.0][weight.min(SIZES - 1)]
}

fn dist_to_segment(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) };
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

/// Width and height of a (possibly multi-line) text annotation.
pub fn text_extent(text: &str, size: f32) -> (f32, f32) {
    unsafe {
        let fmt = gfx::text_format_ex(size, 600, Align::Left, true);
        let s = if text.is_empty() { " " } else { text };
        let Ok(layout) = gfx::dwrite().CreateTextLayout(&util::utf16(s), &fmt, 100000.0, 100000.0) else {
            return (0.0, size);
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = layout.GetMetrics(&mut m);
        (m.widthIncludingTrailingWhitespace, m.height)
    }
}

/// Position of the caret after the last character of a text annotation, relative to its origin.
pub fn caret_pos(text: &str, size: f32) -> (f32, f32, f32) {
    unsafe {
        let fmt = gfx::text_format_ex(size, 600, Align::Left, true);
        let s = format!("{text}\u{200B}");
        let w = util::utf16(&s);
        let Ok(layout) = gfx::dwrite().CreateTextLayout(&w, &fmt, 100000.0, 100000.0) else {
            return (0.0, 0.0, size);
        };
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        let _ = layout.HitTestTextPosition((w.len() - 1) as u32, false, &mut x, &mut y, &mut m);
        (x, y, m.height)
    }
}

/// Bitmaps for blur patches and magnifier views, cached per render target. Each entry keeps a
/// `Weak` to its image so the address used as the key can't be reused by a newer image.
#[derive(Default)]
pub struct BitmapCache {
    map: HashMap<usize, (Weak<Image>, ID2D1Bitmap)>,
}

impl BitmapCache {
    pub fn clear(&mut self) {
        self.map.clear();
    }
    fn get(&mut self, p: &Painter, img: &Rc<Image>) -> Option<ID2D1Bitmap> {
        let key = Rc::as_ptr(img) as usize;
        if let Some((_, b)) = self.map.get(&key) {
            return Some(b.clone());
        }
        let b = gfx::bitmap(&p.rt, img).ok()?;
        if self.map.len() >= 64 {
            self.map.retain(|_, (w, _)| w.strong_count() > 0);
            if self.map.len() >= 64 {
                self.map.clear();
            }
        }
        self.map.insert(key, (Rc::downgrade(img), b.clone()));
        Some(b)
    }
}

pub fn draw(p: &Painter, a: &Annot, cache: &mut BitmapCache) {
    let c = theme::rgb(a.color);
    let w = a.sw();
    let round = gfx::round_style();
    unsafe {
        match &a.shape {
            Shape::Line(s, e) => {
                let dash = match a.style {
                    1 => D2D1_DASH_STYLE_DASH,
                    2 => D2D1_DASH_STYLE_DOT,
                    _ => D2D1_DASH_STYLE_SOLID,
                };
                let style = gfx::stroke_style(D2D1_CAP_STYLE_ROUND, D2D1_LINE_JOIN_ROUND, dash);
                p.line_styled(s.0, s.1, e.0, e.1, c, w, &style);
            }
            Shape::Arrow(s, e) => match a.style {
                1 => {
                    let mid = ((s.0 + e.0) / 2.0, (s.1 + e.1) / 2.0);
                    draw_arrow(p, mid, *e, c, w, false);
                    draw_arrow(p, mid, *s, c, w, false);
                }
                2 => draw_arrow(p, *s, *e, c, w, true),
                _ => draw_arrow(p, *s, *e, c, w, false),
            },
            Shape::Rect(s, e) => {
                let r = norm(*s, *e);
                match a.style {
                    1 => p.fill(r, theme::with_alpha(c, 0.22)),
                    2 => p.fill(r, c),
                    _ => {}
                }
                if a.style != 2 {
                    let g = gfx::path(&[(r.left, r.top), (r.right, r.top), (r.right, r.bottom), (r.left, r.bottom)], true, false);
                    if let Some(g) = g {
                        p.geom_stroke(&g, c, w, Some(&round));
                    }
                }
            }
            Shape::Ellipse(s, e) => {
                let r = norm(*s, *e);
                let (cx, cy, rx, ry) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0, (r.right - r.left) / 2.0, (r.bottom - r.top) / 2.0);
                match a.style {
                    1 => p.ellipse(cx, cy, rx, ry, theme::with_alpha(c, 0.22)),
                    2 => p.ellipse(cx, cy, rx, ry, c),
                    _ => {}
                }
                if a.style != 2 {
                    p.ellipse_stroke(cx, cy, rx, ry, c, w);
                }
            }
            Shape::Spotlight(..) => {} // drawn together by draw_all
            Shape::Magnify { at, r, src } => {
                let (cx, cy, r) = (at.0, at.1, *r);
                p.ellipse(cx, cy + r * 0.04, r + 3.0, r + 3.0, theme::rgba(0x000000, 0.25));
                if let (Some(b), Ok(geo)) = (cache.get(p, src), gfx::d2d().CreateEllipseGeometry(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r })) {
                    let params = D2D1_LAYER_PARAMETERS {
                        contentBounds: gfx::rf(cx - r, cy - r, 2.0 * r, 2.0 * r),
                        geometricMask: ManuallyDrop::new(Some(geo.into())),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: gfx::identity(),
                        opacity: 1.0,
                        opacityBrush: ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS_NONE,
                    };
                    p.rt.PushLayer(&params, None);
                    p.rt.DrawBitmap(&b, Some(&gfx::rf(cx - r, cy - r, 2.0 * r, 2.0 * r)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    p.rt.PopLayer();
                    let _ = ManuallyDrop::into_inner(params.geometricMask);
                }
                p.ellipse_stroke(cx, cy, r, r, theme::rgb(0xFFFFFF), (w * 0.8).max(2.0));
                p.ellipse_stroke(cx, cy, r + w * 0.4, r + w * 0.4, c, (w * 0.5).max(1.5));
            }
            Shape::Pen(pts) => {
                let pts = simplify(pts, 0.6);
                if pts.len() == 1 {
                    p.ellipse(pts[0].0, pts[0].1, w / 2.0, w / 2.0, c);
                } else if let Some(g) = gfx::smooth_path(&pts) {
                    p.geom_stroke(&g, c, w, Some(&round));
                }
            }
            Shape::Highlighter(pts) => {
                let hc = theme::with_alpha(c, 0.42);
                let hw = a.hw();
                // Smooth out hand jitter relative to the marker's width, then draw one stroke
                // with rounded ends and joins so its edges stay steady on diagonals.
                let pts = simplify(pts, (hw * 0.18).max(1.5));
                if pts.len() == 1 {
                    p.ellipse(pts[0].0, pts[0].1, hw / 2.0, hw / 2.0, hc);
                } else if let Some(g) = gfx::smooth_path(&pts) {
                    p.geom_stroke(&g, hc, hw, Some(&round));
                }
            }
            Shape::Text { at, text } if a.style == 1 => {
                // On a rounded label in the chosen colour.
                let (tw, th) = text_extent(text, a.ts());
                let pad = a.ts() * 0.35;
                let bg = gfx::rf(at.0 - pad, at.1 - pad * 0.6, tw + 2.0 * pad, th + 1.2 * pad);
                p.round(bg, pad, c);
                let fmt = gfx::text_format_ex(a.ts(), 600, Align::Left, true);
                p.rt.DrawText(&util::utf16(text), &fmt, &gfx::rf(at.0, at.1, 100000.0, 100000.0), p.b(contrast_text(a.color)), D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            Shape::Text { at, text } => {
                let fmt = gfx::text_format_ex(a.ts(), 600, Align::Left, true);
                let r = gfx::rf(at.0, at.1, 100000.0, 100000.0);
                let ws = util::utf16(text);
                // A thin outline in a contrasting colour keeps text readable on busy screenshots.
                let outline = if contrast_text(a.color).r > 0.5 { theme::rgba(0x000000, 0.55) } else { theme::rgba(0xFFFFFF, 0.65) };
                let o = (a.ts() / 18.0).max(1.0);
                let outlines: &[(f32, f32)] = if a.style == 2 { &[] } else { &[(-o, 0.0), (o, 0.0), (0.0, -o), (0.0, o)] };
                for &(dx, dy) in outlines {
                    p.rt.DrawText(&ws, &fmt, &gfx::rf(r.left + dx, r.top + dy, 100000.0, 100000.0), p.b(outline), D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                p.rt.DrawText(&ws, &fmt, &r, p.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            Shape::Step { at, n } => {
                let r = a.sr();
                p.ellipse(at.0, at.1 + r * 0.08, r + 1.0, r + 1.0, theme::rgba(0x000000, 0.25));
                p.ellipse(at.0, at.1, r, r, c);
                p.ellipse_stroke(at.0, at.1, r, r, theme::rgba(0xFFFFFF, 0.9), (r / 8.0).max(1.5));
                let label = n.to_string();
                let size = if *n >= 10 { r * 0.95 } else { r * 1.15 };
                p.text(&label, gfx::rf(at.0 - r, at.1 - r, r * 2.0, r * 2.0), size, 700, contrast_text(a.color), Align::Center);
            }
            Shape::Blur { r, patch } => {
                if let Some(b) = cache.get(p, patch) {
                    let d = gfx::rf(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
                    p.rt.DrawBitmap(&b, Some(&d), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                }
            }
        }
    }
}

/// Draws annotations in order, with all spotlights combined into one dimmed layer underneath
/// the other annotations (so overlapping spotlights don't darken each other).
pub fn draw_all<'a>(p: &Painter, annots: impl Iterator<Item = &'a Annot> + Clone, cache: &mut BitmapCache) {
    let spots: Vec<D2D_RECT_F> = annots
        .clone()
        .filter_map(|a| if let Shape::Spotlight(s, e) = a.shape { Some(norm(s, e)) } else { None })
        .collect();
    if !spots.is_empty() {
        unsafe {
            if let Ok(outer) = gfx::d2d().CreateRectangleGeometry(&gfx::rf(-1.0e6, -1.0e6, 2.0e6, 2.0e6)) {
                let mut geo: ID2D1Geometry = outer.into();
                for r in &spots {
                    let Ok(hole) = gfx::d2d().CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: *r, radiusX: 6.0, radiusY: 6.0 }) else { continue };
                    let Ok(path) = gfx::d2d().CreatePathGeometry() else { continue };
                    let Ok(sink) = path.Open() else { continue };
                    if geo.CombineWithGeometry(&hole, D2D1_COMBINE_MODE_EXCLUDE, None, 0.25, &sink).is_ok() && sink.Close().is_ok() {
                        geo = path.into();
                    }
                }
                p.rt.FillGeometry(&geo, p.b(theme::rgba(0x000000, 0.55)), None);
            }
        }
    }
    for a in annots {
        draw(p, a, cache);
    }
}

fn draw_arrow(p: &Painter, s: P, e: P, c: D2D1_COLOR_F, w: f32, open: bool) {
    let (dx, dy) = (e.0 - s.0, e.1 - s.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let head = (w * 3.2 + 6.0).min(len * 0.6);
    let half = head * 0.55;
    let base = (e.0 - ux * head, e.1 - uy * head);
    let left = (base.0 - uy * half, base.1 + ux * half);
    let right = (base.0 + uy * half, base.1 - ux * half);
    if open {
        p.line_styled(s.0, s.1, e.0, e.1, c, w, &gfx::round_style());
        if let Some(g) = gfx::path(&[left, e, right], false, false) {
            p.geom_stroke(&g, c, w, Some(&gfx::round_style()));
        }
        return;
    }
    // The shaft stops inside the head so its round cap doesn't poke through the tip.
    let shaft_end = (e.0 - ux * head * 0.8, e.1 - uy * head * 0.8);
    p.line_styled(s.0, s.1, shaft_end.0, shaft_end.1, c, w, &gfx::round_style());
    if let Some(g) = gfx::path(&[e, left, (e.0 - ux * head * 0.82, e.1 - uy * head * 0.82), right], true, true) {
        p.geom_fill(&g, c);
        p.geom_stroke(&g, c, (w * 0.5).max(1.0), Some(&gfx::round_style()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplify_removes_jitter() {
        // A diagonal stroke with ±1px wobble collapses to its two ends.
        let pts: Vec<P> = (0..50).map(|i| (i as f32 * 2.0, i as f32 * 2.0 + if i % 2 == 0 { 1.0 } else { -1.0 })).collect();
        assert_eq!(simplify(&pts, 2.0).len(), 2);
        // A real corner survives.
        let corner = vec![(0.0, 0.0), (50.0, 0.0), (50.0, 50.0)];
        assert_eq!(simplify(&corner, 2.0).len(), 3);
    }
}
