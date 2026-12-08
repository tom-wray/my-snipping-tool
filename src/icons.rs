//! Line icons drawn with Direct2D in the Fluent style (thin strokes, rounded ends), so the app
//! needs no icon font or image files and stays sharp at every scale.

use windows::Win32::Graphics::Direct2D::Common::{D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN, D2D_RECT_F};

use crate::gfx::{self, pt, Align, Painter};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub enum Icon {
    Rect,
    Window,
    Screen,
    AllScreens,
    Freeform,
    Eyedropper,
    Close,
    Pointer,
    Arrow,
    Line,
    Ellipse,
    Pen,
    Highlighter,
    Text,
    Step,
    Blur,
    Crop,
    Undo,
    Redo,
    Ocr,
    Pin,
    Save,
    Copy,
    Scroll,
    Resize,
    Check,
    Camera,
    Timer,
    ChevronDown,
    Record,
    Speaker,
    Mic,
    Play,
    Pause,
    Scissors,
    Trash,
    Zoom,
    Film,
    Spotlight,
    More,
    Webcam,
}

/// Draws `icon` centred on (cx, cy) in a `size`-pixel box.
pub fn draw(p: &Painter, icon: Icon, cx: f32, cy: f32, size: f32, c: D2D1_COLOR_F) {
    let s = size / 16.0;
    let ox = cx - 8.0 * s;
    let oy = cy - 8.0 * s;
    let m = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let w = 1.25 * s;
    let round = gfx::round_style();
    let poly = |pts: &[(f32, f32)], close: bool| {
        let v: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| m(x, y)).collect();
        if let Some(g) = gfx::path(&v, close, false) {
            p.geom_stroke(&g, c, w, Some(&round));
        }
    };
    let line = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let (a, b) = m(x0, y0);
        let (d, e) = m(x1, y1);
        p.line_styled(a, b, d, e, c, w, &round);
    };
    let rrect = |l: f32, t: f32, r: f32, b: f32, rad: f32| {
        let (a, b2) = m(l, t);
        let (d, e) = m(r, b);
        p.round_stroke(D2D_RECT_F { left: a, top: b2, right: d, bottom: e }, rad * s, c, w);
    };
    match icon {
        Icon::Rect => rrect(2.0, 3.5, 14.0, 12.5, 1.5),
        Icon::Window => {
            rrect(1.5, 2.5, 14.5, 13.5, 1.5);
            line(1.5, 5.5, 14.5, 5.5);
        }
        Icon::Screen => {
            rrect(1.5, 2.0, 14.5, 11.0, 1.5);
            line(8.0, 11.0, 8.0, 13.5);
            line(5.0, 14.0, 11.0, 14.0);
        }
        Icon::AllScreens => {
            rrect(0.75, 3.0, 7.5, 9.0, 1.0);
            rrect(8.5, 3.0, 15.25, 9.0, 1.0);
            line(4.1, 9.0, 4.1, 11.5);
            line(11.9, 9.0, 11.9, 11.5);
            line(2.0, 12.5, 14.0, 12.5);
        }
        Icon::Freeform => {
            let pts = [(3.0, 8.0), (4.0, 3.5), (9.0, 2.5), (13.5, 5.0), (12.5, 10.0), (8.0, 11.0), (6.0, 13.5), (3.0, 12.5), (3.0, 8.0)];
            let v: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| m(x, y)).collect();
            if let Some(g) = gfx::smooth_path(&v) {
                p.geom_stroke(&g, c, w, Some(&round));
            }
        }
        Icon::Eyedropper => {
            line(2.5, 13.5, 3.5, 12.5);
            poly(&[(3.5, 12.5), (3.5, 10.5), (9.0, 5.0), (11.0, 7.0), (5.5, 12.5)], true);
            line(8.0, 4.0, 12.0, 8.0);
            let (x, y) = m(11.5, 4.5);
            p.ellipse(x, y, 2.3 * s, 2.3 * s, c);
        }
        Icon::Close => {
            line(4.0, 4.0, 12.0, 12.0);
            line(12.0, 4.0, 4.0, 12.0);
        }
        Icon::Pointer => poly(&[(4.0, 2.0), (4.0, 13.0), (6.8, 10.4), (8.8, 14.5), (10.6, 13.7), (8.6, 9.6), (12.3, 9.6)], true),
        Icon::Arrow => {
            line(3.0, 13.0, 13.0, 3.0);
            poly(&[(7.0, 3.0), (13.0, 3.0), (13.0, 9.0)], false);
        }
        Icon::Line => line(3.0, 13.0, 13.0, 3.0),
        Icon::Ellipse => {
            let (x, y) = m(8.0, 8.0);
            p.ellipse_stroke(x, y, 6.25 * s, 5.0 * s, c, w);
        }
        Icon::Pen => {
            poly(&[(2.5, 13.5), (3.2, 10.6), (10.8, 3.0), (13.0, 5.2), (5.4, 12.8)], true);
            line(9.2, 4.6, 11.4, 6.8);
        }
        Icon::Highlighter => {
            poly(&[(4.5, 10.0), (10.5, 4.0), (13.0, 6.5), (7.0, 12.5)], true);
            poly(&[(4.5, 10.0), (3.0, 13.0), (5.5, 13.5), (7.0, 12.5)], false);
            let (a, b) = m(1.5, 15.0);
            let (d, e) = m(14.5, 15.0);
            p.line_styled(a, b, d, e, crate::theme::with_alpha(c, 0.45), w * 1.4, &round);
        }
        Icon::Text => {
            line(3.5, 3.5, 12.5, 3.5);
            line(8.0, 3.5, 8.0, 13.0);
            line(6.0, 13.0, 10.0, 13.0);
        }
        Icon::Step => {
            let (x, y) = m(8.0, 8.0);
            p.ellipse_stroke(x, y, 6.25 * s, 6.25 * s, c, w);
            p.text("1", gfx::rf(x - 6.0 * s, y - 6.0 * s, 12.0 * s, 12.0 * s), 9.0 * s, 600, c, Align::Center);
        }
        Icon::Blur => {
            for i in 0..3 {
                for j in 0..3 {
                    let a = if (i + j) % 2 == 0 { 0.95 } else { 0.35 };
                    let (x, y) = m(2.0 + i as f32 * 4.25, 2.0 + j as f32 * 4.25);
                    p.round(gfx::rf(x, y, 3.5 * s, 3.5 * s), 0.8 * s, crate::theme::with_alpha(c, c.a * a));
                }
            }
        }
        Icon::Crop => {
            poly(&[(4.5, 1.5), (4.5, 11.5), (14.5, 11.5)], false);
            poly(&[(1.5, 4.5), (11.5, 4.5), (11.5, 14.5)], false);
        }
        Icon::Undo | Icon::Redo => {
            let fx = |x: f32| if icon == Icon::Redo { 16.0 - x } else { x };
            unsafe {
                if let Ok(g) = gfx::d2d().CreatePathGeometry() {
                    if let Ok(sink) = g.Open() {
                        let q = |x: f32, y: f32| {
                            let (a, b) = m(fx(x), y);
                            pt(a, b)
                        };
                        sink.BeginFigure(q(3.5, 6.0), D2D1_FIGURE_BEGIN_HOLLOW);
                        sink.AddLine(q(10.0, 6.0));
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: q(14.0, 6.0), point2: q(14.0, 13.0), point3: q(10.0, 13.0) });
                        sink.AddLine(q(6.0, 13.0));
                        sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        let _ = sink.Close();
                        p.geom_stroke(&g, c, w, Some(&round));
                    }
                }
            }
            poly(&[(fx(6.5), 3.0), (fx(3.5), 6.0), (fx(6.5), 9.0)], false);
        }
        Icon::Ocr => {
            poly(&[(2.0, 5.0), (2.0, 2.0), (5.0, 2.0)], false);
            poly(&[(11.0, 2.0), (14.0, 2.0), (14.0, 5.0)], false);
            poly(&[(14.0, 11.0), (14.0, 14.0), (11.0, 14.0)], false);
            poly(&[(5.0, 14.0), (2.0, 14.0), (2.0, 11.0)], false);
            line(5.5, 5.5, 10.5, 5.5);
            line(8.0, 5.5, 8.0, 10.5);
        }
        Icon::Pin => {
            poly(&[(6.0, 2.0), (10.0, 2.0), (9.5, 3.0), (9.5, 7.0), (11.5, 9.0), (4.5, 9.0), (6.5, 7.0), (6.5, 3.0)], true);
            line(8.0, 9.0, 8.0, 14.5);
        }
        Icon::Save => {
            line(8.0, 2.0, 8.0, 10.0);
            poly(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)], false);
            poly(&[(2.0, 10.5), (2.0, 14.0), (14.0, 14.0), (14.0, 10.5)], false);
        }
        Icon::Copy => {
            poly(&[(5.5, 4.0), (5.5, 1.5), (14.5, 1.5), (14.5, 10.5), (12.0, 10.5)], false);
            rrect(1.5, 5.0, 11.0, 14.5, 1.5);
        }
        Icon::Scroll => {
            rrect(3.0, 1.5, 13.0, 14.5, 1.5);
            poly(&[(5.5, 6.0), (8.0, 8.5), (10.5, 6.0)], false);
            poly(&[(5.5, 9.5), (8.0, 12.0), (10.5, 9.5)], false);
        }
        Icon::Resize => {
            line(3.0, 13.0, 13.0, 3.0);
            poly(&[(8.0, 3.0), (13.0, 3.0), (13.0, 8.0)], false);
            poly(&[(3.0, 8.0), (3.0, 13.0), (8.0, 13.0)], false);
        }
        Icon::Check => poly(&[(3.0, 8.5), (6.5, 12.0), (13.0, 4.5)], false),
        Icon::Camera => {
            rrect(1.5, 4.5, 14.5, 13.5, 2.0);
            poly(&[(5.0, 4.5), (6.2, 2.5), (9.8, 2.5), (11.0, 4.5)], false);
            let (x, y) = m(8.0, 9.0);
            p.ellipse_stroke(x, y, 2.6 * s, 2.6 * s, c, w);
        }
        Icon::Timer => {
            let (x, y) = m(8.0, 9.0);
            p.ellipse_stroke(x, y, 5.75 * s, 5.75 * s, c, w);
            line(8.0, 9.0, 8.0, 6.0);
            line(8.0, 9.0, 10.0, 10.5);
            line(6.5, 1.5, 9.5, 1.5);
        }
        Icon::ChevronDown => poly(&[(3.5, 6.0), (8.0, 10.5), (12.5, 6.0)], false),
        Icon::Speaker => {
            poly(&[(2.0, 6.0), (5.0, 6.0), (9.0, 2.5), (9.0, 13.5), (5.0, 10.0), (2.0, 10.0)], true);
            poly(&[(11.5, 5.5), (12.5, 8.0), (11.5, 10.5)], false);
        }
        Icon::Mic => {
            rrect(5.5, 1.5, 10.5, 10.0, 2.5);
            poly(&[(3.0, 7.5), (3.5, 10.0), (6.0, 12.5), (10.0, 12.5), (12.5, 10.0), (13.0, 7.5)], false);
            line(8.0, 12.5, 8.0, 14.5);
        }
        Icon::Play => {
            let v: Vec<(f32, f32)> = [(4.5, 2.5), (13.0, 8.0), (4.5, 13.5)].iter().map(|&(x, y)| m(x, y)).collect();
            if let Some(g) = gfx::path(&v, true, true) {
                p.geom_fill(&g, c);
            }
        }
        Icon::Pause => {
            let (a, b) = m(4.0, 2.5);
            p.round(gfx::rf(a, b, 2.75 * s, 11.0 * s), 1.0 * s, c);
            let (a, b) = m(9.25, 2.5);
            p.round(gfx::rf(a, b, 2.75 * s, 11.0 * s), 1.0 * s, c);
        }
        Icon::Scissors => {
            let (x, y) = m(4.5, 12.0);
            p.ellipse_stroke(x, y, 2.3 * s, 2.3 * s, c, w);
            let (x, y) = m(11.5, 12.0);
            p.ellipse_stroke(x, y, 2.3 * s, 2.3 * s, c, w);
            line(5.8, 10.2, 11.5, 1.5);
            line(10.2, 10.2, 4.5, 1.5);
        }
        Icon::Trash => {
            line(2.0, 4.0, 14.0, 4.0);
            poly(&[(6.0, 4.0), (6.5, 2.0), (9.5, 2.0), (10.0, 4.0)], false);
            poly(&[(3.5, 4.0), (4.5, 14.0), (11.5, 14.0), (12.5, 4.0)], false);
        }
        Icon::Zoom => {
            let (x, y) = m(7.0, 7.0);
            p.ellipse_stroke(x, y, 4.75 * s, 4.75 * s, c, w);
            line(10.5, 10.5, 14.0, 14.0);
            line(5.0, 7.0, 9.0, 7.0);
            line(7.0, 5.0, 7.0, 9.0);
        }
        Icon::Webcam => {
            let (x, y) = m(8.0, 7.0);
            p.ellipse_stroke(x, y, 5.5 * s, 5.5 * s, c, w);
            p.ellipse(x, y, 1.8 * s, 1.8 * s, c);
            line(5.0, 14.0, 11.0, 14.0);
            line(8.0, 12.5, 8.0, 14.0);
        }
        Icon::More => {
            for x in [3.5, 8.0, 12.5] {
                let (a, b) = m(x, 8.0);
                p.ellipse(a, b, 1.4 * s, 1.4 * s, c);
            }
        }
        Icon::Spotlight => {
            for (x, y, ww, hh) in [(1.5, 1.5, 13.0, 3.0), (1.5, 11.5, 13.0, 3.0), (1.5, 4.5, 3.0, 7.0), (11.5, 4.5, 3.0, 7.0)] {
                let (a, b) = m(x, y);
                p.fill(gfx::rf(a, b, ww * s, hh * s), crate::theme::with_alpha(c, c.a * 0.45));
            }
            rrect(4.5, 4.5, 11.5, 11.5, 1.0);
        }
        Icon::Film => {
            rrect(1.5, 2.5, 14.5, 13.5, 1.5);
            line(4.5, 2.5, 4.5, 13.5);
            line(11.5, 2.5, 11.5, 13.5);
            line(1.5, 8.0, 4.5, 8.0);
            line(11.5, 8.0, 14.5, 8.0);
        }
        Icon::Record => {
            let (x, y) = m(8.0, 8.0);
            p.ellipse_stroke(x, y, 6.25 * s, 6.25 * s, c, w);
            p.ellipse(x, y, 3.25 * s, 3.25 * s, crate::theme::rgb(0xE81123));
        }
    }
}
