//! The user's own settings. The app changes them itself, without the worker.

use std::ptr;

use mend_core::{
    catalogue::TargetRule,
    contract::{Bytes, Fault, Hive, Precondition, Scope, Target, Value},
    journal::BootId,
};
use windows_sys::Win32::{
    Networking::WinInet::{
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
    },
    System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD},
};

use super::{Side, boot, last_fault, reg};
use crate::worker::host::Agreed;

/// What the app may change.
pub enum User {}

impl Side for User {
    const SCOPE: Scope = Scope::User;

    fn boot() -> Result<BootId, Fault> {
        boot::id(HKEY_CURRENT_USER)
    }

    fn list(_: &TargetRule) -> Result<Vec<(Target, Value)>, Fault> {
        Ok(Vec::new())
    }

    fn read(target: &Target) -> Result<Value, Fault> {
        let (key, name) = own(target)?;
        let data = reg::read(HKEY_CURRENT_USER, key, name)?;
        Ok(data.map_or(Value::Absent, |(kind, data)| {
            let data = Bytes(data);
            Value::Registry { kind, data }
        }))
    }

    fn replace(
        _: &Agreed<'_>,
        target: &Target,
        expected: &Value,
        value: &Value,
    ) -> Result<bool, Fault> {
        let (path, name) = own(target)?;
        let new = match value {
            Value::Absent => None,
            Value::Registry { kind, data } => Some((*kind, data.0.as_slice())),
            _ => return Err(Fault::Unsupported),
        };
        let key = reg::Key::open(HKEY_CURRENT_USER, path, true)?.ok_or(Fault::Gone)?;
        if Self::read(target)? != *expected {
            return Ok(false);
        }
        key.write(name, new)?;
        tell_programs()?;
        Ok(true)
    }

    fn holds(condition: Precondition, _: &Target) -> Result<bool, Fault> {
        const POLICY: &str =
            r"SOFTWARE\Policies\Microsoft\Windows\CurrentVersion\Internet Settings";
        if condition != Precondition::ProxyIsPerUser {
            return Err(Fault::Unsupported);
        }
        let policy = reg::read(HKEY_LOCAL_MACHINE, POLICY, "ProxySettingsPerUser")?;
        Ok(policy != Some((REG_DWORD, vec![0; 4])))
    }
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
