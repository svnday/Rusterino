//! The flashing taskbar button, and the window messages behind
//! [`FlashGuard`].

use std::cell::RefCell;
use std::ptr;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, GetProcessIdOfThread, OpenThread,
    THREAD_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, EVENT_SYSTEM_FOREGROUND, FLASHW_STOP, FLASHW_TIMERNOFG,
    FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GA_ROOTOWNER, GWL_EXSTYLE, GWLP_WNDPROC, GetAncestor,
    GetCaretBlinkTime, GetClassNameW, GetShellWindow, GetWindowLongPtrW, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, KillTimer, PostMessageW, RegisterWindowMessageW, SC_RESTORE,
    SW_RESTORE, SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindowAsync,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_ACTIVATE, WM_ACTIVATEAPP, WM_NCACTIVATE,
    WM_NCDESTROY, WM_QUERYOPEN, WM_SYSCOMMAND, WNDPROC, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

use super::{foreground_window, hwnd, window_process};
use crate::flash_guard::{FlashGuard, Front};

/// `QApplication::alert(window, long ? 0 : 2500)`: flashes the window's
/// taskbar button, until the window gets the focus when `until_focused`
/// ("Long alerts"), else for 4 to 5 seconds, after which it stays lit. A
/// minimized window stays minimized and the focus stays where it is, also
/// when another program (or the taskbar itself) answers the flash by
/// opening the window: see [`FlashGuard`]. When that goes on, the flash
/// stops and the button goes dark. Does nothing for a window that has the
/// focus. Call it on the window's own thread.
pub fn flash_window(window: isize, until_focused: bool) {
    // SAFETY: any value is fine.
    let minimized = unsafe { IsIconic(hwnd(window)) } != 0;
    if !minimized && foreground_window() == Some(window) {
        return;
    }
    // Also when it isn't minimized: Win+M can do that during the flash.
    guard(window, minimized);
    // Qt's blink: as fast as the text cursor, which can be set to not blink.
    // SAFETY: no arguments.
    let blink = match unsafe { GetCaretBlinkTime() } {
        0 | u32::MAX => 250,
        time => time,
    };
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: hwnd(window),
        dwFlags: if until_focused {
            FLASHW_TRAY | FLASHW_TIMERNOFG
        } else {
            FLASHW_TRAY
        },
        // Each one is on for a blink and off for a blink.
        uCount: if until_focused {
            0
        } else {
            (2500 / blink).max(1)
        },
        dwTimeout: blink,
    };
    tracing::debug!(minimized, until_focused, "flashes the taskbar button");
    // SAFETY: `info` is a valid, fully set struct that outlives the call.
    unsafe {
        FlashWindowEx(&info);
    }
}

/// A window whose messages go through [`guarded_proc`].
struct Guarded {
    window: isize,
    /// The window's own procedure.
    own: isize,
    guard: FlashGuard,
}

#[derive(Default)]
struct Flashes {
    /// The windows that have flashed.
    windows: Vec<Guarded>,
    /// The window in front, as far as Windows has said.
    in_front: isize,
    /// Follows the window in front while one of them is guarded.
    hook: Option<HWINEVENTHOOK>,
    look_again: Option<LookAgain>,
}

/// See [`look_again`].
struct LookAgain {
    timer: usize,
    /// The window that got its focus back.
    front: isize,
    /// The one of ours that had taken it.
    window: isize,
}

thread_local! {
    /// The flashes of this thread's windows. Don't call anything that can
    /// send a window message while it is borrowed: that comes back here.
    static FLASHES: RefCell<Flashes> = RefCell::default();
}

/// Runs `f` on the guard of `window`.
fn with_guard<R>(window: HWND, f: impl FnOnce(&mut FlashGuard) -> R) -> Option<R> {
    FLASHES.with_borrow_mut(|flashes| {
        let mut all = flashes.windows.iter_mut();
        let guarded = all.find(|g| g.window == window as isize)?;
        Some(f(&mut guarded.guard))
    })
}

/// Milliseconds since Windows started.
fn now() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

/// Our own message, which comes after the change of focus under way.
fn settle_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| {
        let name: Vec<u16> = "Rusterino.FlashGuard\0".encode_utf16().collect();
        // SAFETY: `name` ends with a 0 and outlives the call.
        unsafe { RegisterWindowMessageW(name.as_ptr()) }
    })
}

/// Guards `window`, which is about to flash.
fn guard(window: isize, minimized: bool) {
    // SAFETY: plain values; a null process id is allowed.
    let this_thread =
        unsafe { GetWindowThreadProcessId(hwnd(window), ptr::null_mut()) == GetCurrentThreadId() };
    if !this_thread {
        return;
    }
    let in_front = foreground_window().unwrap_or(0);
    let front = program_window(in_front);
    FLASHES.with_borrow_mut(|f| f.in_front = in_front);
    let flash = |guard: &mut FlashGuard| {
        guard.flash(minimized, now());
        guard.user_is_in(front);
    };
    if with_guard(hwnd(window), flash).is_none() {
        // SAFETY: plain values. The window belongs to this thread, so no
        // message of it can come before its own procedure is kept below.
        unsafe {
            let own = GetWindowLongPtrW(hwnd(window), GWLP_WNDPROC);
            if own == 0 {
                return;
            }
            let guard = FlashGuard::default();
            FLASHES.with_borrow_mut(|f| f.windows.push(Guarded { window, own, guard }));
            let proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
                guarded_proc;
            SetWindowLongPtrW(hwnd(window), GWLP_WNDPROC, proc as usize as isize);
        }
        with_guard(hwnd(window), flash);
    }
    follow_front();
}

/// Starts to follow the window in front, until no window is guarded.
fn follow_front() {
    if FLASHES.with_borrow(|f| f.hook.is_some()) {
        return;
    }
    // SAFETY: `front_changed` lives as long as the program, and is called on
    // this thread, when it handles its messages.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            ptr::null_mut(),
            Some(front_changed),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    FLASHES.with_borrow_mut(|f| f.hook = (!hook.is_null()).then_some(hook));
}

unsafe extern "system" fn front_changed(
    hook: HWINEVENTHOOK,
    _event: u32,
    window: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let front = program_window(window as isize);
    let now = now();
    let on = FLASHES.with_borrow_mut(|flashes| {
        flashes.in_front = window as isize;
        let mut on = false;
        for guarded in &mut flashes.windows {
            on |= guarded.guard.is_on(now);
            guarded.guard.user_is_in(front);
        }
        if !on {
            flashes.hook = None;
        }
        on
    });
    if !on {
        // SAFETY: the hook that called this, taken off once: `follow_front`
        // makes a new one.
        unsafe { UnhookWinEvent(hook) };
    }
    // Alt+Tab, the Start menu or a launcher: the user leaves the game on
    // purpose. The desktop and the taskbar also come to the front when a
    // game minimizes itself.
    let class = class(window as isize);
    if front.is_none() && !["Progman", "WorkerW", "Shell_TrayWnd"].contains(&class.as_str()) {
        FLASHES.with_borrow_mut(|f| f.look_again = None);
    }
}

/// Has the guard of `window` look at the window in front again: a program
/// can come to the front before its window is visible.
fn look_at_front(window: HWND) {
    let front = program_window(FLASHES.with_borrow(|f| f.in_front));
    if front.is_some() {
        with_guard(window, |guard| guard.user_is_in(front));
    }
}

/// `window` if it is one that the user works or plays in. Not our own (the
/// app can open its minimized window from another one), nor what the user
/// opens windows with: the taskbar, the desktop, Alt+Tab, the Start menu
/// and launchers, which have no taskbar button.
fn program_window(window: isize) -> Option<Front> {
    let mut process = 0u32;
    // SAFETY: plain values, and `process` is a valid place for the id.
    let (thread, this_process, shell, button) = unsafe {
        let owner = GetAncestor(hwnd(window), GA_ROOTOWNER);
        (
            GetWindowThreadProcessId(hwnd(window), &mut process),
            GetCurrentProcessId(),
            GetShellWindow(),
            style(window) & WS_EX_APPWINDOW != 0
                || (IsWindowVisible(owner) != 0 && style(owner as isize) & WS_EX_TOOLWINDOW == 0),
        )
    };
    if thread == 0 || process == this_process || !button {
        return None;
    }
    let class = class(window);
    let of_shell = !shell.is_null() && process == window_process(shell as isize);
    // Folder windows are the shell's too, but programs like any other.
    let opens_windows =
        (of_shell && class != "CabinetWClass") || class == "Windows.UI.Core.CoreWindow";
    (!opens_windows).then_some(Front { window, thread })
}

/// Whether `thread` is one of the taskbar's, Alt+Tab's or the desktop's
/// program.
fn is_shell_thread(thread: u32) -> bool {
    // SAFETY: plain values; the handle is closed once.
    let (process, shell) = unsafe {
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread);
        if handle.is_null() {
            return false;
        }
        let process = GetProcessIdOfThread(handle);
        CloseHandle(handle);
        (process, GetShellWindow())
    };
    !shell.is_null() && process == window_process(shell as isize)
}

/// The window that the focus was taken from: `front`, or another one of the
/// same program that came after it and has no taskbar button, such as a
/// small player.
fn last_window_of(front: isize) -> isize {
    let in_front = FLASHES.with_borrow(|f| f.in_front);
    // SAFETY: any value is fine; a null process id is allowed.
    let thread = |window| unsafe { GetWindowThreadProcessId(hwnd(window), ptr::null_mut()) };
    if thread(in_front) != 0 && thread(in_front) == thread(front) {
        in_front
    } else {
        front
    }
}

/// Makes `front` the window in front again.
fn give_focus(front: isize) {
    // SAFETY: plain values; the calls fail for a window that is gone.
    unsafe {
        let gave = SetForegroundWindow(hwnd(front)) != 0;
        // Games in exclusive full screen minimize themselves when they lose
        // the focus.
        let minimized = IsIconic(hwnd(front)) != 0;
        if minimized && ShowWindowAsync(hwnd(front), SW_RESTORE) == 0 {
            // Programs that run as administrator may refuse the other one.
            PostMessageW(hwnd(front), WM_SYSCOMMAND, SC_RESTORE as usize, 0);
        }
        tracing::info!(gave, minimized, "gave back the focus taken during a flash");
    }
}

/// Looks at `front`, which just got its focus back from `window`, again a
/// moment later: a game that hadn't noticed yet that it lost the focus can
/// still minimize itself.
fn look_again(front: isize, window: isize) {
    // SAFETY: `front_settled` lives as long as the program, and is called on
    // this thread, when it handles its messages.
    let timer = unsafe { SetTimer(ptr::null_mut(), 0, 300, Some(front_settled)) };
    let again = LookAgain {
        timer,
        front,
        window,
    };
    // An earlier timer finds that it isn't this one.
    FLASHES.with_borrow_mut(|f| f.look_again = Some(again));
}

unsafe extern "system" fn front_settled(_: HWND, _message: u32, timer: usize, _time: u32) {
    // SAFETY: the timer that called this.
    unsafe { KillTimer(ptr::null_mut(), timer) };
    let again = FLASHES.with_borrow_mut(|f| f.look_again.take_if(|again| again.timer == timer));
    let Some(LookAgain { front, window, .. }) = again else {
        return;
    };
    // SAFETY: any values are fine.
    let (game_minimized, ours_minimized) =
        unsafe { (IsIconic(hwnd(front)) != 0, IsIconic(hwnd(window)) != 0) };
    // Not when the user has opened ours meanwhile.
    if game_minimized && ours_minimized {
        give_focus(front);
    }
}

/// Stops the flash of `window` when it only makes another program open the
/// window again and again.
fn stop_when_enough(window: HWND) {
    if with_guard(window, |guard| guard.has_enough()) == Some(true) {
        tracing::info!("stopped the flash: something opens the window at every blink");
        let info = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd: window,
            dwFlags: FLASHW_STOP,
            uCount: 0,
            dwTimeout: 0,
        };
        // SAFETY: `info` is a valid, fully set struct that outlives the call.
        unsafe { FlashWindowEx(&info) };
    }
}

/// Whether a Windows key is held, as in Win+D and Win+Home, which open all
/// windows again that they had minimized.
fn windows_key_held() -> bool {
    // SAFETY: plain values.
    [VK_LWIN, VK_RWIN]
        .iter()
        .any(|&key| unsafe { GetAsyncKeyState(key.into()) } < 0)
}

/// The extended style of `window`.
fn style(window: isize) -> u32 {
    // SAFETY: plain values.
    unsafe { GetWindowLongPtrW(hwnd(window), GWL_EXSTYLE) as u32 }
}

fn class(window: isize) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: `buf` holds that many u16s.
    let len = unsafe { GetClassNameW(hwnd(window), buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..usize::try_from(len).unwrap_or(0)])
}

/// The procedure of the windows in [`FLASHES`]: refuses what the window's
/// [`FlashGuard`] says and passes everything else on.
unsafe extern "system" fn guarded_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let own = FLASHES.with_borrow_mut(|flashes| {
        let all = &mut flashes.windows;
        let at = all.iter().position(|g| g.window == window as isize)?;
        let own = all[at].own;
        if message == WM_NCDESTROY {
            all.swap_remove(at);
        }
        Some(own)
    });
    let Some(own) = own else {
        // SAFETY: the message as it came.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    match message {
        WM_ACTIVATEAPP if wparam != 0 => {
            // SAFETY: any value is fine.
            let minimized = unsafe { IsIconic(window) } != 0;
            let (from, now) = (lparam as u32, now());
            let shell = is_shell_thread(from);
            look_at_front(window);
            let asked = with_guard(window, |g| g.app_gets_focus(from, shell, minimized, now));
            if asked == Some(true) {
                // SAFETY: plain values.
                let posted = unsafe { PostMessageW(window, settle_message(), 0, 0) };
                if posted == 0 {
                    // Nothing would give the focus back: let it happen.
                    with_guard(window, |g| g.settle(now));
                }
            }
        }
        WM_NCACTIVATE if wparam != 0 => {
            let now = now();
            if with_guard(window, |g| g.window_gets_focus(now)) == Some(true) {
                return 1;
            }
        }
        WM_ACTIVATE if wparam & 0xFFFF != 0 => {
            let now = now();
            if with_guard(window, |g| g.window_gets_focus(now)) == Some(true) {
                return 0;
            }
        }
        WM_QUERYOPEN | WM_SYSCOMMAND if opens(window, message, wparam) => {
            look_at_front(window);
            let (in_front, now) = (foreground_window(), now());
            let key = windows_key_held();
            let refuse = with_guard(window, |g| g.refuses_opening(in_front, key, now));
            if refuse == Some(true) {
                tracing::info!("stayed minimized: something opened the window during a flash");
                stop_when_enough(window);
                return 0;
            }
            tracing::debug!(in_front, "the minimized window opens");
        }
        _ if message == settle_message() => {
            let now = now();
            if let Some(Some(front)) = with_guard(window, |g| g.settle(now)) {
                let front = last_window_of(front);
                give_focus(front);
                look_again(front, window as isize);
                stop_when_enough(window);
            }
            return 0;
        }
        _ => {}
    }
    // SAFETY: `own` is the procedure the window had before, and the message
    // is as it came.
    unsafe {
        let own = std::mem::transmute::<isize, WNDPROC>(own);
        CallWindowProcW(own, window, message, wparam, lparam)
    }
}

/// Whether the message asks to open the minimized `window`. winit already
/// counts it as open when it gets the command, so that is refused as well.
fn opens(window: HWND, message: u32, wparam: WPARAM) -> bool {
    // SAFETY: any value is fine.
    let minimized = || unsafe { IsIconic(window) } != 0;
    message == WM_QUERYOPEN || (wparam as u32 & 0xFFF0 == SC_RESTORE && minimized())
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        SW_SHOWMINNOACTIVE, SendMessageW, ShowWindow, WA_ACTIVE, WS_OVERLAPPEDWINDOW,
    };

    use super::*;

    /// A real minimized window gets the messages of an opening.
    #[test]
    fn the_window_asks_its_guard() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let (none, style) = (ptr::null_mut(), WS_OVERLAPPEDWINDOW);
        // SAFETY: a class of Windows' own, and plain values.
        let window = unsafe {
            let name = class.as_ptr();
            CreateWindowExW(
                0,
                name,
                ptr::null(),
                style,
                0,
                0,
                99,
                99,
                none,
                none,
                none,
                none.cast(),
            )
        };
        assert!(!window.is_null());
        // SAFETY: plain values, to this thread's own window.
        let send =
            |message, wparam, lparam| unsafe { SendMessageW(window, message, wparam, lparam) };
        // SAFETY: as above.
        unsafe { ShowWindow(window, SW_SHOWMINNOACTIVE) };
        assert_eq!(send(WM_QUERYOPEN, 0, 0), 1);

        guard(window as isize, true);
        let game = Front {
            window: 1,
            thread: 77,
        };
        with_guard(window, |g| g.user_is_in(Some(game)));
        send(WM_ACTIVATEAPP, 1, game.thread as isize);
        send(WM_NCACTIVATE, 1, 0);
        send(WM_ACTIVATE, WA_ACTIVE as usize, 0);
        assert_eq!(send(WM_QUERYOPEN, 0, 0), 0, "opened while it is activated");
        // SAFETY: an all-zero MSG is valid, and gets this thread's messages.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            let settle = settle_message();
            assert_ne!(
                PeekMessageW(&mut message, window, settle, settle, PM_REMOVE),
                0
            );
            DispatchMessageW(&message);
        }

        // SAFETY: the window made above.
        unsafe { DestroyWindow(window) };
        assert!(with_guard(window, |_| ()).is_none());
    }

    #[test]
    fn knows_the_threads_of_the_taskbar() {
        // SAFETY: plain values.
        let (ours, desktop) = unsafe {
            let desktop = GetWindowThreadProcessId(GetShellWindow(), ptr::null_mut());
            (GetCurrentThreadId(), desktop)
        };
        assert!(!is_shell_thread(ours));
        // There is none on a server without a desktop.
        assert!(desktop == 0 || is_shell_thread(desktop));
    }
}
