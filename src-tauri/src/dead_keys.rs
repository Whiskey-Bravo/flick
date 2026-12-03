//! Keeps a dead key from crashing Flick.
//!
//! tao (the window library) panics on a dead-key message (`^`, `´`, `` ` ``
//! on a German keyboard) that reaches a window without the key-down it
//! expects first: it happens when the key goes down in another window and
//! focus moves to Flick before the dead-key message arrives. tao 0.37.3 and
//! 0.38 still `unwrap()` there. Flick never reads tao's key events (the pages
//! get their keys through WebView2's own window), so its top-level windows
//! swallow these messages before tao sees them. Dead keys still compose in
//! the pages, which have their own windows.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{WM_DEADCHAR, WM_SYSDEADCHAR};

/// This subclass's id on a window.
const SUBCLASS_ID: usize = 0x666c_6b64; // "flkd"

/// Whether the guard swallows `message` instead of passing it on to tao.
pub fn swallows(message: u32) -> bool {
    message == WM_DEADCHAR || message == WM_SYSDEADCHAR
}

/// Puts the guard on `hwnd`, a top-level window of the calling (main)
/// thread. Installing it twice on one window replaces the first.
pub fn guard(hwnd: isize) {
    // SAFETY: `proc` is a plain function valid for the whole process; the
    // window belongs to this thread, as SetWindowSubclass requires.
    let ok = unsafe { SetWindowSubclass(HWND(hwnd as _), Some(proc), SUBCLASS_ID, 0) }.as_bool();
    if !ok {
        crate::report::event(crate::report::Kind::Error, "dead keys: guard not installed");
    }
}

unsafe extern "system" fn proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    if swallows(message) {
        return LRESULT(0);
    }
    // SAFETY: passing every other message on unchanged.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_KEYDOWN, WM_SYSCHAR};

    #[test]
    fn only_dead_key_messages_are_swallowed() {
        assert!(swallows(WM_DEADCHAR));
        assert!(swallows(WM_SYSDEADCHAR));
        for other in [WM_KEYDOWN, WM_CHAR, WM_SYSCHAR] {
            assert!(!swallows(other));
        }
    }
}
