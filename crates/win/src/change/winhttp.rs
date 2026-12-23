//! The proxy that Windows services use.

use std::ptr;

use mend_core::contract::{Fault, Value};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_PROXY_INFO,
        WinHttpGetDefaultProxyConfiguration, WinHttpSetDefaultProxyConfiguration,
    },
    System::Registry::HKEY_LOCAL_MACHINE,
};

use super::{fault, last_fault, wide};
use crate::{
    reg,
    worker::{copy_text, host::Agreed},
};

/// Where Windows keeps the setting: for programs of 64 and of 32 bits.
const VIEWS: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections",
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Internet Settings\Connections",
];

pub fn read() -> Result<Value, Fault> {
    // A script or automatic detection set with `netsh winhttp set advproxy` is kept elsewhere, and our
    // write does not touch it. But the write covers both views, so undo could not bring back two that
    // differ, nor flags that the documented call does not know.
    let (wide, narrow) = (stored(VIEWS[0])?, stored(VIEWS[1])?);
    if wide != narrow || wide.is_some_and(|setting| setting[0] != DIRECT | NAMED) {
        return Ok(Value::Extended);
    }
    let mut info = WINHTTP_PROXY_INFO::default();
    // SAFETY: a live struct for the call to fill.
    if unsafe { WinHttpGetDefaultProxyConfiguration(&raw mut info) } == 0 {
        return Err(last_fault());
    }
    // SAFETY: after a success each string is null or ours, and each is taken once.
    let (server, bypass) = unsafe { (take(info.lpszProxy), take(info.lpszProxyBypass)) };
    Ok(match server {
        Some(server) if info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY => {
            Value::Proxy { server, bypass }
        }
        _ => Value::Absent,
    })
}

const DIRECT: u8 = 1;
const NAMED: u8 = 2;

/// The flags of a view, the server and the bypass list, or `None` for direct access. Before them come
/// four bytes for the version of the format and four that are zero.
fn stored(view: &str) -> Result<Option<Vec<u8>>, Fault> {
    let data = reg::read(HKEY_LOCAL_MACHINE, view, "WinHttpSettings").map_err(fault)?;
    Ok(data
        .and_then(|(_, data)| data.get(8..).map(<[u8]>::to_vec))
        .filter(|setting| setting.first().is_some_and(|&flags| flags != DIRECT)))
}

/// `None` for no proxy, else the server and the list of hosts that bypass it.
pub fn replace(
    _: &Agreed<'_>,
    expected: &Value,
    proxy: Option<(&str, Option<&str>)>,
) -> Result<bool, Fault> {
    let server = proxy.map(|(server, _)| wide(server));
    let bypass = proxy.and_then(|(_, bypass)| bypass).map(wide);
    let text = |text: &Option<Vec<u16>>| {
        text.as_ref()
            .map_or(ptr::null_mut(), |text| text.as_ptr().cast_mut())
    };
    let mut info = WINHTTP_PROXY_INFO {
        dwAccessType: if proxy.is_some() {
            WINHTTP_ACCESS_TYPE_NAMED_PROXY
        } else {
            WINHTTP_ACCESS_TYPE_NO_PROXY
        },
        lpszProxy: text(&server),
        lpszProxyBypass: text(&bypass),
    };
    if read()? != *expected {
        return Ok(false);
    }
    // SAFETY: a live struct and zero-terminated strings, which the call only reads.
    if unsafe { WinHttpSetDefaultProxyConfiguration(&raw mut info) } == 0 {
        return Err(last_fault());
    }
    for view in VIEWS {
        reg::flush(HKEY_LOCAL_MACHINE, view).map_err(fault)?;
    }
    Ok(true)
}

/// Takes over a string that `WinHTTP` has allocated.
///
/// # Safety
/// `text` must be null or such a string, and nobody else may free it.
unsafe fn take(text: *mut u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: zero-terminated, as the caller promises; copied before it is freed.
    unsafe {
        let copy = copy_text(text).to_string_lossy().into_owned();
        GlobalFree(text.cast());
        Some(copy)
    }
}
