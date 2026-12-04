//! Settings kept in `settings.ini` next to the exe, so the app stays portable.

use std::path::PathBuf;
use std::sync::{LazyLock, OnceLock, RwLock};

use crate::util;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AfterCapture {
    /// Open the editor (the image is also on the clipboard right away if `copy_on_capture`).
    Editor,
    /// Copy to the clipboard and show a small notice, without opening the editor.
    Clipboard,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ThemePref {
    System,
    Dark,
    Light,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub hk_region: String,
    pub hk_screen: String,
    pub hk_window: String,
    pub hk_ocr: String,
    pub hk_color: String,
    pub hk_scroll: String,
    pub hk_record: String,
    pub after_capture: AfterCapture,
    pub copy_on_capture: bool,
    pub close_editor_on_copy: bool,
    pub save_dir: PathBuf,
    pub format: String,
    pub jpg_quality: u8,
    pub history: bool,
    pub history_max: usize,
    pub theme: ThemePref,
    pub magnifier: bool,
    pub video_dir: PathBuf,
    pub video_fps: u32,
    pub edit_after_record: bool,
    /// Keep the selection adjustable after letting go (Shift does the opposite).
    pub adjust_selection: bool,
    pub click_highlights: bool,
    pub follow_window: bool,
    pub webcam: bool,
    /// Count down 3-2-1 before a recording starts.
    pub record_countdown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hk_region: "PrintScreen".into(),
            hk_screen: "Shift+PrintScreen".into(),
            hk_window: "Alt+PrintScreen".into(),
            hk_ocr: "Ctrl+PrintScreen".into(),
            hk_color: "Ctrl+Shift+PrintScreen".into(),
            hk_scroll: "Ctrl+Alt+PrintScreen".into(),
            hk_record: "Ctrl+Alt+R".into(),
            after_capture: AfterCapture::Editor,
            copy_on_capture: true,
            close_editor_on_copy: true,
            save_dir: util::default_save_dir(),
            format: "png".into(),
            jpg_quality: 92,
            history: true,
            history_max: 100,
            theme: ThemePref::System,
            magnifier: true,
            video_dir: util::default_video_dir(),
            video_fps: 30,
            edit_after_record: true,
            adjust_selection: false,
            click_highlights: true,
            follow_window: true,
            webcam: false,
            record_countdown: true,
        }
    }
}

// Shared by all threads: the recorder and other workers read settings too.
static CURRENT: LazyLock<RwLock<Settings>> = LazyLock::new(|| RwLock::new(Settings::default()));

pub fn get() -> Settings {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_current(s: Settings) {
    *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = s;
}

/// The ini path: beside the exe when that folder is writable, otherwise `%APPDATA%\Snip`.
/// Worked out once, since the log asks for it on every line.
pub fn path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let beside = util::exe_dir().join("settings.ini");
        if beside.exists() {
            return beside;
        }
        let probe = util::exe_dir().join(".snip-write-test");
        if std::fs::write(&probe, b"").is_ok() {
            let _ = std::fs::remove_file(&probe);
            return beside;
        }
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(util::exe_dir);
        let dir = base.join("Snip");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("settings.ini")
    })
    .clone()
}

/// Folder holding capture history, next to the settings file.
pub fn history_dir() -> PathBuf {
    path().parent().map(|p| p.join("history")).unwrap_or_else(|| PathBuf::from("history"))
}

fn parse_bool(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// Reads settings.ini text; unknown keys are ignored and missing ones keep their defaults.
fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match k.as_str() {
            "region" => s.hk_region = v.into(),
            "screen" => s.hk_screen = v.into(),
            "window" => s.hk_window = v.into(),
            "text" => s.hk_ocr = v.into(),
            "color_picker" => s.hk_color = v.into(),
            "scrolling" => s.hk_scroll = v.into(),
            "record" => s.hk_record = v.into(),
            "video_folder" => {
                if !v.is_empty() {
                    s.video_dir = PathBuf::from(v)
                }
            }
            "video_fps" => s.video_fps = v.parse().unwrap_or(30).clamp(10, 60),
            "edit_after_record" => s.edit_after_record = parse_bool(v),
            "after_capture" => {
                s.after_capture = if v.eq_ignore_ascii_case("clipboard") {
                    AfterCapture::Clipboard
                } else {
                    AfterCapture::Editor
                }
            }
            "copy_on_capture" => s.copy_on_capture = parse_bool(v),
            "close_editor_on_copy" => s.close_editor_on_copy = parse_bool(v),
            "save_folder" => {
                if !v.is_empty() {
                    s.save_dir = PathBuf::from(v)
                }
            }
            "format" => {
                let f = v.to_ascii_lowercase();
                s.format = if f == "jpg" || f == "jpeg" { "jpg".into() } else { "png".into() };
            }
            "jpg_quality" => s.jpg_quality = v.parse::<u32>().map_or(92, |q| q.clamp(10, 100) as u8),
            "history" => s.history = parse_bool(v),
            "history_max" => s.history_max = v.parse().unwrap_or(100),
            "theme" => {
                s.theme = match v.to_ascii_lowercase().as_str() {
                    "dark" => ThemePref::Dark,
                    "light" => ThemePref::Light,
                    _ => ThemePref::System,
                }
            }
            "magnifier" => s.magnifier = parse_bool(v),
            "adjust_selection" => s.adjust_selection = parse_bool(v),
            "click_highlights" => s.click_highlights = parse_bool(v),
            "follow_window" => s.follow_window = parse_bool(v),
            "webcam" => s.webcam = parse_bool(v),
            "record_countdown" => s.record_countdown = parse_bool(v),
            _ => {}
        }
    }
    s
}

pub fn load() {
    let p = path();
    let s = match std::fs::read(&p) {
        // Lossy, so a file saved in another encoding by a text editor is still read rather
        // than replaced with defaults.
        Ok(bytes) => parse(&String::from_utf8_lossy(&bytes)),
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let _ = std::fs::write(&p, render(&Settings::default()));
            } else {
                warn!("couldn't read {}: {e}", p.display());
            }
            Settings::default()
        }
    };
    set_current(s);
}

/// Writes the settings file and makes `s` current.
pub fn save(s: &Settings) {
    let p = path();
    if let Err(e) = std::fs::write(&p, render(s)) {
        warn!("couldn't save {}: {e}", p.display());
    }
    set_current(s.clone());
}

fn render(s: &Settings) -> String {
    let b = |v: bool| if v { "true" } else { "false" };
    format!(
        "; Snip settings. Easiest to change in Settings (tray menu); edits here apply after restarting Snip.\r\n\
; Hotkeys: combine Ctrl, Alt, Shift, Win with a key (A-Z, 0-9, F1-F24, PrintScreen, Insert, ...).\r\n\
; Leave a hotkey empty to turn it off.\r\n\
\r\n\
[hotkeys]\r\n\
region = {}\r\n\
screen = {}\r\n\
window = {}\r\n\
text = {}\r\n\
color_picker = {}\r\n\
scrolling = {}\r\n\
; starts a recording, or stops the one in progress\r\n\
record = {}\r\n\
\r\n\
[capture]\r\n\
; editor = open the editor after a capture; clipboard = copy and show a notice only\r\n\
after_capture = {}\r\n\
copy_on_capture = {}\r\n\
close_editor_on_copy = {}\r\n\
magnifier = {}\r\n\
; true: after selecting, adjust the area and press Enter; false: capture on release (Shift does the opposite)\r\n\
adjust_selection = {}\r\n\
\r\n\
[saving]\r\n\
save_folder = {}\r\n\
; png or jpg\r\n\
format = {}\r\n\
jpg_quality = {}\r\n\
\r\n\
[video]\r\n\
video_folder = {}\r\n\
; frames per second, 10 to 60\r\n\
video_fps = {}\r\n\
; open the video editor when a recording stops\r\n\
edit_after_record = {}\r\n\
click_highlights = {}\r\n\
follow_window = {}\r\n\
webcam = {}\r\n\
record_countdown = {}\r\n\
\r\n\
[history]\r\n\
history = {}\r\n\
history_max = {}\r\n\
\r\n\
[appearance]\r\n\
; system, dark or light\r\n\
theme = {}\r\n",
        s.hk_region,
        s.hk_screen,
        s.hk_window,
        s.hk_ocr,
        s.hk_color,
        s.hk_scroll,
        s.hk_record,
        if s.after_capture == AfterCapture::Clipboard { "clipboard" } else { "editor" },
        b(s.copy_on_capture),
        b(s.close_editor_on_copy),
        b(s.magnifier),
        b(s.adjust_selection),
        s.save_dir.display(),
        s.format,
        s.jpg_quality,
        s.video_dir.display(),
        s.video_fps,
        b(s.edit_after_record),
        b(s.click_highlights),
        b(s.follow_window),
        b(s.webcam),
        b(s.record_countdown),
        b(s.history),
        s.history_max,
        match s.theme {
            ThemePref::System => "system",
            ThemePref::Dark => "dark",
            ThemePref::Light => "light",
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_round_trips() {
        let s = Settings {
            hk_region: "Ctrl+Alt+F5".into(),
            hk_screen: String::new(),
            hk_record: "Win+R".into(),
            after_capture: AfterCapture::Clipboard,
            copy_on_capture: false,
            close_editor_on_copy: false,
            save_dir: PathBuf::from("D:\\My Shots"),
            format: "jpg".into(),
            jpg_quality: 55,
            history: false,
            history_max: 7,
            theme: ThemePref::Light,
            magnifier: false,
            video_dir: PathBuf::from("E:\\Videos"),
            video_fps: 60,
            edit_after_record: false,
            adjust_selection: true,
            click_highlights: false,
            follow_window: false,
            webcam: true,
            record_countdown: false,
            ..Settings::default()
        };
        let text = render(&s);
        assert_eq!(render(&parse(&text)), text);
        assert_eq!(parse(&format!("\u{feff}{text}")).hk_region, "Ctrl+Alt+F5");
    }
}
