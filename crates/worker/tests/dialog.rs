//! The real dialog, clicked through window messages. Test programs of this crate carry the manifest of
//! the worker, which the dialog needs.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

use std::{
    env, process, ptr, thread,
    time::{Duration, Instant},
};

use mend_win::worker::{
    dialog::{APPLY, TITLE, ask},
    harden,
    message::Language,
    pipe::Event,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Controls::TDM_CLICK_BUTTON,
        WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, IDCANCEL, IsWindowVisible, PostMessageW,
        },
    },
};

/// The visible dialog of this process.
fn dialog() -> HWND {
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
            if visible && owner == process::id() {
                return window;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Opens the dialog, does `act` to it and returns the answer.
fn answer(language: Language, act: impl FnOnce(&Event)) -> bool {
    let gone = Event::new().unwrap();
    thread::scope(|scope| {
        let asked = scope.spawn(|| ask(language, &["one".into(), "two".into()], &gone));
        act(&gone);
        asked.join().unwrap().unwrap()
    })
}

fn click(button: i32) -> impl FnOnce(&Event) {
    move |_| {
        let window = dialog();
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
}

#[test]
fn only_the_button_that_agrees_is_a_yes() {
    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        assert!(
            env::var_os("CI").is_none(),
            "CI must set OXIMEND_DISPOSABLE"
        );
        return;
    }
    // The dialog has to live with the rules of the worker.
    harden::apply().unwrap();
    for language in [Language::En, Language::Ru] {
        assert!(answer(language, click(APPLY)));
        assert!(!answer(language, click(IDCANCEL)));
    }
    let closed_with_the_app = answer(Language::En, |gone| {
        dialog();
        thread::sleep(Duration::from_secs(1));
        dialog();
        gone.set();
    });
    assert!(!closed_with_the_app);
}
