//! Accounts as SID strings, and security descriptors made from text.

use std::{
    io,
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    ptr,
};

use windows_sys::{
    Win32::{
        Foundation::{ERROR_NOT_ALL_ASSIGNED, LUID, LocalFree},
        Security::{
            AdjustTokenPrivileges,
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, PSECURITY_DESCRIPTOR,
            SE_BACKUP_NAME, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, SECURITY_ATTRIBUTES,
            TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::PCWSTR,
};

use super::{copy_text, size, wide};

/// SID of the account this process runs as.
pub fn current_user() -> io::Result<String> {
    let mut token = ptr::null_mut();
    // SAFETY: the process pseudo-handle is always valid and `token` is a live out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above succeeded, so the handle is ours.
    token_user(unsafe { OwnedHandle::from_raw_handle(token) }.as_handle())
}

/// SID of the account behind a token.
pub fn token_user(token: BorrowedHandle<'_>) -> io::Result<String> {
    // A TOKEN_USER and the longest SID fit in 88 bytes; u64 keeps the struct aligned.
    let mut buffer = [0u64; 16];
    let mut length = 0;
    // SAFETY: the buffer is 128 bytes long and lives across the call.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            128,
            &raw mut length,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut text = ptr::null_mut();
    // SAFETY: the call above wrote a TOKEN_USER whose SID points into the live buffer.
    if unsafe {
        ConvertSidToStringSidW(
            (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            &raw mut text,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a zero-terminated string from LocalAlloc, copied before it is freed.
    unsafe {
        let sid = copy_text(text);
        LocalFree(text.cast());
        Ok(sid.to_string_lossy().into_owned())
    }
}

/// Local, domain and Entra accounts only. The SID arrives as an argument and ends up in an access
/// list, where a short alias such as `WD` would let everybody in.
pub fn is_account(sid: &str) -> bool {
    ["S-1-5-21-", "S-1-12-1-"].iter().any(|prefix| {
        sid.strip_prefix(prefix).is_some_and(|rest| {
            rest.split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

/// Runs `act` with the privileges that let an administrator open any file, for calls that ask for it
/// with `FILE_FLAG_BACKUP_SEMANTICS`. They are off at the start of an elevated process.
pub(super) fn past_access_lists<T>(act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let _read = Privilege::enable(SE_BACKUP_NAME)?;
    let _write = Privilege::enable(SE_RESTORE_NAME)?;
    act()
}

/// A privilege of this process that is on while this lives, and as it was before afterwards.
struct Privilege {
    token: OwnedHandle,
    before: TOKEN_PRIVILEGES,
}

impl Privilege {
    fn enable(name: PCWSTR) -> io::Result<Self> {
        let mut token = ptr::null_mut();
        let mut before = TOKEN_PRIVILEGES::default();
        let mut length = 0;
        let mut wanted = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: LUID::default(),
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: a constant name, the always valid pseudo-handle of the process, and live structs.
        // The token becomes ours as soon as it is open.
        unsafe {
            if LookupPrivilegeValueW(ptr::null(), name, &raw mut wanted.Privileges[0].Luid) == 0 {
                return Err(io::Error::last_os_error());
            }
            let rights = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
            if OpenProcessToken(GetCurrentProcess(), rights, &raw mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = OwnedHandle::from_raw_handle(token);
            let adjusted = AdjustTokenPrivileges(
                token.as_raw_handle(),
                0,
                &raw const wanted,
                size::<TOKEN_PRIVILEGES>(),
                &raw mut before,
                &raw mut length,
            );
            // The call also succeeds when the account does not have the privilege.
            let error = io::Error::last_os_error();
            if adjusted == 0 || error.raw_os_error() == Some(ERROR_NOT_ALL_ASSIGNED.cast_signed()) {
                return Err(error);
            }
            Ok(Self { token, before })
        }
    }
}

impl Drop for Privilege {
    fn drop(&mut self) {
        // SAFETY: an open token and the state that Windows wrote; it lists nothing if nothing changed.
        unsafe {
            AdjustTokenPrivileges(
                self.token.as_raw_handle(),
                0,
                &raw const self.before,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
    }
}

/// A security descriptor written in SDDL.
pub(super) struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    pub(super) fn new(sddl: &str) -> io::Result<Self> {
        let mut descriptor = ptr::null_mut();
        // SAFETY: the text is zero-terminated and `descriptor` is a live out pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    /// Valid only while `self` lives.
    pub(super) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size::<SECURITY_ATTRIBUTES>(),
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion with LocalAlloc and never handed out as owned.
        unsafe { LocalFree(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Security::{PRIVILEGE_SET, PrivilegeCheck, SE_CREATE_TOKEN_NAME};

    use super::*;

    fn is_on(privilege: &Privilege) -> bool {
        let mut wanted = PRIVILEGE_SET {
            PrivilegeCount: 1,
            ..PRIVILEGE_SET::default()
        };
        let mut on = 0;
        // SAFETY: a constant name, an open token and live structs.
        let ok = unsafe {
            LookupPrivilegeValueW(
                ptr::null(),
                SE_BACKUP_NAME,
                &raw mut wanted.Privilege[0].Luid,
            ) != 0
                && PrivilegeCheck(
                    privilege.token.as_raw_handle(),
                    &raw mut wanted,
                    &raw mut on,
                ) != 0
        };
        assert!(ok, "{}", io::Error::last_os_error());
        on != 0
    }

    #[test]
    fn a_privilege_is_put_back_and_a_missing_one_is_an_error() {
        if std::env::var_os("OXIMEND_DISPOSABLE").is_none() {
            assert!(std::env::var_os("CI").is_none());
            return;
        }
        // Not even an administrator has this one.
        assert!(Privilege::enable(SE_CREATE_TOKEN_NAME).is_err());

        let mut first = Privilege::enable(SE_BACKUP_NAME).unwrap();
        // From here on "before" means off, whatever this process started with.
        first.before.PrivilegeCount = 1;
        first.before.Privileges[0].Attributes = 0;
        // SAFETY: a constant name and a live struct.
        let found = unsafe {
            LookupPrivilegeValueW(
                ptr::null(),
                SE_BACKUP_NAME,
                &raw mut first.before.Privileges[0].Luid,
            )
        };
        assert!(found != 0 && is_on(&first));
        drop(Privilege::enable(SE_BACKUP_NAME).unwrap());
        assert!(is_on(&first), "it was on before, so it stays on");

        drop(first);
        let restore = Privilege::enable(SE_RESTORE_NAME).unwrap();
        assert!(!is_on(&restore));
        past_access_lists(|| {
            assert!(is_on(&restore));
            Ok(())
        })
        .unwrap();
        assert!(!is_on(&restore));
    }
}
