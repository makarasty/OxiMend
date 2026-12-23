//! Where DLLs may come from.

use std::io;

use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

/// Limits every later load by name to System32. Call it before anything else in `main`: the exe may
/// sit in Downloads, beside a DLL somebody planted there.
pub fn only_from_system32() -> io::Result<()> {
    // SAFETY: takes a flag by value and touches no memory of ours.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
