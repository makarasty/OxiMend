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
    kind: u32,
    bytes: Vec<u8>,
}

/// A value found by walking through a key.
pub struct Listed {
    /// As it is, zeros included.
    pub name: String,
    /// `None` when it is larger than `LARGEST_VALUE`.
    pub data: Option<Value>,
}

impl Value {
    pub fn text(&self) -> Option<String> {
        self.is_text()
            .then(|| utf16_text(&utf16_units(&self.bytes)))
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, REG_SZ | REG_EXPAND_SZ)
    }

    pub fn number(&self) -> Option<u32> {
        let bytes = self.bytes.as_slice().try_into().ok()?;
        (self.kind == REG_DWORD).then(|| u32::from_le_bytes(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Makes room for `size` bytes and more, because another program may enlarge the value between two
/// calls. `false` when that takes more than `LARGEST_VALUE`.
fn grow(bytes: &mut Vec<u8>, size: u32) -> bool {
    let most = LARGEST_VALUE as usize;
    if size > LARGEST_VALUE || bytes.len() >= most {
        return false;
    }
    bytes.resize((size as usize).max(bytes.len() * 2).min(most), 0);
    true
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
            if code == ERROR_MORE_DATA && grow(&mut bytes, size) {
                continue;
            }
            check("RegQueryValueEx", code)?;
            bytes.truncate(size as usize);
            return Ok(Value { kind, bytes });
        }
    }

    /// The first `most` values, and whether anything is missing. A value too large to read stays in
    /// the list without its data.
    pub fn values(&self, most: usize) -> Result<(Vec<Listed>, bool), Refusal> {
        let mut values = Vec::new();
        let mut missing = false;
        let mut bytes = vec![0; 4096];
        for index in 0.. {
            let listed = match self.value_at(index, &mut bytes) {
                Ok(Some(listed)) => listed,
                Ok(None) => return Ok((values, missing)),
                Err(refusal) if values.is_empty() => return Err(refusal),
                // The key was deleted under way.
                Err(_) => break,
            };
            if values.len() == most {
                break;
            }
            missing |= listed.data.is_none();
            values.push(listed);
        }
        Ok((values, true))
    }

    /// `None` past the last value. Name and data come from one call: asking for the data by name
    /// would miss a value deleted in between and any whose name holds a zero.
    fn value_at(&self, index: u32, bytes: &mut Vec<u8>) -> Result<Option<Listed>, Refusal> {
        loop {
            // A value name has at most 16,383 characters.
            let mut name = vec![0; 16_384];
            let mut length = 16_384;
            let mut size = u32::try_from(bytes.len()).unwrap_or(LARGEST_VALUE);
            let mut kind = 0;
            // SAFETY: `length` and `size` are the true sizes of the two buffers.
            let mut code = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &raw mut length,
                    ptr::null(),
                    &raw mut kind,
                    bytes.as_mut_ptr(),
                    &raw mut size,
                )
            };
            if code == ERROR_MORE_DATA && grow(bytes, size) {
                continue;
            }
            let too_large = code == ERROR_MORE_DATA;
            if too_large {
                length = 16_384;
                // SAFETY: as above; the pointers to data may be null.
                code = unsafe {
                    RegEnumValueW(
                        self.0,
                        index,
                        name.as_mut_ptr(),
                        &raw mut length,
                        ptr::null(),
                        &raw mut kind,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    )
                };
            }
            if code == ERROR_NO_MORE_ITEMS {
                return Ok(None);
            }
            check("RegEnumValue", code)?;
            name.truncate(length as usize);
            return Ok(Some(Listed {
                name: String::from_utf16_lossy(&name),
                data: (!too_large).then(|| Value {
                    kind,
                    bytes: bytes[..size as usize].to_vec(),
                }),
            }));
        }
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
