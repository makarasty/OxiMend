//! Keeps a new window on the screen.

use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{
            EnumThreadWindows, GetWindowRect, GetWindowTextLengthW, IsIconic, IsZoomed,
            SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
        },
    },
    core::BOOL,
};

use crate::worker::size;

/// Moves the windows of this thread that have a title into the free part of their screen, and makes one that is
/// larger as large as that. Windows puts a new window anywhere: on a small screen, or a large scale, its
/// lower right part may be out of reach. A shortcut may open it minimised or maximised, and then Windows knows
/// the place.
pub fn fit() {
    // SAFETY: `fit_one` has the type that the call wants and lives as long as the program.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(fit_one), 0) };
}

unsafe extern "system" fn fit_one(window: HWND, _: LPARAM) -> BOOL {
    const NEXT: BOOL = 1;
    let mut now = RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size::<MONITORINFO>(),
        ..MONITORINFO::default()
    };
    // SAFETY: a window of this thread, which Windows has just named, and live structures of the right size.
    unsafe {
        if GetWindowTextLengthW(window) == 0
            || IsIconic(window) != 0
            || IsZoomed(window) != 0
            || GetWindowRect(window, &raw mut now) == 0
            || GetMonitorInfoW(
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                &raw mut monitor,
            ) == 0
        {
            return NEXT;
        }
        let room = monitor.rcWork;
        let (left, width) = fitted(now.left, now.right, room.left, room.right);
        let (top, height) = fitted(now.top, now.bottom, room.top, room.bottom);
        if (left, top, width, height)
            != (
                now.left,
                now.top,
                now.right - now.left,
                now.bottom - now.top,
            )
        {
            let how = SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(window, std::ptr::null_mut(), left, top, width, height, how);
        }
    }
    NEXT
}

/// Start and length on one axis. What does not fit begins where the room does.
fn fitted(start: i32, end: i32, room_start: i32, room_end: i32) -> (i32, i32) {
    let length = (end - start).min(room_end - room_start);
    (start.min(room_end - length).max(room_start), length)
}

#[cfg(test)]
mod tests {
    use super::fitted;

    #[test]
    fn a_window_ends_where_the_screen_does() {
        for (name, window, room, expected) in [
            ("it fits", (100, 900), (0, 1366), (100, 800)),
            ("too far to the right", (700, 1500), (0, 1366), (566, 800)),
            ("too high", (60, 800), (0, 720), (0, 720)),
            ("a screen to the left", (-300, 500), (-1366, 0), (-800, 800)),
            ("a bar at the start", (10, 700), (48, 768), (48, 690)),
        ] {
            let (start, end) = window;
            assert_eq!(fitted(start, end, room.0, room.1), expected, "{name}");
        }
    }
}
