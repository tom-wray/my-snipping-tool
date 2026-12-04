//! Window creation boilerplate: one generic window procedure that forwards messages to a Rust
//! struct stored in the window's user data.

use std::cell::RefCell;
use std::collections::HashSet;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util;

pub trait Handler: 'static {
    /// Return Some to consume the message, None to fall through to DefWindowProc.
    fn msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT>;
}

/// Per-window state. `depth` counts handler calls in progress for this window (a handler can
/// cause nested messages, e.g. by calling DestroyWindow); the state is dropped only once the
/// window is gone and the outermost call has returned.
struct Slot<T> {
    state: T,
    depth: u32,
    dead: bool,
}

thread_local! {
    static CLASSES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).map(|h| HINSTANCE(h.0)).unwrap_or_default() }
}

/// The app icon embedded in the exe (resource 1), or the default application icon.
pub fn app_icon(big: bool) -> HICON {
    unsafe {
        let size = if big { GetSystemMetrics(SM_CXICON) } else { GetSystemMetrics(SM_CXSMICON) };
        // MAKEINTRESOURCE(1): the icon id from assets/app.rc.
        #[allow(clippy::manual_dangling_ptr)]
        LoadImageW(Some(hinstance()), PCWSTR(1 as *const u16), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    }
}

unsafe extern "system" fn wndproc<T: Handler>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Slot<T>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_NCDESTROY {
            // The last message: later (nested) ones go straight to DefWindowProc.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            (*ptr).dead = true;
        }
        (*ptr).depth += 1;
        let r = (*ptr).state.msg(hwnd, msg, wp, lp);
        (*ptr).depth -= 1;
        if (*ptr).dead && (*ptr).depth == 0 {
            drop(Box::from_raw(ptr));
        }
        r.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
    }
}

/// Creates a window whose messages go to `state`. The class is registered on first use with
/// `wndproc::<T>`, so a class name must always be used with the same `T`. Returns a null HWND
/// on failure.
#[allow(clippy::too_many_arguments)]
pub fn create<T: Handler>(
    class: &str,
    ex: WINDOW_EX_STYLE,
    style: WINDOW_STYLE,
    title: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    owner: Option<HWND>,
    state: T,
) -> HWND {
    let class_w = util::wide(class);
    let fresh = CLASSES.with(|c| c.borrow_mut().insert(class.to_string()));
    unsafe {
        if fresh {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc::<T>),
                hInstance: hinstance(),
                hIcon: app_icon(true),
                hIconSm: app_icon(false),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH::default(),
                lpszClassName: PCWSTR(class_w.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        let slot = Box::into_raw(Box::new(Slot { state, depth: 0, dead: false }));
        let title_w = util::wide(title);
        CreateWindowExW(
            ex,
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            style,
            x,
            y,
            w,
            h,
            owner,
            None,
            Some(hinstance()),
            Some(slot as *const _),
        )
        .unwrap_or_default()
    }
}

pub fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    (r.right - r.left, r.bottom - r.top)
}

pub fn dpi_scale(hwnd: HWND) -> f32 {
    let d = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if d == 0 { 1.0 } else { d as f32 / 96.0 }
}

pub fn set_cursor(id: PCWSTR) {
    unsafe {
        if let Ok(c) = LoadCursorW(None, id) {
            SetCursor(Some(c));
        }
    }
}

pub fn key_down(vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(vk.0 as i32) < 0 }
}

pub fn ctrl() -> bool {
    key_down(windows::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL)
}

pub fn shift() -> bool {
    key_down(windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT)
}

/// Brings a window to the front even when another app currently has focus.
pub fn force_foreground(hwnd: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        // Briefly share input state with the current foreground thread, which lets Windows
        // hand focus over without any synthetic key presses.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me {
            let _ = AttachThreadInput(me, fg_thread, true);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}
