//! Reading the registry.

use std::ptr;

use mend_core::probe::{Refusal, utf16_text, utf16_units};
use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        REG_DWORD, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
        RegQueryInfoKeyW, RegQueryValueExW,
    },
};

use super::{check, wide};

/// Larger values are not settings.
const LARGEST_VALUE: u32 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    User,
    Machine,
    /// The view 32-bit programs get of the machine.
    Machine32,
}

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegOpenKeyExW and is closed once, here.
        unsafe { RegCloseKey(self.0) };
    }
}

pub struct Value {
    pub name: String,
    kind: u32,
    bytes: Vec<u8>,
}

impl Value {
    pub fn text(&self) -> Option<String> {
        matches!(self.kind, REG_SZ | REG_EXPAND_SZ).then(|| utf16_text(&utf16_units(&self.bytes)))
    }

    pub fn number(&self) -> Option<u32> {
        let bytes = self.bytes.as_slice().try_into().ok()?;
        (self.kind == REG_DWORD).then(|| u32::from_le_bytes(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Key {
    pub fn open(root: Root, path: &str) -> Result<Self, Refusal> {
        let (root, view) = match root {
            Root::User => (HKEY_CURRENT_USER, 0),
            Root::Machine => (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
            Root::Machine32 => (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        };
        let path = wide(path);
        let mut key = ptr::null_mut();
        // SAFETY: `path` is zero-terminated and `key` is ours to write; both outlive the call.
        let code = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ | view, &raw mut key) };
        check("RegOpenKeyEx", code)?;
        Ok(Self(key))
    }

    pub fn value(&self, name: &str) -> Result<Value, Refusal> {
        let wide_name = wide(name);
        let mut bytes = vec![0; 512];
        loop {
            let mut size = u32::try_from(bytes.len()).unwrap_or(LARGEST_VALUE);
            let mut kind = 0;
            // SAFETY: the name is zero-terminated and `size` is the true length of `bytes`.
            let code = unsafe {
                RegQueryValueExW(
                    self.0,
                    wide_name.as_ptr(),
                    ptr::null(),
                    &raw mut kind,
                    bytes.as_mut_ptr(),
                    &raw mut size,
                )
            };
            // Another program may enlarge the value between two calls, hence the loop.
            if code == ERROR_MORE_DATA && size <= LARGEST_VALUE {
                bytes.resize((size as usize).max(bytes.len() * 2), 0);
                continue;
            }
            check("RegQueryValueEx", code)?;
            bytes.truncate(size as usize);
            return Ok(Value {
                name: name.into(),
                kind,
                bytes,
            });
        }
    }

    /// The first `most` values, and whether there were more.
    pub fn values(&self, most: usize) -> Result<(Vec<Value>, bool), Refusal> {
        let mut values = Vec::new();
        for index in 0.. {
            // A value name has at most 16,383 characters.
            let mut name = vec![0; 16_384];
            let mut length = 16_384;
            // SAFETY: `length` is the true size of `name`; the data pointers may be null.
            let code = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &raw mut length,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if code == ERROR_NO_MORE_ITEMS {
                break;
            }
            check("RegEnumValue", code)?;
            if values.len() == most {
                return Ok((values, true));
            }
            values.push(self.value(&utf16_text(&name))?);
        }
        Ok((values, false))
    }

    pub fn subkeys(&self) -> Result<u32, Refusal> {
        let mut count = 0;
        // SAFETY: every pointer but the count may be null.
        let code = unsafe {
            RegQueryInfoKeyW(
                self.0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
                &raw mut count,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        check("RegQueryInfoKey", code)?;
        Ok(count)
    }
}
