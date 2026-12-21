//! The Win32 calls that keep a window over the browser
//! (`widgets/AttachedWindow.cpp`). The only unsafe code in the app: each
//! function wraps one or two calls and takes or returns plain values.
//! Window handles are passed around as `isize` so they can cross threads;
//! a handle whose window is gone is harmless, the calls just fail.

#![allow(unsafe_code)]

use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_HWNDNEXT, GW_HWNDPREV, GetClassNameW, GetForegroundWindow, GetWindow,
    GetWindowRect, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, InternalGetWindowText,
    IsIconic, IsWindow, IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindowAsync,
};

use crate::attach::Rect;

fn hwnd(handle: isize) -> HWND {
    handle as HWND
}

/// `GetForegroundWindow`, or `None` when no window has the focus.
pub fn foreground_window() -> Option<isize> {
    // SAFETY: no arguments.
    let window = unsafe { GetForegroundWindow() };
    (!window.is_null()).then_some(window as isize)
}

/// The id of the process that owns `window`, 0 if unknown.
pub fn window_process(window: isize) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid place for the id.
    unsafe { GetWindowThreadProcessId(hwnd(window), &mut pid) };
    pid
}

/// The full path of the program that owns `window`.
pub fn window_program(window: isize) -> Option<String> {
    let pid = window_process(window);
    if pid == 0 {
        return None;
    }
    // SAFETY: plain values; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` u16s, and `len` gets the length written.
    let ok = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    };
    // SAFETY: `process` came from OpenProcess and is closed once.
    unsafe { CloseHandle(process) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// The window's place on the screen in physical pixels, or `None` once
/// it is closed.
pub fn window_rect(window: isize) -> Option<Rect> {
    // SAFETY: IsWindow accepts any value.
    if unsafe { IsWindow(hwnd(window)) } == 0 {
        return None;
    }
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `rect` is a valid RECT to write to.
    let ok = unsafe { GetWindowRect(hwnd(window), &mut rect) };
    (ok != 0).then_some(Rect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    })
}

/// Whether the window is minimized or hidden.
pub fn is_hidden(window: isize) -> bool {
    // SAFETY: both accept any window handle.
    unsafe { IsIconic(hwnd(window)) != 0 || IsWindowVisible(hwnd(window)) == 0 }
}

/// The window's DPI (96 at 100% scaling), `None` if unknown.
pub fn window_dpi(window: isize) -> Option<u32> {
    // SAFETY: accepts any window handle; 0 on failure.
    let dpi = unsafe { GetDpiForWindow(hwnd(window)) };
    (dpi != 0).then_some(dpi)
}

/// The window right above `window` in the z-order.
pub fn window_above(window: isize) -> Option<isize> {
    // SAFETY: accepts any window handle.
    let above = unsafe { GetWindow(hwnd(window), GW_HWNDPREV) };
    (!above.is_null()).then_some(above as isize)
}

/// The window right below `window` in the z-order.
pub fn window_below(window: isize) -> Option<isize> {
    // SAFETY: accepts any window handle.
    let below = unsafe { GetWindow(hwnd(window), GW_HWNDNEXT) };
    (!below.is_null()).then_some(below as isize)
}

/// Puts `window` right below `after` in the z-order, without activating
/// it. Asynchronous, so a busy UI thread can't hold up the caller.
pub fn place_below(window: isize, after: isize) {
    // SAFETY: plain values; fails harmlessly for a closed window.
    unsafe {
        SetWindowPos(
            hwnd(window),
            hwnd(after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

/// Takes `window` out of the always-on-top band (GPUI opens its
/// frameless popups there); it is kept above the browser instead.
pub fn make_not_topmost(window: isize) {
    // SAFETY: plain values; fails harmlessly for a closed window.
    unsafe {
        SetWindowPos(
            hwnd(window),
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

/// Puts `window` in (or takes it out of) the always-on-top band. GPUI
/// ignores `WindowKind::Floating` on Windows, so the "Always on top"
/// setting is applied with this.
pub fn set_topmost(window: isize, topmost: bool) {
    // SAFETY: plain values; fails harmlessly for a closed window.
    unsafe {
        SetWindowPos(
            hwnd(window),
            if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Moves and resizes `window` (physical pixels). Asynchronous: our
/// windows belong to the UI thread, which may be waiting on the caller.
pub fn move_window(window: isize, rect: Rect) {
    // SAFETY: plain values; fails harmlessly for a closed window.
    unsafe {
        SetWindowPos(
            hwnd(window),
            ptr::null_mut(),
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

/// Shows (without taking the focus) or hides `window`.
pub fn show_window(window: isize, show: bool) {
    // SAFETY: plain values. Asynchronous, as in `move_window`.
    unsafe { ShowWindowAsync(hwnd(window), if show { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
}

/// What `EnumWindows` collects.
struct Search {
    want: Want,
    found: Vec<isize>,
}

enum Want {
    /// This process's window with this title.
    OwnTitled(Vec<u16>, u32),
    /// The taskbars (`Shell_TrayWnd`, `Shell_Secondary…`).
    Taskbars,
}

unsafe extern "system" fn enum_window(window: HWND, param: LPARAM) -> i32 {
    // SAFETY: `param` is the `&mut Search` that `enum_windows` passed, alive
    // for the whole EnumWindows call.
    let search = unsafe { &mut *(param as *mut Search) };
    let mut buf = [0u16; 256];
    match &search.want {
        Want::OwnTitled(title, pid) => {
            let mut owner = 0u32;
            // SAFETY: `owner` is a valid place for the id.
            unsafe { GetWindowThreadProcessId(window, &mut owner) };
            if owner != *pid {
                return 1;
            }
            // Not which sends our own windows a message
            // their (maybe waiting) UI thread would have to answer.
            // SAFETY: `buf` holds 256 u16s.
            let len = unsafe { InternalGetWindowText(window, buf.as_mut_ptr(), buf.len() as i32) };
            if usize::try_from(len).is_ok_and(|len| buf[..len] == title[..]) {
                search.found.push(window as isize);
                return 0;
            }
        }
        Want::Taskbars => {
            // SAFETY: `buf` holds 256 u16s.
            let len = unsafe { GetClassNameW(window, buf.as_mut_ptr(), buf.len() as i32) };
            let class = String::from_utf16_lossy(&buf[..usize::try_from(len).unwrap_or(0)]);
            if class == "Shell_TrayWnd" || class.starts_with("Shell_Secondary") {
                search.found.push(window as isize);
            }
        }
    }
    1
}

fn enum_windows(want: Want) -> Vec<isize> {
    let mut search = Search {
        want,
        found: Vec::new(),
    };
    // SAFETY: `enum_window` only uses `search` during this call.
    unsafe { EnumWindows(Some(enum_window), ptr::from_mut(&mut search) as LPARAM) };
    search.found
}

/// This app's top-level window titled `title`.
pub fn find_own_window(title: &str) -> Option<isize> {
    // SAFETY: no arguments.
    let pid = unsafe { GetCurrentProcessId() };
    let title: Vec<u16> = title.encode_utf16().collect();
    enum_windows(Want::OwnTitled(title, pid)).first().copied()
}

/// The taskbar windows, one per screen.
pub fn taskbars() -> Vec<isize> {
    enum_windows(Want::Taskbars)
}

/// Rusterino's Prism look (GPUI renderer): `extend` spreads the DWM
/// frame over the whole window, so a backdrop shows wherever the app
/// draws see-through pixels; `backdrop` is the `DWMSBT_*` system backdrop
/// (1 none, 2 Mica, 3 acrylic). Returns the two calls' HRESULTs (0 = ok).
/// Windows 11 22H2 or later; elsewhere the calls fail harmlessly.
pub fn set_frosted_backdrop(window: isize, extend: bool, backdrop: i32) -> (i32, i32) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea,
        DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;

    let edge = if extend { -1 } else { 0 };
    let margins = MARGINS {
        cxLeftWidth: edge,
        cxRightWidth: edge,
        cyTopHeight: edge,
        cyBottomHeight: edge,
    };
    let dark: i32 = 1;
    // SAFETY: plain values and pointers to locals that outlive the calls.
    unsafe {
        let frame = DwmExtendFrameIntoClientArea(hwnd(window), &margins);
        if extend {
            // A dark tint for the acrylic, as the app is dark.
            DwmSetWindowAttribute(
                hwnd(window),
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                ptr::from_ref(&dark).cast(),
                size_of::<i32>() as u32,
            );
        }
        let kind = DwmSetWindowAttribute(
            hwnd(window),
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            ptr::from_ref(&backdrop).cast(),
            size_of::<i32>() as u32,
        );
        (frame, kind)
    }
}

/// `QApplication::alert(window, long ? 0 : 2500)`: flashes the window and
/// its taskbar button, until the window gets the focus when `until_focused`
/// ("Long alerts"), else about 2.5 seconds. Does nothing for a window
/// that already has the focus.
pub fn flash_window(window: isize, until_focused: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FLASHW_ALL, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx,
    };
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: hwnd(window),
        dwFlags: if until_focused {
            FLASHW_ALL | FLASHW_TIMERNOFG
        } else {
            FLASHW_ALL
        },
        uCount: if until_focused { 0 } else { 5 },
        dwTimeout: 0,
    };
    // SAFETY: `info` is a valid, fully set struct that outlives the call.
    unsafe {
        FlashWindowEx(&info);
    }
}

/// Windows' "Animation effects" (Settings > Accessibility > Visual
/// effects): `false` when the user turned window animations off.
pub fn system_animations() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut on: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to `on`, which
    // outlives the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            ptr::from_mut(&mut on).cast(),
            0,
        )
    };
    ok == 0 || on != 0
}
