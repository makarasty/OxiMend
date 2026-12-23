//! Alone in its binary: the rule holds for the whole process and cannot be taken back.
#![cfg(windows)]

use std::{env, fs, os::windows::ffi::OsStrExt, path::PathBuf, process, ptr};

use windows_sys::Win32::{
    Foundation::FreeLibrary,
    System::LibraryLoader::{DONT_RESOLVE_DLL_REFERENCES, LoadLibraryExW},
};

const PLANTED: &str = "oximend_planted.dll";

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        // Windows keeps a current directory from being removed.
        let _ = env::set_current_dir(env::temp_dir());
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn loads(name: &str, flags: u32) -> bool {
    let wide: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: `wide` is zero-terminated and outlives the call; the reserved handle is null as required.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), flags) };
    if module.is_null() {
        return false;
    }
    // SAFETY: the handle came from the load above and is not used again.
    unsafe { FreeLibrary(module) };
    true
}

#[test]
fn a_planted_dll_is_not_loaded() {
    let folder = Folder(env::temp_dir().join(format!("oximend-dll-{}", process::id())));
    fs::create_dir_all(&folder.0).unwrap();
    let system = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32");
    fs::copy(system.join("version.dll"), folder.0.join(PLANTED)).unwrap();
    env::set_current_dir(&folder.0).unwrap();

    assert!(
        loads(PLANTED, DONT_RESOLVE_DLL_REFERENCES),
        "without the rule the planted DLL must load, or this test proves nothing"
    );
    mend_win::dll::only_from_system32().unwrap();
    assert!(!loads(PLANTED, 0));
    assert!(loads("version.dll", 0));
}
