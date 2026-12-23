//! Finds the dialog of a process and clicks in it through window messages.
#![allow(dead_code, reason = "each test file uses a part")]

use std::{
    ptr, thread,
    time::{Duration, Instant},
};

use mend_win::worker::dialog::TITLE;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Controls::TDM_CLICK_BUTTON,
        WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW,
        },
    },
};

/// The visible dialog of a process.
pub fn dialog_of(process: u32) -> HWND {
    let title: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
    let started = Instant::now();
    loop {
        assert!(started.elapsed() < Duration::from_secs(20), "no dialog");
        let mut window = ptr::null_mut();
        loop {
            // SAFETY: a zero-terminated title and the last window found, or null to begin with.
            window = unsafe { FindWindowExW(ptr::null_mut(), window, ptr::null(), title.as_ptr()) };
            if window.is_null() {
                break;
            }
            let mut owner = 0;
            // SAFETY: a window handle, which may be stale, and a live out pointer.
            let visible = unsafe {
                GetWindowThreadProcessId(window, &raw mut owner);
                IsWindowVisible(window) != 0
            };
            if visible && owner == process {
                return window;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

pub fn click_in(window: HWND, button: i32) {
    // SAFETY: a message with plain numbers.
    unsafe {
        PostMessageW(
            window,
            TDM_CLICK_BUTTON.cast_unsigned(),
            usize::try_from(button).unwrap(),
            0,
        )
    };
}

/// Agrees to the question that `process` asks, and waits until its window is gone.
pub fn agree(process: u32) {
    let window = dialog_of(process);
    click_in(window, mend_win::worker::dialog::APPLY);
    // SAFETY: takes any value and only looks.
    while unsafe { IsWindow(window) } != 0 {
        thread::sleep(Duration::from_millis(20));
    }
}
