//! The editor window: annotate, crop, resize, then copy, save, pin or copy the text.

use std::rc::Rc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::Graphics::Imaging::{GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::annot::{self, Annot, BitmapCache, Shape, Tool, PALETTE};
use crate::capture;
use crate::clipboard;
use crate::gfx::{self, rf, Align, Painter};
use crate::icons::{self, Icon};
use crate::image::Image;
use crate::save;
use crate::settings;
use crate::theme::{self, rgba, Theme};
use crate::toast::{self, Badge};
use crate::util::{self, Rect};
use crate::win::{self, Handler};

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Tool(Tool),
    Style,
    Resize,
    Undo,
    Redo,
    Ocr,
    Pin,
    Save,
    Copy,
}

#[derive(Clone, Copy, PartialEq)]
enum Flyout {
    None,
    Style,
    Resize,
}

enum Drag {
    Create(Annot),
    OcrRect((f32, f32), (f32, f32)),
    BlurRect((f32, f32), (f32, f32)),
    Move { idx: usize, last: (f32, f32), moved: bool },
    Crop((f32, f32), (f32, f32)),
    Pan { last: (i32, i32) },
}

#[derive(Clone)]
struct Snap {
    annots: Vec<Annot>,
    crop: Rect,
}

const WM_MOUSELEAVE: u32 = 0x02A3;
const RESIZE_STEPS: [u32; 7] = [25, 33, 50, 75, 100, 150, 200];

struct Editor {
    base: Rc<Image>,
    /// Whether `base` has transparent pixels (freeform captures), so a checkerboard is drawn.
    transparent: bool,
    annots: Vec<Annot>,
    crop: Rect,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    tool: Tool,
    color: u32,
    weight: usize,
    style: u8,
    out_scale: u32,
    zoom: f32,
    fit: bool,
    offset: (f32, f32),
    rt: Option<ID2D1HwndRenderTarget>,
    base_bmp: Option<ID2D1Bitmap>,
    checker: Option<ID2D1BitmapBrush>,
    cache: BitmapCache,
    drag: Option<Drag>,
    selected: Option<usize>,
    /// Text annotation being typed into.
    editing: Option<usize>,
    /// The current text edit created its annotation.
    edit_new: bool,
    /// The current text edit has recorded its undo step.
    edit_undo: bool,
    /// High surrogate from WM_CHAR waiting for its pair.
    surrogate: Option<u16>,
    flyout: Flyout,
    hover: Option<Item>,
    mouse: (i32, i32),
    space: bool,
    src: Option<Rect>,
    /// Display scaling where the capture was taken; annotations are sized with it.
    k: f32,
    /// Toolbar button with keyboard focus (Tab / Shift+Tab), index into items().
    kfocus: Option<usize>,
    /// Tool to return to after a one-off text grab.
    prev_tool: Tool,
}

fn tool_icon(t: Tool) -> Icon {
    match t {
        Tool::Select => Icon::Pointer,
        Tool::Arrow => Icon::Arrow,
        Tool::Line => Icon::Line,
        Tool::Rect => Icon::Rect,
        Tool::Ellipse => Icon::Ellipse,
        Tool::Pen => Icon::Pen,
        Tool::Highlighter => Icon::Highlighter,
        Tool::Text => Icon::Text,
        Tool::Step => Icon::Step,
        Tool::Blur => Icon::Blur,
        Tool::Spotlight => Icon::Spotlight,
        Tool::Magnify => Icon::Zoom,
        Tool::Crop => Icon::Crop,
        Tool::Ocr => Icon::Ocr,
    }
}

fn tool_tip(t: Tool) -> &'static str {
    match t {
        Tool::Select => "Select and move  (V)",
        Tool::Arrow => "Arrow  (A)",
        Tool::Line => "Line  (L)",
        Tool::Rect => "Rectangle  (R)",
        Tool::Ellipse => "Ellipse  (E)",
        Tool::Pen => "Pen  (P)",
        Tool::Highlighter => "Highlighter  (H)",
        Tool::Text => "Text  (T)",
        Tool::Step => "Numbered step  (N)",
        Tool::Blur => "Blur / pixelate  (B)",
        Tool::Spotlight => "Spotlight: darken everything else  (S)",
        Tool::Magnify => "Magnifier: enlarge a detail  (M)",
        Tool::Crop => "Crop  (C)",
        Tool::Ocr => "Drag over text to copy it",
    }
}

const TOOLS: [Tool; 13] = [
    Tool::Select,
    Tool::Arrow,
    Tool::Line,
    Tool::Rect,
    Tool::Ellipse,
    Tool::Pen,
    Tool::Highlighter,
    Tool::Text,
    Tool::Step,
    Tool::Blur,
    Tool::Spotlight,
    Tool::Magnify,
    Tool::Crop,
];

impl Editor {
    fn s(&self, hwnd: HWND) -> f32 {
        win::dpi_scale(hwnd)
    }

    fn bar_h(&self, hwnd: HWND) -> f32 {
        48.0 * self.s(hwnd)
    }

    fn canvas(&self, hwnd: HWND) -> D2D_RECT_F {
        let (w, h) = win::client_size(hwnd);
        D2D_RECT_F { left: 0.0, top: self.bar_h(hwnd), right: w as f32, bottom: h as f32 }
    }

    fn items(&self, hwnd: HWND) -> Vec<(Item, D2D_RECT_F)> {
        let s = self.s(hwnd);
        let (w, _) = win::client_size(hwnd);
        let b = 34.0 * s;
        let y = (self.bar_h(hwnd) - b) / 2.0;
        let mut out = vec![];
        let mut x = 8.0 * s;
        for t in TOOLS {
            out.push((Item::Tool(t), rf(x, y, b, b)));
            x += b + 1.0 * s;
        }
        x += 10.0 * s;
        out.push((Item::Style, rf(x, y, b + 14.0 * s, b)));
        x += b + 16.0 * s;
        out.push((Item::Resize, rf(x, y, b, b)));
        x += b + 12.0 * s;
        out.push((Item::Undo, rf(x, y, b, b)));
        x += b + 2.0 * s;
        out.push((Item::Redo, rf(x, y, b, b)));
        // Right-aligned actions.
        let copy_w = 76.0 * s;
        let mut rx = w as f32 - 8.0 * s - copy_w;
        out.push((Item::Copy, rf(rx, y, copy_w, b)));
        for it in [Item::Save, Item::Pin, Item::Ocr] {
            rx -= b + 2.0 * s;
            out.push((it, rf(rx, y, b, b)));
        }
        out
    }

    fn item_at(&self, hwnd: HWND, x: i32, y: i32) -> Option<Item> {
        self.items(hwnd).into_iter().find(|(_, r)| gfx::rect_contains(r, x as f32, y as f32)).map(|(i, _)| i)
    }

    fn item_rect(&self, hwnd: HWND, it: Item) -> D2D_RECT_F {
        self.items(hwnd).into_iter().find(|(i, _)| *i == it).map(|(_, r)| r).unwrap_or_default()
    }

    // ---- view ----------------------------------------------------------------------------

    fn refit(&mut self, hwnd: HWND) {
        let c = self.canvas(hwnd);
        let m = 28.0 * self.s(hwnd);
        let cw = (c.right - c.left - 2.0 * m).max(10.0);
        let ch = (c.bottom - c.top - 2.0 * m).max(10.0);
        if self.fit {
            self.zoom = (cw / self.crop.w.max(1) as f32).min(ch / self.crop.h.max(1) as f32).min(1.0);
        }
        let iw = self.crop.w as f32 * self.zoom;
        let ih = self.crop.h as f32 * self.zoom;
        if self.fit || (iw <= c.right - c.left && ih <= c.bottom - c.top) {
            self.offset = (c.left + ((c.right - c.left) - iw) / 2.0, c.top + ((c.bottom - c.top) - ih) / 2.0);
        }
        self.offset.0 = self.offset.0.round();
        self.offset.1 = self.offset.1.round();
    }

    fn set_zoom(&mut self, hwnd: HWND, z: f32, anchor: (f32, f32)) {
        let z = z.clamp(0.05, 16.0);
        let (ix, iy) = self.to_image(anchor.0, anchor.1);
        self.zoom = z;
        self.fit = false;
        self.offset = (anchor.0 - (ix - self.crop.x as f32) * z, anchor.1 - (iy - self.crop.y as f32) * z);
        let c = self.canvas(hwnd);
        if self.crop.w as f32 * z <= c.right - c.left && self.crop.h as f32 * z <= c.bottom - c.top {
            self.refit(hwnd);
        }
    }

    fn to_image(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.offset.0) / self.zoom + self.crop.x as f32, (y - self.offset.1) / self.zoom + self.crop.y as f32)
    }

    fn image_screen_rect(&self) -> D2D_RECT_F {
        rf(self.offset.0, self.offset.1, self.crop.w as f32 * self.zoom, self.crop.h as f32 * self.zoom)
    }

    // ---- editing --------------------------------------------------------------------------

    fn snapshot(&self) -> Snap {
        Snap { annots: self.annots.clone(), crop: self.crop }
    }

    fn push_undo(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > 300 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn undo(&mut self, hwnd: HWND) {
        self.commit_text();
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            let crop_changed = s.crop != self.crop;
            self.annots = s.annots;
            self.crop = s.crop;
            self.selected = None;
            if crop_changed {
                self.fit = true;
                self.refit(hwnd);
            }
        }
    }

    fn redo(&mut self, hwnd: HWND) {
        self.commit_text();
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            let crop_changed = s.crop != self.crop;
            self.annots = s.annots;
            self.crop = s.crop;
            self.selected = None;
            if crop_changed {
                self.fit = true;
                self.refit(hwnd);
            }
        }
    }

    fn next_step(&self) -> u32 {
        self.annots.iter().filter_map(|a| if let Shape::Step { n, .. } = a.shape { Some(n) } else { None }).max().unwrap_or(0) + 1
    }

    /// Starts typing into text annotation `i`; a new one has already pushed its undo step.
    fn begin_edit(&mut self, i: usize, new: bool) {
        self.editing = Some(i);
        self.edit_new = new;
        self.edit_undo = new;
        self.surrogate = None;
    }

    /// Records one undo step per text edit, just before its first change.
    fn text_changing(&mut self) {
        if !self.edit_undo {
            self.push_undo();
            self.edit_undo = true;
        }
    }

    fn edit_text(&mut self) -> Option<&mut String> {
        match self.editing.and_then(|i| self.annots.get_mut(i)) {
            Some(Annot { shape: Shape::Text { text, .. }, .. }) => Some(text),
            _ => None,
        }
    }

    fn commit_text(&mut self) {
        if let Some(i) = self.editing.take() {
            if i < self.annots.len() && self.annots[i].is_degenerate() {
                self.annots.remove(i);
                // A new text box left empty: its creation step is now a no-op.
                if self.edit_new {
                    self.undo.pop();
                }
                self.selected = None;
            }
        }
    }

    fn blur_patch(&self, r: Rect) -> Option<(Rect, Rc<Image>)> {
        let r = r.intersect(&self.base.bounds());
        if r.w < 3 || r.h < 3 {
            return None;
        }
        let block = (r.w.min(r.h) / 4).clamp(6, 14);
        Some((r, Rc::new(self.base.pixelate(r, block))))
    }

    fn set_tool(&mut self, hwnd: HWND, t: Tool) {
        self.commit_text();
        self.tool = t;
        if t != Tool::Select {
            self.selected = None;
        }
        self.flyout = Flyout::None;
        win::invalidate(hwnd);
    }

    /// Changes the colour or thickness, also applying it to the selected annotation.
    fn apply_style(&mut self) {
        if let Some(i) = self.selected.or(self.editing) {
            if i < self.annots.len() && !matches!(self.annots[i].shape, Shape::Blur { .. }) {
                if self.editing == Some(i) {
                    self.text_changing();
                } else {
                    self.push_undo();
                }
                self.annots[i].color = self.color;
                self.annots[i].weight = self.weight;
                self.annots[i].style = self.style;
            }
        }
    }

    // ---- output ---------------------------------------------------------------------------

    /// The final image: crop + annotations, scaled if a resize is set.
    fn output(&self) -> Image {
        let img = if self.annots.is_empty() {
            self.base.crop(self.crop)
        } else {
            self.render().unwrap_or_else(|| self.base.crop(self.crop))
        };
        if self.out_scale != 100 {
            let f = self.out_scale as f32 / 100.0;
            img.resize((img.w as f32 * f).round() as i32, (img.h as f32 * f).round() as i32)
        } else {
            img
        }
    }

    fn render(&self) -> Option<Image> {
        unsafe {
            let (w, h) = (self.crop.w as u32, self.crop.h as u32);
            let wicbmp = gfx::wic().CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad).ok()?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = gfx::d2d().CreateWicBitmapRenderTarget(&wicbmp, &props).ok()?;
            let p = Painter::new(&rt).ok()?;
            let bmp = gfx::bitmap(&rt, &self.base).ok()?;
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
            rt.SetTransform(&gfx::translate(-self.crop.x as f32, -self.crop.y as f32));
            rt.DrawBitmap(&bmp, Some(&rf(0.0, 0.0, self.base.w as f32, self.base.h as f32)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            let mut cache = BitmapCache::default();
            annot::draw_all(&p, self.annots.iter(), &mut cache);
            rt.EndDraw(None, None).ok()?;
            let mut img = Image::new(w as i32, h as i32);
            wicbmp.CopyPixels(std::ptr::null(), w * 4, &mut img.px).ok()?;
            Some(img)
        }
    }

    fn copy(&mut self, hwnd: HWND) {
        self.commit_text();
        let img = self.output();
        if clipboard::set_image(hwnd, &img) {
            toast::show("Copied to clipboard", "", Badge::Check, None);
            if settings::get().close_editor_on_copy {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }

    fn save(&mut self, hwnd: HWND, ask: bool) {
        self.commit_text();
        let img = self.output();
        let saved = if ask { save::save_as(hwnd, &img) } else { save::quick_save(&img) };
        if let Some(p) = saved {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            toast::show("Saved", &format!("{name}  ·  click to show"), Badge::Check, Some(p));
        } else if !ask {
            toast::show("Couldn't save", "Check the save folder in settings", Badge::Info, None);
        }
    }

    fn pin(&mut self) {
        self.commit_text();
        let at = self.src.map(|r| (r.x, r.y));
        crate::pin::open(self.output(), at);
    }

    /// Copies text from the whole image.
    fn ocr(&mut self) {
        self.commit_text();
        let img = self.output();
        toast::show("Reading text…", "", Badge::Info, None);
        crate::ocr::recognize_async(img, crate::post_ocr_result);
    }

    /// Copies text from an area of the image (image coordinates).
    fn ocr_area(&mut self, r: Rect) {
        let full = self.render().unwrap_or_else(|| self.base.crop(self.crop));
        let local = r.intersect(&self.crop).offset(-self.crop.x, -self.crop.y);
        if local.w < 4 || local.h < 4 {
            return self.ocr();
        }
        toast::show("Reading text…", "", Badge::Info, None);
        crate::ocr::recognize_async(full.crop(local), crate::post_ocr_result);
    }

    /// Saves (if needed) and puts the file's path on the clipboard.
    fn copy_path(&mut self, hwnd: HWND) {
        self.commit_text();
        if let Some(p) = save::quick_save(&self.output()) {
            clipboard::set_text(hwnd, &p.display().to_string());
            toast::show("File path copied", &p.display().to_string(), Badge::Check, Some(p));
        }
    }

    /// The magnifier's view: the area under the lens, at half size (shown 2× enlarged).
    fn magnify_src(&self, at: (f32, f32), r: f32) -> Rc<Image> {
        let half = (r / 2.0).max(4.0);
        Rc::new(self.base.crop(Rect::new((at.0 - half) as i32, (at.1 - half) as i32, (half * 2.0) as i32, (half * 2.0) as i32)))
    }

    fn press(&mut self, hwnd: HWND, it: Item) {
        match it {
            Item::Tool(t) => self.set_tool(hwnd, t),
            Item::Style => self.flyout = if self.flyout == Flyout::Style { Flyout::None } else { Flyout::Style },
            Item::Resize => self.flyout = if self.flyout == Flyout::Resize { Flyout::None } else { Flyout::Resize },
            Item::Undo => self.undo(hwnd),
            Item::Redo => self.redo(hwnd),
            Item::Ocr => {
                if self.tool == Tool::Ocr {
                    self.tool = self.prev_tool;
                } else {
                    self.prev_tool = self.tool;
                    self.tool = Tool::Ocr;
                    toast::show("Drag over the text to copy", "or click anywhere for the whole image", Badge::Info, None);
                }
            }
            Item::Pin => self.pin(),
            Item::Save => self.save(hwnd, win::shift()),
            Item::Copy => self.copy(hwnd),
        }
        win::invalidate(hwnd);
    }

    // ---- flyouts ----------------------------------------------------------------------------

    fn flyout_rect(&self, hwnd: HWND) -> D2D_RECT_F {
        let s = self.s(hwnd);
        match self.flyout {
            Flyout::None => D2D_RECT_F::default(),
            Flyout::Style => {
                let a = self.item_rect(hwnd, Item::Style);
                rf(a.left, a.bottom + 6.0 * s, 8.0 * s + PALETTE.len() as f32 * 32.0 * s + 8.0 * s, if self.style_names().is_some() { 152.0 } else { 104.0 } * s)
            }
            Flyout::Resize => {
                let a = self.item_rect(hwnd, Item::Resize);
                rf(a.left, a.bottom + 6.0 * s, 168.0 * s, 8.0 * s + RESIZE_STEPS.len() as f32 * 32.0 * s + 8.0 * s)
            }
        }
    }

    /// Style choices for the current tool (or the selected annotation), if it has any.
    fn style_names(&self) -> Option<[&'static str; 3]> {
        let shape_tool = self.selected.and_then(|i| self.annots.get(i)).map(|a| match a.shape {
            Shape::Arrow(..) => Tool::Arrow,
            Shape::Line(..) => Tool::Line,
            Shape::Rect(..) => Tool::Rect,
            Shape::Ellipse(..) => Tool::Ellipse,
            Shape::Text { .. } => Tool::Text,
            _ => Tool::Select,
        });
        match shape_tool.unwrap_or(self.tool) {
            Tool::Rect | Tool::Ellipse => Some(["Outline", "Tinted", "Solid"]),
            Tool::Arrow => Some(["Arrow", "Double", "Open"]),
            Tool::Line => Some(["Solid", "Dashed", "Dotted"]),
            Tool::Text => Some(["Outlined", "Label", "Plain"]),
            _ => None,
        }
    }

    /// Hit targets inside the open flyout: (kind, index, rect). kind 0 = colour, 1 = size,
    /// 2 = scale, 3 = style.
    fn flyout_items(&self, hwnd: HWND) -> Vec<(u8, usize, D2D_RECT_F)> {
        let s = self.s(hwnd);
        let f = self.flyout_rect(hwnd);
        let mut v = vec![];
        match self.flyout {
            Flyout::Style => {
                for i in 0..PALETTE.len() {
                    v.push((0, i, rf(f.left + 8.0 * s + i as f32 * 32.0 * s, f.top + 8.0 * s, 32.0 * s, 32.0 * s)));
                }
                for i in 0..annot::SIZES {
                    v.push((1, i, rf(f.left + 8.0 * s + i as f32 * 44.0 * s, f.top + 56.0 * s, 40.0 * s, 40.0 * s)));
                }
                if let Some(names) = self.style_names() {
                    let w = (f.right - f.left - 16.0 * s) / 3.0;
                    for i in 0..names.len() {
                        v.push((3, i, rf(f.left + 8.0 * s + i as f32 * w, f.top + 108.0 * s, w - 4.0 * s, 36.0 * s)));
                    }
                }
            }
            Flyout::Resize => {
                for (i, _) in RESIZE_STEPS.iter().enumerate() {
                    v.push((2, i, rf(f.left + 4.0 * s, f.top + 8.0 * s + i as f32 * 32.0 * s, f.right - f.left - 8.0 * s, 32.0 * s)));
                }
            }
            Flyout::None => {}
        }
        v
    }

    // ---- painting ---------------------------------------------------------------------------

    fn ensure_target(&mut self, hwnd: HWND) {
        if self.rt.is_some() {
            return;
        }
        let (w, h) = win::client_size(hwnd);
        let Ok(rt) = gfx::hwnd_target(hwnd, w as u32, h as u32) else { return };
        self.base_bmp = gfx::bitmap(&rt, &self.base).ok();
        // 16x16 checkerboard for transparent (freeform) captures.
        let mut ch = Image::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                let v = if (x / 8 + y / 8) % 2 == 0 { 0xFF } else { 0xE6 };
                let i = ((y * 16 + x) * 4) as usize;
                ch.px[i..i + 4].copy_from_slice(&[v, v, v, 0xFF]);
            }
        }
        self.checker = gfx::bitmap(&rt, &ch).ok().and_then(|b| unsafe {
            rt.CreateBitmapBrush(
                &b,
                Some(&D2D1_BITMAP_BRUSH_PROPERTIES {
                    extendModeX: D2D1_EXTEND_MODE_WRAP,
                    extendModeY: D2D1_EXTEND_MODE_WRAP,
                    interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                }),
                None,
            )
            .ok()
        });
        self.cache.clear();
        self.rt = Some(rt);
    }

    fn paint(&mut self, hwnd: HWND) {
        self.ensure_target(hwnd);
        let Some(rt) = self.rt.clone() else { return };
        let Ok(p) = Painter::new(&rt) else { return };
        let t = theme::current();
        let s = self.s(hwnd);
        let canvas = self.canvas(hwnd);
        let mut cache = std::mem::take(&mut self.cache);
        unsafe {
            rt.BeginDraw();
            rt.SetTransform(&gfx::identity());
            rt.Clear(Some(&theme::rgb(t.backdrop_rgb)));
            p.fill(canvas, t.backdrop);
            p.line(0.0, canvas.top + 0.5, canvas.right, canvas.top + 0.5, t.divider, 1.0);

            // Image with a soft shadow.
            let ir = self.image_screen_rect();
            p.panel(gfx::inset(ir, -1.0), 2.0, rgba(0x000000, 0.0), rgba(0x000000, 0.0), 12.0 * s);
            rt.PushAxisAlignedClip(&canvas, D2D1_ANTIALIAS_MODE_ALIASED);
            if self.transparent {
                if let Some(cb) = &self.checker {
                    rt.FillRectangle(&ir, cb);
                }
            }
            let m = gfx::scale_translate(self.zoom, self.offset.0 - self.crop.x as f32 * self.zoom, self.offset.1 - self.crop.y as f32 * self.zoom);
            rt.SetTransform(&m);
            let crop_f = rf(self.crop.x as f32, self.crop.y as f32, self.crop.w as f32, self.crop.h as f32);
            rt.PushAxisAlignedClip(&crop_f, D2D1_ANTIALIAS_MODE_ALIASED);
            if let Some(b) = &self.base_bmp {
                let interp = if self.zoom >= 1.0 { D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
                rt.DrawBitmap(b, Some(&rf(0.0, 0.0, self.base.w as f32, self.base.h as f32)), 1.0, interp, None);
            }
            match &self.drag {
                Some(Drag::Create(a)) => annot::draw_all(&p, self.annots.iter().chain(std::iter::once(a)), &mut cache),
                _ => annot::draw_all(&p, self.annots.iter(), &mut cache),
            }
            match &self.drag {
                Some(Drag::OcrRect(a, b)) => {
                    let r = rf(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs());
                    p.fill(r, theme::with_alpha(t.accent, 0.18));
                    p.stroke(r, t.accent, 1.5 / self.zoom);
                }
                Some(Drag::BlurRect(a, b)) => {
                    let r = rf(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs());
                    p.fill(r, rgba(0x808080, 0.35));
                    p.stroke(r, t.accent, 1.5 / self.zoom);
                }
                _ => {}
            }
            // Selection outline.
            if let Some(i) = self.selected.or(self.editing) {
                if let Some(a) = self.annots.get(i) {
                    let b = a.bounds();
                    let dash = gfx::stroke_style(D2D1_CAP_STYLE_FLAT, D2D1_LINE_JOIN_MITER, D2D1_DASH_STYLE_DASH);
                    rt.DrawRectangle(&b, p.b(t.accent), 1.25 / self.zoom, &dash);
                }
            }
            // Text caret.
            if let Some(i) = self.editing {
                if let Some(a @ Annot { shape: Shape::Text { at, text }, color, .. }) = self.annots.get(i) {
                    let (cx, cy, ch) = annot::caret_pos(text, a.ts());
                    p.line(at.0 + cx + 1.0, at.1 + cy, at.0 + cx + 1.0, at.1 + cy + ch, theme::rgb(*color), 2.0 / self.zoom);
                }
            }
            rt.PopAxisAlignedClip();
            // Crop preview: dim everything outside the new rectangle.
            if let Some(Drag::Crop(a, b)) = &self.drag {
                let r = rf(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs());
                let dim = rgba(0x000000, 0.5);
                p.fill(rf(crop_f.left, crop_f.top, crop_f.right - crop_f.left, r.top - crop_f.top), dim);
                p.fill(rf(crop_f.left, r.bottom, crop_f.right - crop_f.left, crop_f.bottom - r.bottom), dim);
                p.fill(rf(crop_f.left, r.top, r.left - crop_f.left, r.bottom - r.top), dim);
                p.fill(rf(r.right, r.top, crop_f.right - r.right, r.bottom - r.top), dim);
                p.stroke(r, theme::rgb(0xFFFFFF), 1.5 / self.zoom);
            }
            rt.SetTransform(&gfx::identity());
            rt.PopAxisAlignedClip();

            // Status pill.
            let mut status = format!("{} × {}   {}%", self.crop.w, self.crop.h, (self.zoom * 100.0).round());
            if self.out_scale != 100 {
                let f = self.out_scale as f32 / 100.0;
                status = format!(
                    "{} × {} → {} × {}   {}%",
                    self.crop.w,
                    self.crop.h,
                    (self.crop.w as f32 * f).round(),
                    (self.crop.h as f32 * f).round(),
                    (self.zoom * 100.0).round()
                );
            }
            let (tw, _) = gfx::measure(&status, 12.0 * s, 400);
            let sr = rf(canvas.right - tw - 28.0 * s, canvas.bottom - 34.0 * s, tw + 18.0 * s, 26.0 * s);
            p.panel(sr, 13.0 * s, t.surface, t.surface_border, 0.0);
            p.text(&status, sr, 12.0 * s, 400, t.text_dim, Align::Center);

            self.draw_toolbar(&p, &t, hwnd);
            self.draw_flyout(&p, &t, hwnd);
            self.draw_tooltip(&p, &t, hwnd);

            if rt.EndDraw(None, None).is_err() {
                // Device lost: everything tied to the old target is rebuilt on the next paint.
                self.rt = None;
                self.base_bmp = None;
                self.checker = None;
                cache.clear();
                win::invalidate(hwnd);
            }
        }
        self.cache = cache;
    }

    fn draw_toolbar(&self, p: &Painter, t: &Theme, hwnd: HWND) {
        let s = self.s(hwnd);
        let items = self.items(hwnd);
        for (it, r) in &items {
            let r = *r;
            let cx = (r.left + r.right) / 2.0;
            let cy = (r.top + r.bottom) / 2.0;
            let active = matches!(it, Item::Tool(tt) if *tt == self.tool)
                || (*it == Item::Style && self.flyout == Flyout::Style)
                || (*it == Item::Resize && (self.flyout == Flyout::Resize || self.out_scale != 100));
            let disabled = (*it == Item::Undo && self.undo.is_empty()) || (*it == Item::Redo && self.redo.is_empty());
            if *it == Item::Copy {
                let fill = if self.hover == Some(Item::Copy) { theme::with_alpha(t.accent, 0.9) } else { t.accent };
                p.round(r, 4.0 * s, fill);
                icons::draw(p, Icon::Copy, r.left + 20.0 * s, cy, 16.0 * s, t.on_accent);
                p.text("Copy", rf(r.left + 32.0 * s, r.top, r.right - r.left - 38.0 * s, r.bottom - r.top), 14.0 * s, 600, t.on_accent, Align::Center);
                continue;
            }
            if active {
                p.round(r, 4.0 * s, t.selected);
            } else if self.hover == Some(*it) && !disabled {
                p.round(r, 4.0 * s, t.hover);
            }
            let col = if disabled { theme::with_alpha(t.text, 0.3) } else if matches!(it, Item::Tool(tt) if *tt == self.tool) { t.accent } else { t.text };
            match it {
                Item::Tool(tt) => icons::draw(p, tool_icon(*tt), cx, cy, 16.0 * s, col),
                Item::Style => {
                    // Current colour dot plus a thickness bar.
                    let dx = r.left + 16.0 * s;
                    p.ellipse(dx, cy, 8.0 * s, 8.0 * s, theme::rgb(self.color));
                    p.ellipse_stroke(dx, cy, 8.0 * s, 8.0 * s, t.surface_border, 1.0);
                    let bw = [2.0, 3.0, 4.5, 6.5][self.weight.min(3)] * s;
                    p.round(rf(r.left + 30.0 * s, cy - bw / 2.0, 14.0 * s, bw), bw / 2.0, t.text);
                }
                Item::Resize => icons::draw(p, Icon::Resize, cx, cy, 16.0 * s, col),
                Item::Undo => icons::draw(p, Icon::Undo, cx, cy, 16.0 * s, col),
                Item::Redo => icons::draw(p, Icon::Redo, cx, cy, 16.0 * s, col),
                Item::Ocr => icons::draw(p, Icon::Ocr, cx, cy, 16.0 * s, col),
                Item::Pin => icons::draw(p, Icon::Pin, cx, cy, 16.0 * s, col),
                Item::Save => icons::draw(p, Icon::Save, cx, cy, 16.0 * s, col),
                Item::Copy => {}
            }
            if matches!(it, Item::Tool(tt) if *tt == self.tool) {
                let w = 14.0 * s;
                p.round(rf(cx - w / 2.0, r.bottom - 3.0 * s, w, 3.0 * s), 1.5 * s, t.accent);
            }
        }
        if let Some((_, r)) = self.kfocus.and_then(|i| items.get(i)) {
            p.round_stroke(gfx::inset(*r, -2.0 * s), 6.0 * s, t.text, 2.0 * s);
        }
        // Dividers between groups.
        let div = |x: f32| p.line(x, 14.0 * s, x, self.bar_h(hwnd) - 14.0 * s, t.divider, 1.0);
        let style = self.item_rect(hwnd, Item::Style);
        div(style.left - 6.0 * s);
        let undo = self.item_rect(hwnd, Item::Undo);
        div(undo.left - 6.0 * s);
    }

    fn draw_flyout(&self, p: &Painter, t: &Theme, hwnd: HWND) {
        if self.flyout == Flyout::None {
            return;
        }
        let s = self.s(hwnd);
        let f = self.flyout_rect(hwnd);
        p.panel(f, 8.0 * s, t.surface, t.surface_border, 12.0 * s);
        let (mx, my) = (self.mouse.0 as f32, self.mouse.1 as f32);
        for (kind, i, r) in self.flyout_items(hwnd) {
            let hover = gfx::rect_contains(&r, mx, my);
            let cx = (r.left + r.right) / 2.0;
            let cy = (r.top + r.bottom) / 2.0;
            match kind {
                0 => {
                    let c = PALETTE[i];
                    let selected = c == self.color;
                    if selected {
                        p.ellipse_stroke(cx, cy, 13.0 * s, 13.0 * s, t.text, 2.0 * s);
                    } else if hover {
                        p.ellipse_stroke(cx, cy, 13.0 * s, 13.0 * s, t.text_dim, 1.0 * s);
                    }
                    p.ellipse(cx, cy, 10.0 * s, 10.0 * s, theme::rgb(c));
                    p.ellipse_stroke(cx, cy, 10.0 * s, 10.0 * s, t.surface_border, 1.0);
                }
                1 => {
                    if i == self.weight {
                        p.round(r, 4.0 * s, t.selected);
                    } else if hover {
                        p.round(r, 4.0 * s, t.hover);
                    }
                    let d = [3.0, 5.5, 9.0, 14.0][i.min(3)] * s;
                    p.ellipse(cx, cy, d / 2.0, d / 2.0, t.text);
                }
                3 => {
                    if i == self.style as usize {
                        p.round(r, 4.0 * s, t.selected);
                    } else if hover {
                        p.round(r, 4.0 * s, t.hover);
                    }
                    if let Some(names) = self.style_names() {
                        p.text(names[i], r, 12.5 * s, if i == self.style as usize { 600 } else { 400 }, t.text, Align::Center);
                    }
                }
                _ => {
                    let pct = RESIZE_STEPS[i];
                    if hover {
                        p.round(r, 4.0 * s, t.hover);
                    }
                    if pct == self.out_scale {
                        icons::draw(p, Icon::Check, r.left + 16.0 * s, cy, 14.0 * s, t.accent);
                    }
                    let fw = (self.crop.w as f32 * pct as f32 / 100.0).round();
                    let fh = (self.crop.h as f32 * pct as f32 / 100.0).round();
                    p.text(&format!("{pct}%"), rf(r.left + 32.0 * s, r.top, 50.0 * s, r.bottom - r.top), 13.0 * s, 400, t.text, Align::Left);
                    p.text(&format!("{fw} × {fh}"), rf(r.left + 70.0 * s, r.top, r.right - r.left - 80.0 * s, r.bottom - r.top), 12.0 * s, 400, t.text_dim, Align::Right);
                }
            }
        }
        if self.flyout == Flyout::Style {
            let y = f.top + 50.0 * s;
            p.line(f.left + 8.0 * s, y, f.right - 8.0 * s, y, t.divider, 1.0);
            p.text("Size", rf(f.left + 190.0 * s, f.top + 56.0 * s, 80.0 * s, 40.0 * s), 12.0 * s, 400, t.text_dim, Align::Left);
            if self.style_names().is_some() {
                let y = f.top + 102.0 * s;
                p.line(f.left + 8.0 * s, y, f.right - 8.0 * s, y, t.divider, 1.0);
            }
        }
    }

    fn draw_tooltip(&self, p: &Painter, t: &Theme, hwnd: HWND) {
        let Some(it) = self.hover else { return };
        if self.flyout != Flyout::None || self.drag.is_some() {
            return;
        }
        let tip = match it {
            Item::Tool(tt) => tool_tip(tt),
            Item::Style => "Colour, size and style",
            Item::Resize => "Resize output",
            Item::Undo => "Undo  (Ctrl+Z)",
            Item::Redo => "Redo  (Ctrl+Y)",
            Item::Ocr => "Copy text: drag over it, or click for everything  (Ctrl+T)",
            Item::Pin => "Pin on top of other windows  (Ctrl+P)",
            Item::Save => "Save  (Ctrl+S)  ·  Shift-click: Save as  ·  Ctrl+Shift+C: copy file path",
            Item::Copy => "Copy  (Ctrl+C or Enter)",
        };
        let s = self.s(hwnd);
        let r = self.item_rect(hwnd, it);
        let (tw, _) = gfx::measure(tip, 12.0 * s, 400);
        let w = tw + 18.0 * s;
        let h = 28.0 * s;
        let (cw, _) = win::client_size(hwnd);
        let x = ((r.left + r.right) / 2.0 - w / 2.0).clamp(4.0, cw as f32 - w - 4.0);
        let y = r.bottom + 8.0 * s;
        p.panel(rf(x, y, w, h), 6.0 * s, t.surface, t.surface_border, 6.0 * s);
        p.text(tip, rf(x, y, w, h), 12.0 * s, 400, t.text, Align::Center);
    }

    // ---- input ------------------------------------------------------------------------------

    fn constrain(&self, a: (f32, f32), b: (f32, f32), square: bool) -> (f32, f32) {
        if !win::shift() {
            return b;
        }
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        if square {
            let d = dx.abs().max(dy.abs());
            return (a.0 + d * dx.signum(), a.1 + d * dy.signum());
        }
        // Snap lines to 45° steps.
        let ang = dy.atan2(dx);
        let step = std::f32::consts::FRAC_PI_4;
        let snapped = (ang / step).round() * step;
        let len = (dx * dx + dy * dy).sqrt();
        (a.0 + len * snapped.cos(), a.1 + len * snapped.sin())
    }

    fn on_down(&mut self, hwnd: HWND, x: i32, y: i32, dbl: bool) {
        self.mouse = (x, y);
        // Flyout clicks.
        if self.flyout != Flyout::None {
            let f = self.flyout_rect(hwnd);
            if gfx::rect_contains(&f, x as f32, y as f32) {
                for (kind, i, r) in self.flyout_items(hwnd) {
                    if gfx::rect_contains(&r, x as f32, y as f32) {
                        match kind {
                            0 => {
                                self.color = PALETTE[i];
                                self.apply_style();
                            }
                            1 => {
                                self.weight = i;
                                self.apply_style();
                            }
                            3 => {
                                self.style = i as u8;
                                self.apply_style();
                            }
                            _ => {
                                self.out_scale = RESIZE_STEPS[i];
                                self.flyout = Flyout::None;
                            }
                        }
                    }
                }
                win::invalidate(hwnd);
                return;
            }
            let prev = self.flyout;
            let opener = self.item_at(hwnd, x, y);
            self.flyout = Flyout::None;
            win::invalidate(hwnd);
            // Clicking the button that opened the flyout just closes it.
            let same = matches!((prev, opener), (Flyout::Style, Some(Item::Style)) | (Flyout::Resize, Some(Item::Resize)));
            if same || !matches!(opener, Some(Item::Style) | Some(Item::Resize)) {
                return;
            }
        }
        if let Some(it) = self.item_at(hwnd, x, y) {
            self.press(hwnd, it);
            return;
        }
        let c = self.canvas(hwnd);
        if !gfx::rect_contains(&c, x as f32, y as f32) {
            return;
        }
        unsafe {
            SetCapture(hwnd);
        }
        if self.space {
            self.drag = Some(Drag::Pan { last: (x, y) });
            return;
        }
        let p = self.to_image(x as f32, y as f32);
        let hit = self.annots.iter().rposition(|a| a.hit(p.0, p.1));
        match self.tool {
            Tool::Select => {
                self.commit_text();
                self.selected = hit;
                if let Some(i) = hit {
                    if dbl && matches!(self.annots[i].shape, Shape::Text { .. }) {
                        self.begin_edit(i, false);
                        self.selected = None;
                        self.color = self.annots[i].color;
                        self.weight = self.annots[i].weight;
                    } else {
                        self.drag = Some(Drag::Move { idx: i, last: p, moved: false });
                    }
                }
            }
            Tool::Text => {
                let text_hit = hit.filter(|&i| matches!(self.annots[i].shape, Shape::Text { .. }));
                if let Some(i) = text_hit {
                    if self.editing != Some(i) {
                        self.commit_text();
                        self.begin_edit(i, false);
                    }
                } else {
                    self.commit_text();
                    self.push_undo();
                    let size = annot::text_size(self.weight) * self.k;
                    self.annots.push(Annot { shape: Shape::Text { at: (p.0, p.1 - size * 0.65), text: String::new() }, color: self.color, weight: self.weight, k: self.k, style: self.style });
                    self.begin_edit(self.annots.len() - 1, true);
                }
            }
            Tool::Step => {
                self.push_undo();
                let n = self.next_step();
                self.annots.push(Annot { shape: Shape::Step { at: p, n }, color: self.color, weight: self.weight, k: self.k, style: self.style });
            }
            Tool::Crop => {
                let p = clamp_to(p, self.crop);
                self.drag = Some(Drag::Crop(p, p));
            }
            Tool::Blur => self.drag = Some(Drag::BlurRect(p, p)),
            Tool::Ocr => self.drag = Some(Drag::OcrRect(p, p)),
            t => {
                let shape = match t {
                    Tool::Arrow => Shape::Arrow(p, p),
                    Tool::Line => Shape::Line(p, p),
                    Tool::Rect => Shape::Rect(p, p),
                    Tool::Ellipse => Shape::Ellipse(p, p),
                    Tool::Pen => Shape::Pen(vec![p]),
                    Tool::Spotlight => Shape::Spotlight(p, p),
                    Tool::Magnify => Shape::Magnify { at: p, r: 0.0, src: Rc::new(Image::new(0, 0)) },
                    _ => Shape::Highlighter(vec![p]),
                };
                self.drag = Some(Drag::Create(Annot { shape, color: self.color, weight: self.weight, k: self.k, style: self.style }));
            }
        }
        win::invalidate(hwnd);
    }

    fn on_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        self.mouse = (x, y);
        let new_hover = if self.drag.is_none() { self.item_at(hwnd, x, y) } else { None };
        if new_hover != self.hover {
            self.hover = new_hover;
            win::invalidate(hwnd);
        }
        if self.flyout != Flyout::None {
            win::invalidate(hwnd);
        }
        let p = self.to_image(x as f32, y as f32);
        let mut drag = self.drag.take();
        match &mut drag {
            None => return,
            Some(Drag::Pan { last }) => {
                self.offset.0 += (x - last.0) as f32;
                self.offset.1 += (y - last.1) as f32;
                self.fit = false;
                *last = (x, y);
            }
            Some(Drag::Create(a)) => match &mut a.shape {
                Shape::Arrow(s, e) | Shape::Line(s, e) => *e = self.constrain(*s, p, false),
                Shape::Rect(s, e) | Shape::Ellipse(s, e) | Shape::Spotlight(s, e) => *e = self.constrain(*s, p, true),
                Shape::Magnify { at, r, src } => {
                    *r = ((p.0 - at.0).powi(2) + (p.1 - at.1).powi(2)).sqrt();
                    *src = self.magnify_src(*at, *r);
                }
                Shape::Pen(pts) | Shape::Highlighter(pts) => {
                    let last = *pts.last().unwrap();
                    if (last.0 - p.0).abs() + (last.1 - p.1).abs() >= 1.5 / self.zoom.max(0.25) {
                        if win::shift() && matches!(a.shape, Shape::Highlighter(_)) {
                            // Shift draws a straight highlighter stroke.
                            if let Shape::Highlighter(pts) = &mut a.shape {
                                let first = pts[0];
                                *pts = vec![first, (p.0, first.1)];
                            }
                        } else if let Shape::Pen(pts) | Shape::Highlighter(pts) = &mut a.shape {
                            pts.push(p);
                        }
                    }
                }
                _ => {}
            },
            // A new crop can only shrink the visible image.
            Some(Drag::Crop(_, e)) => *e = clamp_to(p, self.crop),
            Some(Drag::BlurRect(_, e)) | Some(Drag::OcrRect(_, e)) => *e = clamp_to(p, self.base.bounds()),
            Some(Drag::Move { idx, last, moved }) => {
                if !*moved {
                    self.push_undo();
                    *moved = true;
                }
                if let Some(a) = self.annots.get_mut(*idx) {
                    a.translate(p.0 - last.0, p.1 - last.1);
                }
                *last = p;
            }
        }
        self.drag = drag;
        win::invalidate(hwnd);
    }

    fn on_up(&mut self, hwnd: HWND) {
        unsafe {
            let _ = ReleaseCapture();
        }
        match self.drag.take() {
            Some(Drag::Create(a)) => {
                if !a.is_degenerate() {
                    self.push_undo();
                    self.annots.push(a);
                }
            }
            Some(Drag::BlurRect(a, b)) => {
                let r = Rect::from_points(a.0.round() as i32, a.1.round() as i32, b.0.round() as i32, b.1.round() as i32);
                if let Some((r, patch)) = self.blur_patch(r) {
                    self.push_undo();
                    self.annots.push(Annot { shape: Shape::Blur { r, patch }, color: 0, weight: 0, k: self.k, style: self.style });
                }
            }
            Some(Drag::OcrRect(a, b)) => {
                let r = Rect::from_points(a.0.round() as i32, a.1.round() as i32, b.0.round() as i32, b.1.round() as i32);
                if r.w < 4 || r.h < 4 {
                    self.ocr();
                } else {
                    self.ocr_area(r);
                }
                self.tool = self.prev_tool;
            }
            Some(Drag::Crop(a, b)) => {
                let r = Rect::from_points(a.0.round() as i32, a.1.round() as i32, b.0.round() as i32, b.1.round() as i32)
                    .intersect(&self.crop);
                if r.w >= 4 && r.h >= 4 {
                    self.push_undo();
                    self.crop = r;
                    self.fit = true;
                    self.refit(hwnd);
                }
            }
            Some(Drag::Move { idx, moved: true, .. }) => {
                // A moved blur re-pixelates whatever is under its new position.
                let blur_rect = match &self.annots.get(idx).map(|a| &a.shape) {
                    Some(Shape::Blur { r, .. }) => Some(*r),
                    _ => None,
                };
                if let Some(r) = blur_rect {
                    if let Some((r, patch)) = self.blur_patch(r) {
                        self.annots[idx].shape = Shape::Blur { r, patch };
                    }
                }
                // A moved magnifier shows what is under its new position.
                if let Some(Shape::Magnify { at, r, .. }) = self.annots.get(idx).map(|a| a.shape.clone()) {
                    let src = self.magnify_src(at, r);
                    self.annots[idx].shape = Shape::Magnify { at, r, src };
                }
            }
            _ => {}
        }
        win::invalidate(hwnd);
    }

    fn cursor(&self, hwnd: HWND) -> windows::core::PCWSTR {
        let (x, y) = self.mouse;
        if matches!(self.drag, Some(Drag::Pan { .. })) || self.space {
            return IDC_SIZEALL;
        }
        if !gfx::rect_contains(&self.canvas(hwnd), x as f32, y as f32) || self.item_at(hwnd, x, y).is_some() {
            return IDC_ARROW;
        }
        if self.flyout != Flyout::None && gfx::rect_contains(&self.flyout_rect(hwnd), x as f32, y as f32) {
            return IDC_ARROW;
        }
        match self.tool {
            Tool::Select => {
                let p = self.to_image(x as f32, y as f32);
                if self.annots.iter().any(|a| a.hit(p.0, p.1)) {
                    IDC_SIZEALL
                } else {
                    IDC_ARROW
                }
            }
            Tool::Text | Tool::Ocr => IDC_IBEAM,
            _ => IDC_CROSS,
        }
    }

    fn on_key(&mut self, hwnd: HWND, vk: VIRTUAL_KEY) -> bool {
        let ctrl = win::ctrl();
        let shift = win::shift();
        if self.editing.is_some() {
            match vk {
                VK_ESCAPE => {
                    self.commit_text();
                    win::invalidate(hwnd);
                    return true;
                }
                _ if ctrl && vk.0 == b'C' as u16 => {}
                _ if !ctrl => return false, // typed characters arrive as WM_CHAR
                _ => {}
            }
        }
        if ctrl {
            match vk.0 as u8 {
                b'C' if shift => self.copy_path(hwnd),
                b'C' => self.copy(hwnd),
                b'S' => self.save(hwnd, shift),
                b'Z' if shift => self.redo(hwnd),
                b'Z' => self.undo(hwnd),
                b'Y' => self.redo(hwnd),
                b'P' => self.pin(),
                b'T' => self.ocr(),
                b'N' => crate::start_capture(),
                b'0' => {
                    self.fit = true;
                    self.refit(hwnd);
                }
                b'1' => {
                    let c = self.canvas(hwnd);
                    self.set_zoom(hwnd, 1.0, ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0));
                }
                _ => {
                    if vk == VK_OEM_PLUS || vk == VK_ADD || vk == VK_OEM_MINUS || vk == VK_SUBTRACT {
                        let c = self.canvas(hwnd);
                        let f = if vk == VK_OEM_PLUS || vk == VK_ADD { 1.25 } else { 0.8 };
                        self.set_zoom(hwnd, self.zoom * f, ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0));
                    } else {
                        return false;
                    }
                }
            }
            win::invalidate(hwnd);
            return true;
        }
        match vk {
            VK_TAB => {
                // Keyboard access to the toolbar.
                let n = self.items(hwnd).len();
                self.kfocus = Some(match (self.kfocus, shift) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                });
            }
            VK_RETURN | VK_SPACE if self.kfocus.is_some() => {
                if let Some((it, _)) = self.items(hwnd).get(self.kfocus.unwrap()).copied() {
                    self.press(hwnd, it);
                }
            }
            VK_RETURN => self.copy(hwnd),
            VK_ESCAPE if self.kfocus.is_some() => self.kfocus = None,
            VK_ESCAPE => {
                if self.flyout != Flyout::None {
                    self.flyout = Flyout::None;
                } else if self.drag.is_some() {
                    self.drag = None;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                } else if self.selected.is_some() {
                    self.selected = None;
                } else {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return true;
                }
            }
            VK_DELETE | VK_BACK => {
                if let Some(i) = self.selected.take() {
                    if i < self.annots.len() {
                        self.push_undo();
                        self.annots.remove(i);
                    }
                }
            }
            VK_SPACE => self.space = true,
            VK_OEM_4 => {
                self.weight = self.weight.saturating_sub(1);
                self.apply_style();
            }
            VK_OEM_6 => {
                self.weight = (self.weight + 1).min(annot::SIZES - 1);
                self.apply_style();
            }
            _ => {
                let ch = vk.0 as u8;
                let tool = match ch {
                    b'V' => Some(Tool::Select),
                    b'A' => Some(Tool::Arrow),
                    b'L' => Some(Tool::Line),
                    b'R' => Some(Tool::Rect),
                    b'E' => Some(Tool::Ellipse),
                    b'P' => Some(Tool::Pen),
                    b'H' => Some(Tool::Highlighter),
                    b'T' => Some(Tool::Text),
                    b'N' => Some(Tool::Step),
                    b'B' => Some(Tool::Blur),
                    b'C' => Some(Tool::Crop),
                    b'S' => Some(Tool::Spotlight),
                    b'M' => Some(Tool::Magnify),
                    _ => None,
                };
                if let Some(t) = tool {
                    self.set_tool(hwnd, t);
                } else if (b'1'..=b'8').contains(&ch) {
                    self.color = PALETTE[(ch - b'1') as usize];
                    self.apply_style();
                } else {
                    return false;
                }
            }
        }
        win::invalidate(hwnd);
        true
    }

    fn on_char(&mut self, hwnd: HWND, ch: u32) {
        if self.edit_text().is_none() {
            return;
        }
        // Characters outside the BMP arrive as two UTF-16 halves.
        let c = match ch {
            0xD800..=0xDBFF => {
                self.surrogate = Some(ch as u16);
                return;
            }
            0xDC00..=0xDFFF => self.surrogate.take().and_then(|hi| char::decode_utf16([hi, ch as u16]).next()?.ok()),
            _ => {
                self.surrogate = None;
                char::from_u32(ch)
            }
        };
        // None = backspace.
        let insert = match c {
            Some('\u{8}') => None,
            Some('\r') if !win::shift() => {
                self.commit_text();
                win::invalidate(hwnd);
                return;
            }
            Some('\r') => Some('\n'),
            Some(c) if !c.is_control() => Some(c),
            _ => return,
        };
        if insert.is_none() && self.edit_text().is_some_and(|t| t.is_empty()) {
            return;
        }
        self.text_changing();
        if let Some(text) = self.edit_text() {
            match insert {
                Some(c) => text.push(c),
                None => {
                    text.pop();
                }
            }
        }
        win::invalidate(hwnd);
    }
}

fn clamp_to(p: (f32, f32), r: Rect) -> (f32, f32) {
    (p.0.clamp(r.x as f32, r.right() as f32), p.1.clamp(r.y as f32, r.bottom() as f32))
}

impl Handler for Editor {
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
                WM_ERASEBKGND => Some(LRESULT(1)),
                WM_SIZE => {
                    let (w, h) = win::client_size(hwnd);
                    if let Some(rt) = &self.rt {
                        let _ = rt.Resize(&D2D_SIZE_U { width: w.max(1) as u32, height: h.max(1) as u32 });
                    }
                    self.refit(hwnd);
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_DPICHANGED => {
                    let r = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                    self.refit(hwnd);
                    Some(LRESULT(0))
                }
                WM_GETMINMAXINFO => {
                    let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                    let s = self.s(hwnd);
                    mmi.ptMinTrackSize.x = (900.0 * s) as i32;
                    mmi.ptMinTrackSize.y = (300.0 * s) as i32;
                    Some(LRESULT(0))
                }
                WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                    win::set_cursor(self.cursor(hwnd));
                    Some(LRESULT(1))
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                    let (x, y) = util::lparam_point(lp);
                    self.on_down(hwnd, x, y, msg == WM_LBUTTONDBLCLK);
                    Some(LRESULT(0))
                }
                WM_MBUTTONDOWN => {
                    SetCapture(hwnd);
                    self.drag = Some(Drag::Pan { last: util::lparam_point(lp) });
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut tme);
                    let (x, y) = util::lparam_point(lp);
                    self.on_move(hwnd, x, y);
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP | WM_MBUTTONUP => {
                    self.on_up(hwnd);
                    Some(LRESULT(0))
                }
                WM_MOUSELEAVE => {
                    self.hover = None;
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
                    let mut pt = windows::Win32::Foundation::POINT { x: util::lparam_point(lp).0, y: util::lparam_point(lp).1 };
                    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                    if win::ctrl() {
                        self.set_zoom(hwnd, self.zoom * 1.15f32.powf(delta), (pt.x as f32, pt.y as f32));
                    } else {
                        let step = 60.0 * self.s(hwnd) * delta;
                        if win::shift() {
                            self.offset.0 += step;
                        } else {
                            self.offset.1 += step;
                        }
                        self.fit = false;
                    }
                    win::invalidate(hwnd);
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    if self.on_key(hwnd, VIRTUAL_KEY(wp.0 as u16)) {
                        Some(LRESULT(0))
                    } else {
                        None
                    }
                }
                WM_KEYUP => {
                    if VIRTUAL_KEY(wp.0 as u16) == VK_SPACE {
                        self.space = false;
                    }
                    None
                }
                WM_CHAR => {
                    self.on_char(hwnd, wp.0 as u32);
                    Some(LRESULT(0))
                }
                WM_SETTINGCHANGE | WM_THEMECHANGED => {
                    theme::invalidate();
                    theme::style_window(hwnd, &theme::current());
                    win::invalidate(hwnd);
                    None
                }
                WM_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                    Some(LRESULT(0))
                }
                _ => None,
            }
        }
    }
}

/// Opens an editor for `img`. `src` is where it came from on screen, for placing the window.
pub fn open(img: Image, src: Option<Rect>) {
    let mons = capture::monitors();
    let anchor = src.map(|r| (r.x + r.w / 2, r.y + r.h / 2)).unwrap_or_else(|| {
        let c = util::cursor_pos();
        (c.x, c.y)
    });
    let mon = capture::monitor_at(&mons, anchor.0, anchor.1);
    let s = mon.scale();
    let work = mon.work;
    let margin = 28.0 * s;
    let cw = ((img.w as f32 + 2.0 * margin) as i32).max((940.0 * s) as i32).min((work.w as f32 * 0.9) as i32);
    let ch = ((img.h as f32 + 2.0 * margin + 48.0 * s) as i32).max((420.0 * s) as i32).min((work.h as f32 * 0.9) as i32);
    let style = WS_OVERLAPPEDWINDOW;
    let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), mon.dpi);
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let x = work.x + (work.w - w) / 2;
    let y = work.y + (work.h - h) / 2;
    let full = img.bounds();
    let ed = Editor {
        transparent: img.has_transparency(),
        base: Rc::new(img),
        annots: vec![],
        crop: full,
        undo: vec![],
        redo: vec![],
        tool: Tool::Arrow,
        color: PALETTE[0],
        weight: 1,
        style: 0,
        out_scale: 100,
        zoom: 1.0,
        fit: true,
        offset: (0.0, 0.0),
        rt: None,
        base_bmp: None,
        checker: None,
        cache: BitmapCache::default(),
        drag: None,
        selected: None,
        editing: None,
        edit_new: false,
        edit_undo: false,
        surrogate: None,
        flyout: Flyout::None,
        hover: None,
        mouse: (0, 0),
        space: false,
        src,
        k: mon.scale(),
        kfocus: None,
        prev_tool: Tool::Arrow,
    };
    let hwnd = win::create("SnipEditor", WINDOW_EX_STYLE(0), style, "Snip", x, y, w, h, None, ed);
    theme::style_window(hwnd, &theme::current());
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        win::force_foreground(hwnd);
    }
}
