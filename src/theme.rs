//! Windows 11 (Fluent) colours, following the system light/dark mode and accent colour.

use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::UI::ViewManagement::{UIColorType, UISettings};

use crate::settings::{self, ThemePref};
use crate::util;

pub fn rgb(c: u32) -> D2D1_COLOR_F {
    rgba(c, 1.0)
}

pub fn rgba(c: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c >> 16) & 0xFF) as f32 / 255.0,
        g: ((c >> 8) & 0xFF) as f32 / 255.0,
        b: (c & 0xFF) as f32 / 255.0,
        a,
    }
}

pub fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a, ..c }
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    /// Window background (the area around the image in the editor).
    pub backdrop: D2D1_COLOR_F,
    /// Toolbars and flyouts.
    pub surface: D2D1_COLOR_F,
    pub surface_border: D2D1_COLOR_F,
    pub hover: D2D1_COLOR_F,
    pub selected: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub text_dim: D2D1_COLOR_F,
    pub divider: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    /// Text drawn on top of the accent colour.
    pub on_accent: D2D1_COLOR_F,
    /// 0xRRGGBB versions for DWM calls (title bar colours).
    pub backdrop_rgb: u32,
    pub text_rgb: u32,
}

pub fn system_is_dark() -> bool {
    util::reg_get_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    )
    .map(|v| v == 0)
    .unwrap_or(true)
}

fn accent(dark: bool) -> u32 {
    let kind = if dark { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 };
    UISettings::new()
        .and_then(|s| s.GetColorValue(kind))
        .map(|c| ((c.R as u32) << 16) | ((c.G as u32) << 8) | c.B as u32)
        .unwrap_or(if dark { 0x60CDFF } else { 0x005FB8 })
}

thread_local! {
    static CACHE: std::cell::Cell<Option<Theme>> = const { std::cell::Cell::new(None) };
}

/// The current theme. Cached, because painting asks for it on every frame.
pub fn current() -> Theme {
    if let Some(t) = CACHE.with(|c| c.get()) {
        return t;
    }
    let t = compute();
    CACHE.with(|c| c.set(Some(t)));
    t
}

/// Forget the cached theme (after a Windows theme or accent colour change, or a settings reload).
pub fn invalidate() {
    CACHE.with(|c| c.set(None));
}

fn compute() -> Theme {
    let dark = match settings::get().theme {
        ThemePref::Dark => true,
        ThemePref::Light => false,
        ThemePref::System => system_is_dark(),
    };
    let acc = accent(dark);
    if dark {
        Theme {
            dark,
            backdrop: rgb(0x1C1C1C),
            surface: rgb(0x2B2B2B),
            surface_border: rgba(0xFFFFFF, 0.09),
            hover: rgba(0xFFFFFF, 0.065),
            selected: rgba(0xFFFFFF, 0.10),
            text: rgb(0xFFFFFF),
            text_dim: rgba(0xFFFFFF, 0.62),
            divider: rgba(0xFFFFFF, 0.08),
            accent: rgb(acc),
            on_accent: rgb(0x000000),
            backdrop_rgb: 0x202020,
            text_rgb: 0xFFFFFF,
        }
    } else {
        Theme {
            dark,
            backdrop: rgb(0xEBEBEB),
            surface: rgb(0xF9F9F9),
            surface_border: rgba(0x000000, 0.08),
            hover: rgba(0x000000, 0.045),
            selected: rgba(0x000000, 0.07),
            text: rgb(0x1B1B1B),
            text_dim: rgba(0x000000, 0.6),
            divider: rgba(0x000000, 0.08),
            accent: rgb(acc),
            on_accent: rgb(0xFFFFFF),
            backdrop_rgb: 0xF3F3F3,
            text_rgb: 0x1B1B1B,
        }
    }
}

/// Applies Windows 11 window chrome: dark/light title bar, rounded corners and a title bar colour
/// that blends into our toolbar.
pub fn style_window(hwnd: windows::Win32::Foundation::HWND, t: &Theme) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    // DWM wants COLORREF (0x00BBGGRR).
    let cref = |c: u32| ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF);
    unsafe {
        let dark: i32 = t.dark as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
        let cap = cref(t.backdrop_rgb);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &cap as *const _ as _, 4);
        let txt = cref(t.text_rgb);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &txt as *const _ as _, 4);
        let border: u32 = 0xFFFFFFFF; // DWMWA_COLOR_DEFAULT
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as _, 4);
    }
}

/// Rounded corners and the system shadow for borderless popups (toolbar flyouts, toasts, pins).
pub fn style_popup(hwnd: windows::Win32::Foundation::HWND, small: bool) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
    };
    unsafe {
        let corner = if small { DWMWCP_ROUNDSMALL } else { DWMWCP_ROUND };
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as _, 4);
    }
}
