//! The real dialog, clicked through window messages. Test programs of this crate carry the manifest of
//! the worker, which the dialog needs.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

#[path = "../../win/tests/worker_support/mod.rs"]
mod worker_support;

use std::{
    process, ptr, thread,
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
        Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN, VK_TAB},
        WindowsAndMessaging::{
            FindWindowExW, GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId, IDCANCEL,
            IsWindowVisible, PostMessageW, WM_KEYDOWN,
        },
    },
};
use worker_support::{alone, disposable};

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
    answer_about(&["one".into(), "two".into()], language, act)
}

fn answer_about(changes: &[String], language: Language, act: impl FnOnce(&Event)) -> bool {
    let gone = Event::new().unwrap();
    thread::scope(|scope| {
        let asked = scope.spawn(|| ask(language, changes, &|| gone.is_set()));
        // Closes the dialog if `act` panics, or the scope would wait for it for ever.
        let closes = Closes(&gone);
        act(&gone);
        std::mem::forget(closes);
        asked.join().unwrap().unwrap()
    })
}

struct Closes<'a>(&'a Event);

impl Drop for Closes<'_> {
    fn drop(&mut self) {
        self.0.set();
    }
}

/// Presses keys in the dialog, one after another, each in the control that has the focus by then.
fn press(keys: &[u16]) -> impl FnOnce(&Event) {
    move |_| {
        let window = dialog();
        for &key in keys {
            thread::sleep(Duration::from_millis(500));
            let mut state = GUITHREADINFO {
                cbSize: u32::try_from(size_of::<GUITHREADINFO>()).unwrap(),
                ..GUITHREADINFO::default()
            };
            // SAFETY: a window handle, a live struct that carries its size, and plain numbers.
            unsafe {
                let thread = GetWindowThreadProcessId(window, ptr::null_mut());
                GetGUIThreadInfo(thread, &raw mut state);
                assert!(!state.hwndFocus.is_null(), "no focus");
                PostMessageW(state.hwndFocus, WM_KEYDOWN, key.into(), 1);
            }
        }
    }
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
    if !disposable() {
        return;
    }
    // Two dialogs would take the focus from each other.
    let _alone = alone();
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

#[test]
fn enter_and_esc_mean_no() {
    if !disposable() {
        return;
    }
    // Two dialogs would take the focus from each other.
    let _alone = alone();
    assert!(!answer(Language::En, press(&[VK_RETURN])));
    assert!(!answer(Language::En, press(&[VK_ESCAPE])));
    // The keys do arrive: one step to the other button, and Enter is a yes.
    assert!(answer(Language::En, press(&[VK_TAB, VK_RETURN])));
}

#[test]
fn the_dialog_names_every_change() {
    if !disposable() {
        return;
    }
    // Two dialogs would take the focus from each other.
    let _alone = alone();
    let changes: Vec<String> = (1..=12).map(|n| format!("change {n} of twelve")).collect();
    let mut seen = String::new();
    answer_about(&changes, Language::En, |gone| {
        // What a screen reader gets.
        let script = format!(
            "Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
             $all = [System.Windows.Automation.Condition]::TrueCondition
             $window = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{})
             $window.FindAll('Descendants', $all) | ForEach-Object {{ $_.Current.Name }}",
            dialog().addr()
        );
        let output = process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .unwrap();
        seen = String::from_utf8_lossy(&output.stdout).into_owned();
        gone.set();
    });
    for change in &changes {
        assert!(seen.contains(change), "{change} is missing in: {seen}");
    }
    assert!(!seen.contains("change 13 of twelve"));

    // Windows would stop reading at the zero and hide what follows.
    let hidden = ["one\0".into(), "two".into()];
    assert!(ask(Language::En, &hidden, &|| true).is_err());
}
