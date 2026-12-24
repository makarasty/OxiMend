//! The code that changes Windows and puts it back. One file per kind of target.
//!
//! A write takes an `Agreed`, which only the user's answer makes, and names the value it expects.

mod adapter;
mod boot;
mod desk;
mod dns;
mod hosts;
mod store;
mod text;
mod tool;
mod user;
mod winhttp;

pub use boot::KEY as BOOT_KEY;
pub(crate) use boot::now as boot_now;

use std::{
    io,
    marker::PhantomData,
    path::{Path, PathBuf},
};

use mend_core::{
    catalogue::TargetRule,
    contract::{Fault, Precondition, Scope, Target, Value},
    journal::{BootId, ChangeId},
    machine::Machine,
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED, ERROR_FILE_NOT_FOUND,
            ERROR_GEN_FAILURE, ERROR_NO_SUCH_DEVINST, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED,
            ERROR_PATH_NOT_FOUND, ERROR_PROC_NOT_FOUND, ERROR_TIMEOUT, WAIT_TIMEOUT,
        },
        System::{
            Registry::HKEY_LOCAL_MACHINE,
            SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW},
        },
    },
    core::GUID,
};

pub(crate) use adapter::alias;
pub use desk::{Desk, Front, Window, serve};
pub use store::JournalFile;
pub use user::User;

use crate::worker::{host::Agreed, wide};

/// The half of the catalogue that one process may change. `files` is its folder for what a record of the
/// journal has no room for.
pub trait Side {
    const SCOPE: Scope;

    fn boot() -> Result<BootId, Fault>;
    /// What a rule without one fixed target covers on this PC, with the present values.
    fn list(rule: &TargetRule, files: &Path) -> Result<Vec<(Target, Value)>, Fault>;
    fn read(target: &Target, files: &Path) -> Result<Value, Fault>;
    /// The present value, or why the old one cannot be put back over it.
    fn read_for_undo(target: &Target, files: &Path, _change: ChangeId) -> Result<Value, Fault> {
        Self::read(target, files)
    }
    /// Returns once the new value is on the disk: the journal must not be ahead of Windows.
    fn replace(
        agreed: &Agreed<'_>,
        target: &Target,
        expected: &Value,
        value: &Value,
        files: &Path,
        change: ChangeId,
    ) -> Result<bool, Fault>;
    fn holds(condition: Precondition, target: &Target) -> Result<bool, Fault>;
    /// Whether something that an earlier change started is still changing Windows.
    fn is_busy() -> bool {
        false
    }
}

/// This PC, for the rules.
pub struct Pc<'a, S> {
    /// Without it nothing is written.
    agreed: Option<(&'a Agreed<'a>, ChangeId)>,
    files: &'a Path,
    undo: Option<ChangeId>,
    side: PhantomData<S>,
}

impl<'a, S: Side> Pc<'a, S> {
    /// For looking only: every write fails.
    pub fn look(files: &'a Path) -> Self {
        Self {
            agreed: None,
            files,
            undo: None,
            side: PhantomData,
        }
    }

    /// For the writes of one change, or of its undo.
    pub fn change(agreed: &'a Agreed<'a>, files: &'a Path, change: ChangeId) -> Self {
        Self {
            agreed: Some((agreed, change)),
            ..Self::look(files)
        }
    }

    #[must_use]
    pub fn for_undo(self, change: ChangeId) -> Self {
        let undo = Some(change);
        Self { undo, ..self }
    }
}

impl<S: Side> Machine for Pc<'_, S> {
    fn read(&mut self, target: &Target) -> Result<Value, Fault> {
        if let Some(change) = self.undo {
            S::read_for_undo(target, self.files, change)
        } else {
            S::read(target, self.files)
        }
    }

    fn replace(&mut self, target: &Target, expected: &Value, value: &Value) -> Result<bool, Fault> {
        let (agreed, change) = self.agreed.ok_or(Fault::AccessDenied)?;
        S::replace(agreed, target, expected, value, self.files, change)
    }

    fn holds(&mut self, condition: Precondition, target: &Target) -> Result<bool, Fault> {
        S::holds(condition, target)
    }
}

/// What the worker may change.
pub enum System {}

impl Side for System {
    const SCOPE: Scope = Scope::System;

    fn boot() -> Result<BootId, Fault> {
        boot::id(HKEY_LOCAL_MACHINE)
    }

    fn list(rule: &TargetRule, files: &Path) -> Result<Vec<(Target, Value)>, Fault> {
        match rule {
            TargetRule::HostsLine => hosts::list(files),
            TargetRule::AdapterDns => dns::list(),
            TargetRule::Adapter => adapter::list(),
            _ => Ok(Vec::new()),
        }
    }

    fn read(target: &Target, files: &Path) -> Result<Value, Fault> {
        match target {
            Target::HostsLine { line } => hosts::read(*line, files),
            Target::AdapterDns { adapter, family } => dns::read(adapter, *family),
            Target::Adapter { adapter } => adapter::read(adapter),
            Target::WinHttpProxy => winhttp::read(),
            Target::DnsCache | Target::WinsockCatalog => Ok(Value::Unknown),
            Target::RegistryValue { .. } => Err(Fault::Unsupported),
        }
    }

    fn replace(
        agreed: &Agreed<'_>,
        target: &Target,
        expected: &Value,
        value: &Value,
        files: &Path,
        change: ChangeId,
    ) -> Result<bool, Fault> {
        match (target, value) {
            (Target::HostsLine { line }, Value::Line(new)) => {
                hosts::replace(agreed, *line, expected, &new.0, files, change)
            }
            (Target::AdapterDns { adapter, family }, Value::Absent) => {
                dns::replace(agreed, adapter, *family, expected, "")
            }
            (Target::AdapterDns { adapter, family }, Value::Servers(servers)) => {
                dns::replace(agreed, adapter, *family, expected, servers)
            }
            (Target::Adapter { adapter }, Value::Done) => {
                adapter::restart(agreed, adapter, expected)
            }
            (Target::WinHttpProxy, Value::Absent) => winhttp::replace(agreed, expected, None),
            (Target::WinHttpProxy, Value::Proxy { server, bypass }) => {
                winhttp::replace(agreed, expected, Some((server.as_str(), bypass.as_deref())))
            }
            (Target::DnsCache, Value::Done) => tool::flush_dns_cache(agreed).map(|()| true),
            (Target::WinsockCatalog, Value::Done) => tool::reset_winsock(agreed).map(|()| true),
            _ => Err(Fault::Unsupported),
        }
    }

    fn holds(condition: Precondition, target: &Target) -> Result<bool, Fault> {
        match (condition, target) {
            (Precondition::AddressIsAutomatic, Target::AdapterDns { adapter, family }) => {
                adapter::is_automatic(adapter, *family)
            }
            (Precondition::HostsIsWritable, Target::HostsLine { .. }) => {
                hosts::is_writable(hosts::MARK)
            }
            _ => Err(Fault::Unsupported),
        }
    }

    fn is_busy() -> bool {
        tool::is_running()
    }
}

fn fault(code: u32) -> Fault {
    match code {
        ERROR_ACCESS_DENIED => Fault::AccessDenied,
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_NOT_FOUND | ERROR_NO_SUCH_DEVINST => {
            Fault::Gone
        }
        ERROR_TIMEOUT | WAIT_TIMEOUT => Fault::Timeout,
        ERROR_NOT_SUPPORTED | ERROR_CALL_NOT_IMPLEMENTED | ERROR_PROC_NOT_FOUND => {
            Fault::Unsupported
        }
        _ => Fault::Os(code),
    }
}

/// For calls that return their error.
fn check(code: u32) -> Result<(), Fault> {
    if code == 0 { Ok(()) } else { Err(fault(code)) }
}

fn io_fault(error: &io::Error) -> Fault {
    fault(
        error
            .raw_os_error()
            .map_or(ERROR_GEN_FAILURE, i32::cast_unsigned),
    )
}

fn last_fault() -> Fault {
    io_fault(&io::Error::last_os_error())
}

/// `System32`. Not from the environment, which the user can set for the worker too.
fn system_folder() -> Result<PathBuf, Fault> {
    folder_from(|buffer, length| {
        // SAFETY: the buffer is as long as the call is told.
        unsafe { GetSystemDirectoryW(buffer, length) }
    })
}

/// The `%SystemRoot%` folder.
fn windows_folder() -> Result<PathBuf, Fault> {
    folder_from(|buffer, length| {
        // SAFETY: the buffer is as long as the call is told.
        unsafe { GetSystemWindowsDirectoryW(buffer, length) }
    })
}

fn folder_from(ask: impl FnOnce(*mut u16, u32) -> u32) -> Result<PathBuf, Fault> {
    let mut buffer = [0u16; 260];
    let length = ask(buffer.as_mut_ptr(), 260) as usize;
    match buffer.get(..length) {
        Some(path) if length > 0 => Ok(String::from_utf16_lossy(path).into()),
        _ => Err(last_fault()),
    }
}

/// An adapter as the contract names it: a GUID in braces.
fn guid(text: &str) -> Result<GUID, Fault> {
    let digits = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .filter(|inner| inner.len() == 36)
        .map(|inner| inner.replace('-', ""))
        .filter(|digits| digits.len() == 32);
    digits
        .and_then(|digits| u128::from_str_radix(&digits, 16).ok())
        .map(GUID::from_u128)
        .ok_or(Fault::Gone)
}
