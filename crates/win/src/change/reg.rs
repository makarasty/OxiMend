//! One registry value at a time, with its type and bytes as they are.

use std::ptr;

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA},
    System::Registry::{
        HKEY, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_VOLATILE, RegCloseKey, RegCreateKeyExW,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    },
};

use super::{check, fault, wide};
use mend_core::contract::Fault;

/// Larger values are not settings.
const LARGEST: u32 = 1 << 20;

/// Type and data of a value.
pub type Data = (u32, Vec<u8>);

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: an open key of ours, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    /// # Safety
    /// `key` must be open, and nobody else may close it.
    pub unsafe fn from_raw(key: HKEY) -> Self {
        Self(key)
    }

    /// `None` when there is no such key.
    pub fn open(root: HKEY, path: &str, write: bool) -> Result<Option<Self>, Fault> {
        let access = KEY_QUERY_VALUE | if write { KEY_SET_VALUE } else { 0 };
        let mut key = ptr::null_mut();
        // SAFETY: a predefined key, a zero-terminated path and a live out pointer.
        let code = unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, access, &raw mut key) };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        Ok(Some(Self(key)))
    }

    /// Opens or makes a key that lives in memory only.
    pub fn volatile(root: HKEY, path: &str) -> Result<Self, Fault> {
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
    pub fn read(&self, name: &str) -> Result<Option<Data>, Fault> {
        let name = wide(name);
        let mut data = vec![0; 1024];
        loop {
            let (mut kind, mut size) = (0, u32::try_from(data.len()).unwrap_or(LARGEST));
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
                // The value may grow again before the next try.
                ERROR_MORE_DATA if size <= LARGEST => data.resize(size as usize, 0),
                _ => {
                    check(code)?;
                    data.truncate(size as usize);
                    return Ok(Some((kind, data)));
                }
            }
        }
    }

    /// Writes the value, or removes it.
    pub fn write(&self, name: &str, data: Option<(u32, &[u8])>) -> Result<(), Fault> {
        let name = wide(name);
        // SAFETY: an open key, a zero-terminated name, and data of the given size.
        let code = unsafe {
            match data {
                Some((kind, bytes)) => {
                    let size = u32::try_from(bytes.len()).map_err(|_| Fault::Unsupported)?;
                    RegSetValueExW(self.0, name.as_ptr(), 0, kind, bytes.as_ptr(), size)
                }
                None => RegDeleteValueW(self.0, name.as_ptr()),
            }
        };
        if code == 0 { Ok(()) } else { Err(fault(code)) }
    }
}

/// A value by its full path. `None` also when the key is missing.
pub fn read(root: HKEY, path: &str, name: &str) -> Result<Option<Data>, Fault> {
    Key::open(root, path, false)?.map_or(Ok(None), |key| key.read(name))
}

/// The text of a `REG_SZ` or `REG_EXPAND_SZ`, up to its first zero.
pub fn text(data: &[u8]) -> String {
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&unit| u16::from_le_bytes(unit))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}
