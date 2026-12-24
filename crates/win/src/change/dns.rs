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
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Registry::HKEY_LOCAL_MACHINE,
        },
    },
    core::{GUID, PCSTR, s, w},
};

use super::{adapter, check, fault, guid, last_fault, wide};
use crate::{
    reg,
    worker::{copy_text, host::Agreed},
};

type Get = unsafe extern "system" fn(GUID, *mut DNS_INTERFACE_SETTINGS) -> WIN32_ERROR;
type Set = unsafe extern "system" fn(GUID, *const DNS_INTERFACE_SETTINGS) -> WIN32_ERROR;
type Free = unsafe extern "system" fn(*mut DNS_INTERFACE_SETTINGS);

pub fn list() -> Result<Vec<(Target, Value)>, Fault> {
    let adapters = adapter::all()?;
    let places = adapters
        .iter()
        .flat_map(|adapter| [(adapter, IpFamily::V4), (adapter, IpFamily::V6)]);
    gather(places, |(adapter, family)| {
        // One that answers automatically already has nothing to repair.
        let present = read(adapter, family)?;
        if !matches!(present, Value::Servers(_)) || !adapter::is_automatic(adapter, family)? {
            return Ok(None);
        }
        let adapter = adapter.clone();
        Ok(Some((Target::AdapterDns { adapter, family }, present)))
    })
}

/// Everything that `look` finds. A place it cannot read, such as IPv6 on an adapter without it, costs
/// only itself; an error is the answer when no place could be read.
fn gather<P, T>(
    places: impl Iterator<Item = P>,
    look: impl Fn(P) -> Result<Option<T>, Fault>,
) -> Result<Vec<T>, Fault> {
    let (mut found, mut read, mut first) = (Vec::new(), false, None);
    for place in places {
        match look(place) {
            Ok(one) => {
                read = true;
                found.extend(one);
            }
            Err(fault) => first = first.or(Some(fault)),
        }
    }
    match first {
        Some(fault) if !read => Err(fault),
        _ => Ok(found),
    }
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
    check(code)?;
    let service = match family {
        IpFamily::V4 => "Tcpip",
        IpFamily::V6 => "Tcpip6",
    };
    let key =
        format!(r"SYSTEM\CurrentControlSet\Services\{service}\Parameters\Interfaces\{adapter}");
    reg::flush(HKEY_LOCAL_MACHINE, &key).map_err(fault)?;
    Ok(true)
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

#[cfg(test)]
mod tests {
    use mend_core::contract::Fault;

    use super::gather;

    #[test]
    fn a_place_that_cannot_be_read_hides_no_other() {
        let look = |place: Result<Option<u8>, Fault>| place;
        let list = |places: &[Result<Option<u8>, Fault>]| gather(places.iter().copied(), look);
        let (gone, denied) = (Err(Fault::Gone), Err(Fault::AccessDenied));
        assert_eq!(
            list(&[gone, Ok(Some(1)), denied, Ok(Some(2))]),
            Ok(vec![1, 2])
        );
        assert_eq!(list(&[gone, Ok(None)]), Ok(vec![]));
        assert_eq!(list(&[gone, denied]), Err(Fault::Gone));
        assert_eq!(list(&[]), Ok(vec![]));
    }
}
