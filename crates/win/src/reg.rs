//! One registry value at a time, with its type and bytes as they are. Errors are codes of Windows; the
//! probes and the repairs each have their own words for them.

use std::ptr;

use mend_core::probe::{utf16_text, utf16_units};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_MORE_DATA, WIN32_ERROR},
    System::Registry::{
        HKEY, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_VOLATILE, RegCloseKey, RegCreateKeyExW,
        RegDeleteValueW, RegFlushKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    },
};

use crate::worker::wide;

/// Larger values are not settings.
pub const LARGEST_VALUE: u32 = 1 << 20;

/// Type and data of a value.
pub type Data = (u32, Vec<u8>);

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: an open key of ours, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(code: WIN32_ERROR) -> Result<(), WIN32_ERROR> {
    if code == 0 { Ok(()) } else { Err(code) }
}

impl Key {
    /// # Safety
    /// `key` must be open, and nobody else may close it.
    pub unsafe fn from_raw(key: HKEY) -> Self {
        Self(key)
    }

    /// For calls that this module lacks. The key stays ours.
    pub fn raw(&self) -> HKEY {
        self.0
    }

    pub fn open(root: HKEY, path: &str, access: u32) -> Result<Self, WIN32_ERROR> {
        let mut key = ptr::null_mut();
        // SAFETY: a predefined key, a zero-terminated path and a live out pointer.
        check(unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, access, &raw mut key) })?;
        Ok(Self(key))
    }

    /// Opens or makes a key that lives in memory only.
    pub fn volatile(root: HKEY, path: &str) -> Result<Self, WIN32_ERROR> {
        let mut key = ptr::null_mut();
        // SAFETY: a predefined key, a zero-terminated path and a live out pointer.
        check(unsafe {
            RegCreateKeyExW(
                root,
                wide(path).as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                ptr::null(),
                &raw mut key,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(key))
    }

    /// `None` when there is no such value.
    pub fn read(&self, name: &str) -> Result<Option<Data>, WIN32_ERROR> {
        let name = wide(name);
        let mut data = vec![0; 512];
        loop {
            let (mut kind, mut size) = (0, u32::try_from(data.len()).unwrap_or(LARGEST_VALUE));
            // SAFETY: an open key, a zero-terminated name, and a buffer of the given size.
            let code = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    ptr::null(),
                    &raw mut kind,
                    data.as_mut_ptr(),
                    &raw mut size,
                )
            };
            match code {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA if grow(&mut data, size) => {}
                _ => {
                    check(code)?;
                    data.truncate(size as usize);
                    return Ok(Some((kind, data)));
                }
            }
        }
    }

    /// Writes the value, or removes it.
    pub fn write(&self, name: &str, data: Option<(u32, &[u8])>) -> Result<(), WIN32_ERROR> {
        let name = wide(name);
        // SAFETY: an open key, a zero-terminated name, and data of the given size.
        check(unsafe {
            match data {
                Some((kind, bytes)) => {
                    let size = u32::try_from(bytes.len()).map_err(|_| ERROR_INVALID_DATA)?;
                    RegSetValueExW(self.0, name.as_ptr(), 0, kind, bytes.as_ptr(), size)
                }
                None => RegDeleteValueW(self.0, name.as_ptr()),
            }
        })
    }

    /// Returns once what was written is on the disk. Windows itself writes the registry some seconds
    /// later, and the journal must not be ahead of it.
    pub fn flush(&self) -> Result<(), WIN32_ERROR> {
        // SAFETY: an open key.
        check(unsafe { RegFlushKey(self.0) })
    }
}

/// Makes room for `size` bytes and more, because another program may enlarge the value between two
/// calls. `false` when that takes more than `LARGEST_VALUE`.
pub fn grow(bytes: &mut Vec<u8>, size: u32) -> bool {
    let most = LARGEST_VALUE as usize;
    if size > LARGEST_VALUE || bytes.len() >= most {
        return false;
    }
    bytes.resize((size as usize).max(bytes.len() * 2).min(most), 0);
    true
}

/// A value by its full path. `None` also when the key is missing.
pub fn read(root: HKEY, path: &str, name: &str) -> Result<Option<Data>, WIN32_ERROR> {
    match Key::open(root, path, KEY_QUERY_VALUE) {
        Err(ERROR_FILE_NOT_FOUND) => Ok(None),
        key => key?.read(name),
    }
}

/// See `Key::flush`.
pub fn flush(root: HKEY, path: &str) -> Result<(), WIN32_ERROR> {
    Key::open(root, path, KEY_QUERY_VALUE)?.flush()
}

/// The text of a `REG_SZ` or `REG_EXPAND_SZ`, up to its first zero.
pub fn text(data: &[u8]) -> String {
    utf16_text(&utf16_units(data))
}

#[cfg(test)]
mod tests {
    use super::{LARGEST_VALUE, grow};

    #[test]
    fn a_buffer_never_passes_the_largest_value() {
        let most = LARGEST_VALUE as usize;
        for start in [512, 4096, most - 1] {
            let mut bytes = vec![0; start];
            while grow(&mut bytes, 700_000) {
                assert!(bytes.len() > start && bytes.len() <= most);
            }
            assert_eq!(bytes.len(), most);
        }
        assert!(!grow(&mut vec![0; 512], LARGEST_VALUE + 1));
    }
}
