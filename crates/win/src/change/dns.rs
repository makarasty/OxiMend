//! DNS servers set by hand on an adapter.

use std::{mem, ptr};

use mend_core::contract::{Fault, IpFamily, Target, Value};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, WIN32_ERROR},
        NetworkManagement::IpHelper::{
            DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS_VERSION1,
            DNS_INTERFACE_SETTINGS_VERSION3, DNS_INTERFACE_SETTINGS3, DNS_SETTING_IPV6,
            DNS_SETTING_NAMESERVER,
        },
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{GUID, PCSTR, s, w},
};

use super::{adapter, check, fault, guid, last_fault, wide};
use crate::worker::{copy_text, host::Agreed};

type Get = unsafe extern "system" fn(GUID, *mut DNS_INTERFACE_SETTINGS) -> WIN32_ERROR;
type Set = unsafe extern "system" fn(GUID, *const DNS_INTERFACE_SETTINGS) -> WIN32_ERROR;
type Free = unsafe extern "system" fn(*mut DNS_INTERFACE_SETTINGS);

pub fn list() -> Result<Vec<(Target, Value)>, Fault> {
    let mut list = Vec::new();
    for adapter in adapter::all()? {
        for family in [IpFamily::V4, IpFamily::V6] {
            // One that cannot be read, or answers automatically already, has nothing to repair.
            if let Ok(present @ Value::Servers(_)) = read(&adapter, family)
                && adapter::is_automatic(&adapter, family)?
            {
                let adapter = adapter.clone();
                list.push((Target::AdapterDns { adapter, family }, present));
            }
        }
    }
    Ok(list)
}

pub fn read(adapter: &str, family: IpFamily) -> Result<Value, Fault> {
    let interface = guid(adapter)?;
    // SAFETY: the names belong to these documented types.
    let (get, free): (Get, Free) = unsafe {
        (
            mem::transmute::<Function, Get>(function(s!("GetInterfaceDnsSettings"))?),
            mem::transmute::<Function, Free>(function(s!("FreeInterfaceDnsSettings"))?),
        )
    };
    let mut settings = DNS_INTERFACE_SETTINGS3 {
        Version: DNS_INTERFACE_SETTINGS_VERSION3,
        Flags: flags(family),
        ..DNS_INTERFACE_SETTINGS3::default()
    };
    // SAFETY: a live struct that names its own version, which tells the call its size. The struct
    // starts with the fields of the first version.
    unsafe {
        let mut code = get(interface, (&raw mut settings).cast());
        if code == ERROR_INVALID_PARAMETER {
            // Windows 10 knows only the first version, and no encrypted DNS.
            settings = DNS_INTERFACE_SETTINGS3 {
                Version: DNS_INTERFACE_SETTINGS_VERSION1,
                Flags: flags(family),
                ..DNS_INTERFACE_SETTINGS3::default()
            };
            code = get(interface, (&raw mut settings).cast());
        }
        check(code)?;
        let text = |text: *const u16| {
            if text.is_null() {
                String::new()
            } else {
                copy_text(text).to_string_lossy().into_owned()
            }
        };
        let servers = text(settings.NameServer);
        let more = !text(settings.ProfileNameServer).is_empty()
            || settings.cServerProperties > 0
            || settings.cProfileServerProperties > 0;
        free((&raw mut settings).cast());
        Ok(match servers {
            _ if more => Value::Extended,
            servers if servers.is_empty() => Value::Absent,
            servers => Value::Servers(servers),
        })
    }
}

/// An empty text takes the servers away, and the adapter asks the network again. That is not
/// documented; `tests/change_system.rs` holds Windows to it.
pub fn replace(
    _: &Agreed<'_>,
    adapter: &str,
    family: IpFamily,
    expected: &Value,
    servers: &str,
) -> Result<bool, Fault> {
    let interface = guid(adapter)?;
    // SAFETY: the name belongs to this documented type.
    let set = unsafe { mem::transmute::<Function, Set>(function(s!("SetInterfaceDnsSettings"))?) };
    let mut servers = wide(servers);
    let settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: flags(family) | u64::from(DNS_SETTING_NAMESERVER),
        NameServer: servers.as_mut_ptr(),
        ..DNS_INTERFACE_SETTINGS::default()
    };
    if read(adapter, family)? != *expected {
        return Ok(false);
    }
    // SAFETY: a live struct with a zero-terminated text.
    let code = unsafe { set(interface, &raw const settings) };
    if code == 0 {
        Ok(true)
    } else {
        Err(fault(code))
    }
}

fn flags(family: IpFamily) -> u64 {
    match family {
        IpFamily::V4 => 0,
        IpFamily::V6 => DNS_SETTING_IPV6.into(),
    }
}

type Function = unsafe extern "system" fn() -> isize;

/// Looked up when needed: Windows 10 before build 19041 lacks these functions, and with a static
/// import the worker would not start there.
fn function(name: PCSTR) -> Result<Function, Fault> {
    // SAFETY: constant names, System32 only. The library is never unloaded.
    unsafe {
        let library = LoadLibraryExW(
            w!("iphlpapi.dll"),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return Err(last_fault());
        }
        GetProcAddress(library, name).ok_or_else(last_fault)
    }
}
