//! The worker's own question before a change. A program with normal rights cannot click in it.

use std::{io, mem, ptr};

use mend_core::contract::Language;
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TDF_ALLOW_DIALOG_CANCELLATION,
                TDF_CALLBACK_TIMER, TDM_CLICK_BUTTON, TDN_CREATED, TDN_TIMER,
            },
            WindowsAndMessaging::{IDCANCEL, PostMessageW, SetForegroundWindow},
        },
    },
    core::{BOOL, HRESULT, s, w},
};

use super::{size, wide};

pub const TITLE: &str = "OxiMend";
/// Id of the button that agrees.
pub const APPLY: i32 = 100;

type TaskDialog =
    unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;

/// Lists the changes and waits for an answer. Closing the window, Esc and Enter all mean no. So does
/// `stop`: once it returns true, the window closes by itself.
pub fn ask(language: Language, changes: &[String], stop: &dyn Fn() -> bool) -> io::Result<bool> {
    if changes.iter().any(|change| change.contains('\0')) {
        // Windows would show the list only up to there.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut words = match language {
        Language::En => include_str!("../../lang/consent.en.txt"),
        Language::Ru => include_str!("../../lang/consent.ru.txt"),
    }
    .lines()
    .map(wide);
    let (Some(question), Some(apply), Some(cancel)) = (words.next(), words.next(), words.next())
    else {
        return Err(io::Error::other("a text of the dialog is missing"));
    };
    let title = wide(TITLE);
    let list = wide(changes.join("\n"));
    let buttons = [(APPLY, &apply), (IDCANCEL, &cancel)].map(|(id, text)| TASKDIALOG_BUTTON {
        nButtonID: id,
        pszButtonText: text.as_ptr(),
    });
    let config = TASKDIALOGCONFIG {
        cbSize: size::<TASKDIALOGCONFIG>(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER,
        pszWindowTitle: title.as_ptr(),
        pszMainInstruction: question.as_ptr(),
        pszContent: list.as_ptr(),
        cButtons: 2,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCANCEL,
        pfCallback: Some(watch),
        lpCallbackData: ptr::from_ref(&stop).expose_provenance().cast_signed(),
        ..TASKDIALOGCONFIG::default()
    };
    let show = task_dialog()?;
    let mut pressed = 0;
    // SAFETY: the strings, buttons and `stop` outlive the call, which returns when the dialog closes.
    let result = unsafe {
        show(
            &raw const config,
            &raw mut pressed,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(pressed == APPLY && !stop())
}

/// Looked up when needed. Only version 6 of the library has the function, and only a program with our
/// manifest gets that version: a static import would keep every test from starting.
fn task_dialog() -> io::Result<TaskDialog> {
    // SAFETY: a constant name, System32 only. The library stays loaded, so the pointer stays valid, and
    // the type is the documented one.
    unsafe {
        let library = LoadLibraryExW(
            w!("comctl32.dll"),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return Err(io::Error::last_os_error());
        }
        let function = GetProcAddress(library, s!("TaskDialogIndirect"))
            .ok_or_else(io::Error::last_os_error)?;
        Ok(mem::transmute::<
            unsafe extern "system" fn() -> isize,
            TaskDialog,
        >(function))
    }
}

/// Windows calls this about five times a second while the dialog is open.
unsafe extern "system" fn watch(
    window: HWND,
    event: u32,
    _: WPARAM,
    _: LPARAM,
    stop: isize,
) -> HRESULT {
    // SAFETY: `stop` is a reference that `ask` keeps for as long as the dialog lives, and Windows passes
    // the dialog's own window.
    unsafe {
        if event == TDN_CREATED.cast_unsigned() {
            SetForegroundWindow(window);
        }
        if event == TDN_TIMER.cast_unsigned()
            && (*ptr::with_exposed_provenance::<&dyn Fn() -> bool>(stop.cast_unsigned()))()
        {
            PostMessageW(
                window,
                TDM_CLICK_BUTTON.cast_unsigned(),
                IDCANCEL as usize,
                0,
            );
        }
    }
    0
}
