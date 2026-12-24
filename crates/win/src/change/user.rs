//! The user's own settings. The app changes them itself, without the worker.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    ptr,
};

use mend_core::{
    catalogue::TargetRule,
    contract::{Bytes, Fault, Hive, Precondition, Scope, Target, Value},
    journal::{BootId, ChangeId},
};
use windows_sys::Win32::{
    Networking::WinInet::{
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
    },
    System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
    },
};

use super::{Side, boot, fault, io_fault, last_fault};
use crate::{reg, worker::host::Agreed};

/// What the app may change.
pub enum User {}

impl Side for User {
    const SCOPE: Scope = Scope::User;

    fn boot() -> Result<BootId, Fault> {
        boot::id(HKEY_CURRENT_USER)
    }

    fn list(_: &TargetRule, _: &Path) -> Result<Vec<(Target, Value)>, Fault> {
        Ok(Vec::new())
    }

    fn read(target: &Target, _: &Path) -> Result<Value, Fault> {
        let (key, name) = own(target)?;
        let data = reg::read(HKEY_CURRENT_USER, key, name).map_err(fault)?;
        Ok(data.map_or(Value::Absent, |(kind, data)| {
            let data = Bytes(data);
            Value::Registry { kind, data }
        }))
    }

    /// The switch of the proxy is a number. Another server behind it is somebody's later choice, and
    /// switching that one on would not be an undo.
    fn read_for_undo(target: &Target, files: &Path, change: ChangeId) -> Result<Value, Fault> {
        let (key, name) = own(target)?;
        let present = Self::read(target, files)?;
        if name == SWITCH && present == off() && !is_same_proxy(key, files, change)? {
            return Ok(Value::Extended);
        }
        Ok(present)
    }

    fn replace(
        _: &Agreed<'_>,
        target: &Target,
        expected: &Value,
        value: &Value,
        files: &Path,
        change: ChangeId,
    ) -> Result<bool, Fault> {
        let (path, name) = own(target)?;
        let new = match value {
            Value::Absent => None,
            Value::Registry { kind, data } => Some((*kind, data.0.as_slice())),
            _ => return Err(Fault::Unsupported),
        };
        let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
        let key = reg::Key::open(HKEY_CURRENT_USER, path, access).map_err(fault)?;
        if Self::read(target, files)? != *expected {
            return Ok(false);
        }
        if name == SWITCH {
            if *value == off() {
                remember_proxy(path, files, change)?;
            } else if !is_same_proxy(path, files, change)? {
                return Ok(false);
            }
        }
        key.write(name, new).map_err(fault)?;
        key.flush().map_err(fault)?;
        tell_programs()?;
        Ok(true)
    }

    fn holds(condition: Precondition, _: &Target) -> Result<bool, Fault> {
        const POLICY: &str =
            r"SOFTWARE\Policies\Microsoft\Windows\CurrentVersion\Internet Settings";
        if condition != Precondition::ProxyIsPerUser {
            return Err(Fault::Unsupported);
        }
        let policy =
            reg::read(HKEY_LOCAL_MACHINE, POLICY, "ProxySettingsPerUser").map_err(fault)?;
        Ok(policy != Some((REG_DWORD, vec![0; 4])))
    }
}

const SWITCH: &str = "ProxyEnable";

fn off() -> Value {
    Value::dword(0)
}

/// The server and the hosts that bypass it, as the registry has them.
fn proxy(key: &str) -> Result<Vec<u8>, Fault> {
    let read = |name| reg::read(HKEY_CURRENT_USER, key, name).map_err(fault);
    let both = [read("ProxyServer")?, read("ProxyOverride")?];
    serde_json::to_vec(&both).map_err(|_| Fault::Unsupported)
}

/// One for each change: a newer change may have turned off another server.
fn proxy_before(files: &Path, change: ChangeId) -> PathBuf {
    if crate::mutant("1-snapshot") {
        return files.join("proxy");
    }
    files.join(format!("proxy-{}", change.0))
}

fn remember_proxy(key: &str, files: &Path, change: ChangeId) -> Result<(), Fault> {
    let proxy = proxy(key)?;
    File::create(proxy_before(files, change))
        .and_then(|mut file| {
            file.write_all(&proxy)?;
            file.sync_all()
        })
        .map_err(|e| io_fault(&e))
}

/// Whether the switch would turn on the server that was in use when this change turned it off. Not when
/// that is unknown.
fn is_same_proxy(key: &str, files: &Path, change: ChangeId) -> Result<bool, Fault> {
    if crate::mutant("r2-compare") {
        return Ok(true);
    }
    let before = fs::read(proxy_before(files, change)).unwrap_or_default();
    Ok(before == proxy(key)?)
}

fn own(target: &Target) -> Result<(&str, &str), Fault> {
    match target {
        Target::RegistryValue {
            hive: Hive::CurrentUser,
            key,
            name,
        } => Ok((key, name)),
        _ => Err(Fault::Unsupported),
    }
}

/// Running programs keep the proxy they have read until they hear of a change.
fn tell_programs() -> Result<(), Fault> {
    for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
        // SAFETY: neither option takes a handle or a buffer.
        if unsafe { InternetSetOptionW(ptr::null(), option, ptr::null(), 0) } == 0 {
            return Err(last_fault());
        }
    }
    Ok(())
}
