//! The boundary between the app and its administrator half. ARCHITECTURE "Pipe" and "Files".

pub mod account;
pub mod client;
pub mod dialog;
pub mod folder;
pub mod harden;
pub mod host;
pub mod message;
pub mod pipe;

use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
};

use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};

pub(crate) fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Size of a Windows struct, as most calls want it.
#[allow(
    clippy::cast_possible_truncation,
    reason = "no struct here is near 4 GiB"
)]
pub(crate) const fn size<T>() -> u32 {
    size_of::<T>() as u32
}

/// # Safety
/// `text` must point to a zero-terminated string.
pub(crate) unsafe fn copy_text(text: *const u16) -> OsString {
    let mut length = 0;
    // SAFETY: nothing past the terminating zero is read, as the caller promises there is one.
    unsafe {
        while *text.add(length) != 0 {
            length += 1;
        }
        OsString::from_wide(std::slice::from_raw_parts(text, length))
    }
}

pub(crate) fn refused(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

pub(crate) fn random() -> io::Result<u128> {
    let mut bytes = [0u8; 16];
    // SAFETY: the buffer is 16 bytes long and lives across the call; the system generator needs no handle.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!("no random numbers: {status:#x}")));
    }
    Ok(u128::from_ne_bytes(bytes))
}
