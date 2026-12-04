//! Snip: a fast screenshot tool for Windows.
//!
//! The app lives in the notification area. Global hotkeys open a frozen-screen overlay in a few
//! milliseconds; nothing has to start up when you press the key.

#![windows_subsystem = "windows"]

#[macro_use]
mod log;
mod annot;
mod audio;
mod capture;
mod clipboard;
mod countdown;
mod dupl;
mod editor;
mod frame;
mod gfx;
mod hdr;
mod icons;
mod image;
mod media;
mod install;
mod ocr;
mod overlay;
mod pin;
mod record;
mod save;
mod scroll;
mod settings;
mod settingsui;
mod theme;
mod toast;
mod update;
mod util;
mod vedit;
mod webcam;
mod welcome;
mod win;

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::image::Image;
use crate::overlay::{Mode, Purpose, Selection};
use crate::settings::AfterCapture;
use crate::toast::Badge;
use crate::util::{Rect, SNIP_KEY};
use crate::win::Handler;

const APP_CLASS: &str = "SnipApp";
const WM_TRAY: u32 = WM_APP + 1;
const WM_OCR_DONE: u32 = WM_APP + 2;
const WM_SCROLL_DONE: u32 = WM_APP + 3;
const WM_REMOTE: u32 = WM_APP + 4;
const WM_UPDATE_INFO: u32 = WM_APP + 5;
const WM_UPDATE_READY: u32 = WM_APP + 6;

// Commands (tray menu ids, hotkey ids and remote commands share these).
const CMD_REGION: usize = 1;
const CMD_SCREEN: usize = 2;
const CMD_WINDOW: usize = 3;
const CMD_TEXT: usize = 4;
const CMD_COLOR: usize = 5;
const CMD_SCROLL: usize = 6;
const CMD_RECORD: usize = 7;
const CMD_DELAY3: usize = 20;
const CMD_DELAY5: usize = 21;
const CMD_DELAY10: usize = 22;
const CMD_OPEN_FOLDER: usize = 30;
const CMD_OPEN_HISTORY: usize = 31;
const CMD_SETTINGS: usize = 32;
const CMD_RELOAD: usize = 33;
pub(crate) const CMD_STARTUP: usize = 34;
const CMD_OPEN_IMAGE: usize = 35;
pub(crate) const CMD_PRTSC: usize = 36;
const CMD_UPDATE_CHECK: usize = 37;
pub(crate) const CMD_UPDATE_AUTO: usize = 38;
const CMD_INSTALL: usize = 39;
const CMD_UPDATE_INSTALL: usize = 41;
const CMD_OPEN_LOG: usize = 42;
const CMD_SHORTCUTS: usize = 43;
const CMD_EXIT: usize = 40;
const CMD_RECENT: usize = 100; // +index

/// Commands that can have a global hotkey; the hotkey id is the command.
const HOTKEY_CMDS: [usize; 7] = [CMD_REGION, CMD_SCREEN, CMD_WINDOW, CMD_TEXT, CMD_COLOR, CMD_SCROLL, CMD_RECORD];

const TIMER_UPDATE: usize = 2;
const DAY_MS: u32 = 24 * 60 * 60 * 1000;

static APP_HWND: AtomicIsize = AtomicIsize::new(0);
static MUTEX: AtomicIsize = AtomicIsize::new(0);

/// Runs an app command on the UI thread (used by clickable notices).
pub fn post_command(cmd: usize) {
    unsafe {
        let _ = PostMessageW(Some(app_hwnd()), WM_REMOTE, WPARAM(cmd), LPARAM(0));
    }
}

thread_local! {
    static PENDING_UPDATE: std::cell::RefCell<Option<update::Release>> = const { std::cell::RefCell::new(None) };
}

/// Opens the overlay with a timer: choose the area, then it's captured after `secs` seconds.
pub fn start_delayed(secs: u32, purpose: Purpose) {
    overlay::start_timed(purpose, Mode::Region, Some(secs));
}

fn app_hwnd() -> HWND {
    HWND(APP_HWND.load(Ordering::Relaxed) as *mut _)
}

struct App {
    taskbar_created: u32,
    recent: Vec<std::path::PathBuf>,
}

fn add_tray(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: win::app_icon(false),
        ..Default::default()
    };
    let tip = util::utf16("Snip — click or press PrtSc to capture");
    nid.szTip[..tip.len().min(127)].copy_from_slice(&tip[..tip.len().min(127)]);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray(hwnd: HWND) {
    let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Parses "Ctrl+Shift+PrintScreen" into modifiers and a virtual key.
fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut mods = MOD_NOREPEAT;
    let mut key = None;
    for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" | "windows" => mods |= MOD_WIN,
            k => {
                key = Some(match k {
                    "printscreen" | "prtsc" | "print" | "snapshot" => VK_SNAPSHOT.0 as u32,
                    "insert" | "ins" => VK_INSERT.0 as u32,
                    "delete" | "del" => VK_DELETE.0 as u32,
                    "home" => VK_HOME.0 as u32,
                    "end" => VK_END.0 as u32,
                    "pageup" => VK_PRIOR.0 as u32,
                    "pagedown" => VK_NEXT.0 as u32,
                    "pause" => VK_PAUSE.0 as u32,
                    "scrolllock" => VK_SCROLL.0 as u32,
                    "space" => VK_SPACE.0 as u32,
                    _ if k.len() == 1 && k.chars().next().unwrap().is_ascii_alphanumeric() => {
                        k.chars().next().unwrap().to_ascii_uppercase() as u32
                    }
                    _ if k.starts_with('f') && k[1..].parse::<u32>().map(|n| (1..=24).contains(&n)).unwrap_or(false) => {
                        VK_F1.0 as u32 + k[1..].parse::<u32>().unwrap() - 1
                    }
                    _ => return None,
                });
            }
        }
    }
    key.map(|k| (mods, k))
}

/// The hotkey setting for each of `HOTKEY_CMDS`.
fn hotkey_combos(s: &settings::Settings) -> [(usize, &String); 7] {
    [
        (CMD_REGION, &s.hk_region),
        (CMD_SCREEN, &s.hk_screen),
        (CMD_WINDOW, &s.hk_window),
        (CMD_TEXT, &s.hk_ocr),
        (CMD_COLOR, &s.hk_color),
        (CMD_SCROLL, &s.hk_scroll),
        (CMD_RECORD, &s.hk_record),
    ]
}

/// Lets the settings window record key combinations without Snip reacting to them.
pub(crate) fn suspend_hotkeys() {
    let hwnd = app_hwnd();
    for id in HOTKEY_CMDS {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id as i32);
        }
    }
}

/// Registers the hotkeys from the current settings; `quiet` reports clashes with a notice
/// instead of a dialog.
pub(crate) fn reregister_hotkeys(quiet: bool) {
    let failed = register_hotkeys(app_hwnd());
    if failed.is_empty() {
        return;
    }
    if quiet {
        warn!("hotkeys already in use: {}", failed.join(", "));
        toast::show("Shortcut already in use", &format!("{} is taken by another app", failed.join(", ")), Badge::Info, None);
    } else {
        warn_hotkeys(&failed);
    }
}

/// (Re)registers all hotkeys. Returns the ones that could not be registered.
fn register_hotkeys(hwnd: HWND) -> Vec<String> {
    let s = settings::get();
    let mut failed = vec![];
    for (id, combo) in hotkey_combos(&s) {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id as i32);
        }
        if let Some((mods, vk)) = parse_hotkey(combo) {
            if unsafe { RegisterHotKey(Some(hwnd), id as i32, mods, vk) }.is_err() {
                failed.push(combo.clone());
            }
        }
    }
    failed
}

fn warn_hotkeys(failed: &[String]) {
    if failed.is_empty() {
        return;
    }
    warn!("hotkeys already in use: {}", failed.join(", "));
    let msg = format!(
        "These shortcuts are already used by another app, so Snip can't use them:\n\n    {}\n\n\
         You can choose different ones with Edit settings in Snip's tray menu.",
        failed.join("\n    ")
    );
    unsafe {
        MessageBoxW(None, &util::hstr(&msg), &util::hstr("Snip"), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    }
}

// ---- Print Screen and the Windows Snipping Tool ------------------------------------------------
//
// Windows 11 sends Print Screen to its own Snipping Tool unless the user turns that off. The
// switch is a per-user registry value (the same one the Settings app changes), so Snip can flip
// it with the user's permission and offer a tray toggle to undo it.

const KEYBOARD_KEY: &str = "Control Panel\\Keyboard";
const PRTSC_VALUE: &str = "PrintScreenKeyForSnippingEnabled";

pub(crate) fn prtsc_opens_snipping_tool() -> bool {
    // Missing means the Windows 11 default, which is on.
    util::reg_get_dword(KEYBOARD_KEY, PRTSC_VALUE) != Some(0)
}

fn set_prtsc_for_snipping_tool(on: bool) {
    util::reg_set_dword(KEYBOARD_KEY, PRTSC_VALUE, on as u32);
    unsafe {
        // Tell running programs (including Windows' own key handling) that the setting changed.
        let area = util::wide("Keyboard");
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(area.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            200,
            None,
        );
    }
}

fn take_over_prtsc() {
    set_prtsc_for_snipping_tool(false);
    toast::show("Print Screen now opens Snip", "If it still opens Snipping Tool, sign out and back in once", Badge::Check, None);
}

fn uses_prtsc() -> bool {
    let s = settings::get();
    hotkey_combos(&s).iter().filter_map(|(_, h)| parse_hotkey(h)).any(|(_, vk)| vk == VK_SNAPSHOT.0 as u32)
}

/// Once, on first run: offer to stop Print Screen opening the Snipping Tool.
fn offer_prtsc_takeover() {
    if !uses_prtsc() || !prtsc_opens_snipping_tool() || util::reg_get_dword(SNIP_KEY, "PrintScreenAsked") == Some(1) {
        return;
    }
    util::reg_set_dword(SNIP_KEY, "PrintScreenAsked", 1);
    let msg = "Windows is set to open its own Snipping Tool when you press Print Screen, which would \
               get in Snip's way.\n\nLet Print Screen open Snip instead?\n\n\
               This changes the same Windows setting as \"Use the Print screen key to open screen capture\". \
               You can switch it back any time from Snip's tray menu.";
    let r = unsafe { MessageBoxW(None, &util::hstr(msg), &util::hstr("Snip"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) };
    if r == IDYES {
        take_over_prtsc();
    }
}

pub(crate) fn startup_enabled() -> bool {
    util::reg_get_string(install::RUN_KEY, "Snip").is_some()
}

fn toggle_startup() {
    if startup_enabled() {
        util::reg_delete_value(install::RUN_KEY, "Snip");
    } else {
        util::reg_set_string(install::RUN_KEY, "Snip", &format!("\"{}\"", util::exe_path().display()));
    }
}

// ---- Capture flows ---------------------------------------------------------------------------

pub fn start_capture() {
    overlay::start(Purpose::Capture, Mode::Region);
}

fn capture_screen_now() {
    let c = util::cursor_pos();
    let m = capture::monitor_at(&capture::monitors(), c.x, c.y);
    let image = hdr::grab(m.rect);
    on_selection(Purpose::Capture, Selection { image, flip: false, rect: m.rect, window: 0 });
}

/// Called by the overlay when an area has been chosen.
pub fn on_selection(purpose: Purpose, sel: Selection) {
    match purpose {
        Purpose::Capture => finish_capture(sel.image, Some(sel.rect), sel.flip),
        Purpose::Text => {
            toast::show("Reading text…", "", Badge::Info, None);
            ocr::recognize_async(sel.image, post_ocr_result);
        }
        Purpose::Scroll => {
            scroll::start(sel.rect, move |img| {
                let ptr = Box::into_raw(Box::new((img, sel.rect)));
                unsafe {
                    let _ = PostMessageW(Some(app_hwnd()), WM_SCROLL_DONE, WPARAM(0), LPARAM(ptr as isize));
                }
            });
        }
        Purpose::Record => record::start(sel.rect, sel.window),
        Purpose::Color => {}
    }
}

/// `flip` (Ctrl held while selecting) swaps "open the editor" and "just copy".
fn finish_capture(img: Image, rect: Option<Rect>, flip: bool) {
    let s = settings::get();
    save::add_to_history(img.clone());
    let just_copy = (s.after_capture == AfterCapture::Clipboard) != flip;
    let copied = (s.copy_on_capture || just_copy) && clipboard::set_image(app_hwnd(), &img);
    if just_copy {
        if copied {
            toast::show("Copied to clipboard", "", Badge::Check, None);
        } else {
            copy_failed();
        }
    } else {
        editor::open(img, rect);
    }
}

/// Another app can keep the clipboard open longer than `clipboard` waits for it.
fn copy_failed() {
    warn!("couldn't copy to the clipboard");
    toast::show("Couldn't copy to the clipboard", "", Badge::Info, None);
}

pub fn on_color(c: u32) {
    let hex = format!("#{c:06X}");
    let rgb = format!("rgb({}, {}, {})", (c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
    if clipboard::set_text(app_hwnd(), &hex) {
        toast::show(&format!("{hex} copied"), &rgb, Badge::Color(c), None);
    } else {
        copy_failed();
    }
}

/// Called from the OCR thread; hands the text to the UI thread.
pub fn post_ocr_result(text: Option<String>) {
    let ptr = Box::into_raw(Box::new(text));
    unsafe {
        let _ = PostMessageW(Some(app_hwnd()), WM_OCR_DONE, WPARAM(0), LPARAM(ptr as isize));
    }
}

fn run_command(hwnd: HWND, cmd: usize, app: &mut App) {
    match cmd {
        CMD_REGION => overlay::start(Purpose::Capture, Mode::Region),
        CMD_SCREEN => capture_screen_now(),
        CMD_WINDOW => overlay::start(Purpose::Capture, Mode::Window),
        CMD_TEXT => overlay::start(Purpose::Text, Mode::Region),
        CMD_COLOR => overlay::start(Purpose::Color, Mode::Region),
        CMD_SCROLL => overlay::start(Purpose::Scroll, Mode::Region),
        CMD_RECORD => {
            if record::is_active() {
                record::stop();
            } else {
                overlay::start(Purpose::Record, Mode::Region);
            }
        }
        CMD_DELAY3 => start_delayed(3, Purpose::Capture),
        CMD_DELAY5 => start_delayed(5, Purpose::Capture),
        CMD_DELAY10 => start_delayed(10, Purpose::Capture),
        CMD_OPEN_FOLDER => {
            let dir = settings::get().save_dir;
            let _ = std::fs::create_dir_all(&dir);
            util::shell_open(&dir.to_string_lossy());
        }
        CMD_OPEN_HISTORY => {
            let dir = settings::history_dir();
            let _ = std::fs::create_dir_all(&dir);
            util::shell_open(&dir.to_string_lossy());
        }
        CMD_OPEN_IMAGE => open_image_dialog(hwnd),
        CMD_SETTINGS => settingsui::open(),
        CMD_RELOAD => {
            settings::load();
            theme::invalidate();
            let failed = register_hotkeys(hwnd);
            toast::show("Settings reloaded", "", Badge::Check, None);
            warn_hotkeys(&failed);
        }
        CMD_STARTUP => toggle_startup(),
        CMD_UPDATE_CHECK => check_for_updates(true),
        CMD_UPDATE_AUTO => {
            let on = !auto_update_enabled();
            util::reg_set_dword(SNIP_KEY, "AutoUpdate", on as u32);
            unsafe {
                if on {
                    SetTimer(Some(hwnd), TIMER_UPDATE, 5000, None);
                } else {
                    let _ = KillTimer(Some(hwnd), TIMER_UPDATE);
                }
            }
        }
        CMD_UPDATE_INSTALL => {
            if let Some(r) = PENDING_UPDATE.with(|p| p.borrow_mut().take()) {
                download_update(r);
            }
        }
        CMD_INSTALL => do_install(),
        CMD_OPEN_LOG => util::shell_open(&log::path().to_string_lossy()),
        CMD_SHORTCUTS => welcome::show(),
        CMD_PRTSC => {
            if prtsc_opens_snipping_tool() {
                take_over_prtsc();
            } else {
                set_prtsc_for_snipping_tool(true);
                toast::show("Print Screen opens Snipping Tool again", "", Badge::Info, None);
            }
        }
        CMD_EXIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        c if c >= CMD_RECENT && c < CMD_RECENT + 20 => {
            if let Some(p) = app.recent.get(c - CMD_RECENT) {
                if let Some(img) = save::load(p) {
                    editor::open(img, None);
                }
            }
        }
        _ => {}
    }
}

fn open_image_dialog(hwnd: HWND) {
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
    unsafe {
        let Ok(dlg) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return };
        let name = util::wide("Images and videos");
        let spec = util::wide("*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.tif;*.tiff;*.webp;*.mp4");
        let _ = dlg.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }]);
        if dlg.Show(Some(hwnd)).is_err() {
            return;
        }
        let Ok(item) = dlg.GetResult() else { return };
        let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) else { return };
        let path = std::path::PathBuf::from(p.to_string().unwrap_or_default());
        CoTaskMemFree(Some(p.0 as *const _));
        if path.extension().map(|e| e.eq_ignore_ascii_case("mp4")).unwrap_or(false) {
            vedit::open(&path);
        } else if let Some(img) = save::load(&path) {
            editor::open(img, None);
        }
    }
}

// ---- Install and update -------------------------------------------------------------------------

pub(crate) fn auto_update_enabled() -> bool {
    util::reg_get_dword(SNIP_KEY, "AutoUpdate") == Some(1)
}

/// Hands over to another copy of Snip: starts `exe`, then frees the hotkeys, the tray icon and
/// the single-instance lock (which `exe` waits for) and exits. If `exe` can't be started, says
/// so and returns with this copy still running.
fn relaunch(exe: &std::path::Path, arg: &str) {
    unsafe {
        let r = windows::Win32::UI::Shell::ShellExecuteW(
            None,
            &util::hstr("open"),
            &util::hstr(&exe.to_string_lossy()),
            &util::hstr(arg),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        // ShellExecute returns a value above 32 on success.
        if r.0 as isize <= 32 {
            warn!("couldn't start {} (error {})", exe.display(), r.0 as isize);
            let msg = format!("Snip couldn't start {}.", exe.display());
            MessageBoxW(None, &util::hstr(&msg), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
            return;
        }
        let hwnd = app_hwnd();
        if !hwnd.0.is_null() {
            suspend_hotkeys();
            remove_tray(hwnd);
        }
        let m = MUTEX.swap(0, Ordering::Relaxed);
        if m != 0 {
            let _ = windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(m as *mut _));
        }
    }
    std::process::exit(0);
}

fn do_install() {
    info!("installing to {}", install::install_dir().display());
    match install::install() {
        Ok(exe) => relaunch(&exe, "--installed"),
        Err(e) => unsafe {
            MessageBoxW(None, &util::hstr(&e), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
        },
    }
}

/// First run from a download: offer to install to the fixed location.
fn offer_install() {
    if install::running_installed() || install::managed_by_winget() || util::reg_get_dword(SNIP_KEY, "InstallDeclined") == Some(1) {
        return;
    }
    let msg = format!(
        "Install Snip?\n\nIt will be copied to {} and added to the Start menu, so it has a fixed home \
         and can update itself. No admin rights are needed, and you can uninstall it from \
         Settings > Apps.\n\nChoose No to run it from here without installing. You can still \
         install later from the tray menu.",
        install::install_dir().display()
    );
    let r = unsafe { MessageBoxW(None, &util::hstr(&msg), &util::hstr("Snip"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) };
    if r == IDYES {
        do_install();
    } else {
        util::reg_set_dword(SNIP_KEY, "InstallDeclined", 1);
    }
}

fn check_for_updates(interactive: bool) {
    if interactive {
        toast::show("Checking for updates…", "", Badge::Info, None);
    }
    std::thread::spawn(move || {
        let r = update::latest().map_err(|e| e.message().to_string());
        let ptr = Box::into_raw(Box::new((r, interactive)));
        unsafe {
            let _ = PostMessageW(Some(app_hwnd()), WM_UPDATE_INFO, WPARAM(0), LPARAM(ptr as isize));
        }
    });
}

fn download_update(r: update::Release) {
    if install::managed_by_winget() {
        toast::show(&format!("Snip {} is available", r.version), "Update it with: winget upgrade TomWray.Snip", Badge::Info, None);
        return;
    }
    toast::show(&format!("Downloading Snip {}…", r.version), "Snip will restart when it's ready", Badge::Info, None);
    std::thread::spawn(move || {
        let res = update::download(&r).map_err(|e| e.message().to_string());
        let ptr = Box::into_raw(Box::new(res));
        unsafe {
            let _ = PostMessageW(Some(app_hwnd()), WM_UPDATE_READY, WPARAM(0), LPARAM(ptr as isize));
        }
    });
}

fn on_update_info(r: Result<update::Release, String>, interactive: bool) {
    match r {
        Ok(rel) if update::is_newer(&rel) => {
            if interactive {
                let msg = format!("Snip {} is available (you have {}).\n\nUpdate now? Snip will restart.", rel.version, update::VERSION);
                let a = unsafe { MessageBoxW(None, &util::hstr(&msg), &util::hstr("Snip"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) };
                if a == IDYES {
                    download_update(rel);
                }
            } else {
                toast::show_action(&format!("Snip {} is available", rel.version), "Click to update", CMD_UPDATE_INSTALL);
                PENDING_UPDATE.with(|p| *p.borrow_mut() = Some(rel));
            }
        }
        Ok(_) => {
            if interactive {
                toast::show("Snip is up to date", &format!("Version {}", update::VERSION), Badge::Check, None);
            }
        }
        Err(e) => {
            warn!("update check failed: {e}");
            if interactive {
                let msg = format!("Couldn't check for updates:\n\n{e}");
                unsafe {
                    MessageBoxW(None, &util::hstr(&msg), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
                }
            }
        }
    }
}

/// `Snip.exe --uninstall`, run by Settings > Apps.
fn run_uninstall() {
    let msg = "Uninstall Snip?\n\nThis removes Snip, its settings and its capture history. \
               Screenshots you saved yourself are kept.";
    let r = unsafe { MessageBoxW(None, &util::hstr(msg), &util::hstr("Uninstall Snip"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) };
    if r != IDYES {
        return;
    }
    unsafe {
        // Close a running copy first.
        if let Ok(other) = FindWindowW(&util::hstr(APP_CLASS), PCWSTR::null()) {
            let _ = PostMessageW(Some(other), WM_REMOTE, WPARAM(CMD_EXIT), LPARAM(0));
            for _ in 0..50 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if FindWindowW(&util::hstr(APP_CLASS), PCWSTR::null()).is_err() {
                    break;
                }
            }
        }
    }
    // Give Print Screen back to the Snipping Tool if Snip took it.
    if util::reg_get_dword(SNIP_KEY, "PrintScreenAsked") == Some(1) && !prtsc_opens_snipping_tool() {
        set_prtsc_for_snipping_tool(true);
    }
    install::unregister();
    if install::running_installed() {
        install::delete_folder_after_exit();
    }
    unsafe {
        MessageBoxW(None, &util::hstr("Snip has been uninstalled."), &util::hstr("Snip"), MB_OK | MB_ICONINFORMATION);
    }
}

fn tray_menu(hwnd: HWND, app: &mut App) {
    let s = settings::get();
    let label = |text: &str, key: &str| if key.trim().is_empty() { text.to_string() } else { format!("{text}\t{key}") };
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |menu: HMENU, id: usize, text: &str| {
            let _ = AppendMenuW(menu, MF_STRING, id, &util::hstr(text));
        };
        add(m, CMD_REGION, &label("Capture area", &s.hk_region));
        add(m, CMD_WINDOW, &label("Capture window", &s.hk_window));
        add(m, CMD_SCREEN, &label("Capture full screen", &s.hk_screen));
        add(m, CMD_SCROLL, &label("Scrolling capture", &s.hk_scroll));
        if record::is_active() {
            add(m, CMD_RECORD, &label("Stop recording", &s.hk_record));
        } else {
            add(m, CMD_RECORD, &label("Record video", &s.hk_record));
        }
        if let Ok(delay) = CreatePopupMenu() {
            add(delay, CMD_DELAY3, "3 second timer");
            add(delay, CMD_DELAY5, "5 second timer");
            add(delay, CMD_DELAY10, "10 second timer");
            let _ = AppendMenuW(m, MF_POPUP, delay.0 as usize, &util::hstr("Timed capture"));
        }
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(m, CMD_TEXT, &label("Copy text from screen", &s.hk_ocr));
        add(m, CMD_COLOR, &label("Pick a colour", &s.hk_color));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        app.recent = save::history().into_iter().take(12).collect();
        if let Ok(recent) = CreatePopupMenu() {
            if app.recent.is_empty() {
                let _ = AppendMenuW(recent, MF_STRING | MF_GRAYED, 0, &util::hstr("No captures yet"));
            }
            for (i, p) in app.recent.iter().enumerate() {
                let name = p.file_stem().map(|n| n.to_string_lossy().replace("Screenshot ", "")).unwrap_or_default();
                add(recent, CMD_RECENT + i, &name);
            }
            let _ = AppendMenuW(recent, MF_SEPARATOR, 0, None);
            add(recent, CMD_OPEN_HISTORY, "Open history folder");
            let _ = AppendMenuW(m, MF_POPUP, recent.0 as usize, &util::hstr("Recent captures"));
        }
        add(m, CMD_OPEN_IMAGE, "Open image or video…");
        add(m, CMD_OPEN_FOLDER, "Open screenshots folder");
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(m, CMD_SETTINGS, "Settings…");
        add(m, CMD_SHORTCUTS, "Keyboard shortcuts");
        let flags = if startup_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(m, flags, CMD_STARTUP, &util::hstr("Start with Windows"));
        let flags = if prtsc_opens_snipping_tool() { MF_STRING } else { MF_STRING | MF_CHECKED };
        let _ = AppendMenuW(m, flags, CMD_PRTSC, &util::hstr("Print Screen opens Snip"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(m, CMD_UPDATE_CHECK, "Check for updates…");
        add(m, CMD_OPEN_LOG, "Open log file");
        let flags = if auto_update_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(m, flags, CMD_UPDATE_AUTO, &util::hstr("Check for updates daily"));
        if !install::running_installed() && !install::managed_by_winget() {
            add(m, CMD_INSTALL, "Install Snip…");
        }
        let _ = AppendMenuW(m, MF_STRING | MF_GRAYED, 0, &util::hstr(&format!("Snip {}", update::VERSION)));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        add(m, CMD_EXIT, "Exit");
        let c = util::cursor_pos();
        // Required so the menu closes when clicking elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, c.x, c.y, None, hwnd, None);
        let _ = DestroyMenu(m);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        if cmd.0 != 0 {
            run_command(hwnd, cmd.0 as usize, app);
        }
    }
}

impl Handler for App {
    fn msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_HOTKEY | WM_REMOTE => {
                    run_command(hwnd, wp.0, self);
                    Some(LRESULT(0))
                }
                WM_TRAY => {
                    match lp.0 as u32 {
                        WM_LBUTTONUP => start_capture(),
                        WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(hwnd, self),
                        _ => {}
                    }
                    Some(LRESULT(0))
                }
                WM_TIMER if wp.0 == TIMER_UPDATE => {
                    // First check shortly after start, then once a day.
                    SetTimer(Some(hwnd), TIMER_UPDATE, DAY_MS, None);
                    check_for_updates(false);
                    Some(LRESULT(0))
                }
                WM_UPDATE_INFO => {
                    let (r, interactive) = *Box::from_raw(lp.0 as *mut (Result<update::Release, String>, bool));
                    on_update_info(r, interactive);
                    Some(LRESULT(0))
                }
                WM_UPDATE_READY => {
                    let r = *Box::from_raw(lp.0 as *mut Result<std::path::PathBuf, String>);
                    match r.and_then(|p| update::swap(&p).map_err(|e| e.message().to_string())) {
                        Ok(exe) => relaunch(&exe, "--updated"),
                        Err(e) => {
                            warn!("update install failed: {e}");
                            let msg = format!("The update couldn't be installed:\n\n{e}");
                            MessageBoxW(None, &util::hstr(&msg), &util::hstr("Snip"), MB_OK | MB_ICONWARNING);
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_OCR_DONE => {
                    let text = *Box::from_raw(lp.0 as *mut Option<String>);
                    match text {
                        Some(t) if !t.trim().is_empty() => {
                            let lines = t.lines().count();
                            let first: String = t.lines().next().unwrap_or("").chars().take(48).collect();
                            if clipboard::set_text(hwnd, &t) {
                                toast::show(&format!("Text copied ({} line{})", lines, if lines == 1 { "" } else { "s" }), &first, Badge::Check, None);
                            } else {
                                copy_failed();
                            }
                        }
                        Some(_) => toast::show("No text found", "", Badge::Info, None),
                        None => toast::show("Couldn't read text", "Windows OCR isn't available for your language", Badge::Info, None),
                    }
                    Some(LRESULT(0))
                }
                WM_SCROLL_DONE => {
                    let (img, rect) = *Box::from_raw(lp.0 as *mut (Option<Image>, Rect));
                    if let Some(img) = img {
                        finish_capture(img, Some(rect), false);
                    }
                    Some(LRESULT(0))
                }
                WM_SETTINGCHANGE | WM_THEMECHANGED => {
                    theme::invalidate();
                    None
                }
                WM_DISPLAYCHANGE => {
                    // Screens added, removed or switched between HDR and SDR.
                    hdr::refresh();
                    None
                }
                WM_DESTROY => {
                    remove_tray(hwnd);
                    PostQuitMessage(0);
                    Some(LRESULT(0))
                }
                m if m == self.taskbar_created && m != 0 => {
                    add_tray(hwnd);
                    Some(LRESULT(0))
                }
                _ => None,
            }
        }
    }
}

/// Command-line switches so another launcher (or a second copy of the exe) can trigger actions.
fn arg_command() -> Option<usize> {
    let arg = std::env::args().nth(1)?.to_ascii_lowercase();
    Some(match arg.trim_start_matches(['-', '/']) {
        "capture" | "region" => CMD_REGION,
        "screen" => CMD_SCREEN,
        "window" => CMD_WINDOW,
        "text" | "ocr" => CMD_TEXT,
        "color" | "colour" => CMD_COLOR,
        "scroll" => CMD_SCROLL,
        "record" => CMD_RECORD,
        "settings" => CMD_SETTINGS,
        "exit" | "quit" => CMD_EXIT,
        _ => return None,
    })
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let first_arg = std::env::args().nth(1).unwrap_or_default().to_ascii_lowercase();
        if first_arg == "--uninstall" {
            run_uninstall();
            return;
        }
        let special = first_arg == "--updated" || first_arg == "--installed";

        // One copy only. A second launch forwards its command (if any) to the running copy,
        // except a freshly downloaded copy, which takes over so it can offer to install.
        let name = util::hstr("Local\\SnipScreenshotTool.SingleInstance");
        let mut mutex = CreateMutexW(None, false, &name).unwrap_or_default();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(&util::hstr(APP_CLASS), PCWSTR::null()).ok();
            let take_over = arg_command().is_none() && !install::running_installed();
            if !take_over && !special {
                if let Some(other) = other {
                    let cmd = arg_command().unwrap_or(CMD_REGION);
                    let _ = PostMessageW(Some(other), WM_REMOTE, WPARAM(cmd), LPARAM(0));
                }
                return;
            }
            // Ask the running copy to exit, then wait for the lock (an update or install
            // hand-over releases it straight away).
            if let (Some(other), false) = (other, special) {
                let _ = PostMessageW(Some(other), WM_REMOTE, WPARAM(CMD_EXIT), LPARAM(0));
            }
            let mut free = false;
            for _ in 0..30 {
                let _ = windows::Win32::Foundation::CloseHandle(mutex);
                std::thread::sleep(std::time::Duration::from_millis(100));
                mutex = CreateMutexW(None, false, &name).unwrap_or_default();
                if GetLastError() != ERROR_ALREADY_EXISTS {
                    free = true;
                    break;
                }
            }
            if !free {
                return;
            }
        }
        MUTEX.store(mutex.0 as isize, Ordering::Relaxed);
        update::cleanup_old();

        if gfx::init().is_err() {
            MessageBoxW(None, &util::hstr("Direct2D could not be started."), &util::hstr("Snip"), MB_ICONERROR);
            return;
        }
        settings::load();
        log::install_panic_hook();
        info!(
            "Snip {} starting from {} ({}), {} monitor(s)",
            update::VERSION,
            util::exe_path().display(),
            if install::running_installed() { "installed" } else { "portable" },
            capture::monitors().len()
        );
        for mon in capture::monitors() {
            info!("  monitor {:?} at {} dpi{}", mon.rect, mon.dpi, if mon.primary { " (primary)" } else { "" });
        }
        if !special {
            offer_install();
        }

        let app = App { taskbar_created: RegisterWindowMessageW(&util::hstr("TaskbarCreated")), recent: vec![] };
        let hwnd = win::create(APP_CLASS, WS_EX_TOOLWINDOW, WS_POPUP, "Snip", 0, 0, 0, 0, None, app);
        APP_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        add_tray(hwnd);
        offer_prtsc_takeover();
        overlay::prewarm();
        hdr::refresh();
        let failed = register_hotkeys(hwnd);
        warn_hotkeys(&failed);
        if let Some(cmd) = arg_command() {
            let _ = PostMessageW(Some(hwnd), WM_REMOTE, WPARAM(cmd), LPARAM(0));
        }
        if first_arg == "--updated" {
            install::refresh_registration();
            toast::show(&format!("Updated to Snip {}", update::VERSION), "", Badge::Check, None);
        } else if first_arg == "--installed" {
            toast::show("Snip is installed", "Find it in the Start menu. You can delete the downloaded file.", Badge::Check, None);
        }
        if auto_update_enabled() {
            SetTimer(Some(hwnd), TIMER_UPDATE, 20_000, None);
        }
        if first_arg != "--updated" {
            welcome::show_once();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hotkeys() {
        let (m, k) = parse_hotkey("Ctrl+Shift+PrintScreen").unwrap();
        assert_eq!(k, VK_SNAPSHOT.0 as u32);
        assert!(m.contains(MOD_CONTROL) && m.contains(MOD_SHIFT));
        assert_eq!(parse_hotkey("alt+f12").unwrap().1, VK_F12.0 as u32);
        assert_eq!(parse_hotkey("Win+S").unwrap().1, b'S' as u32);
        assert!(parse_hotkey("").is_none());
        assert!(parse_hotkey("Ctrl+Nope").is_none());
    }
}
