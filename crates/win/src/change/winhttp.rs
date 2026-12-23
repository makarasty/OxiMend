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

use super::{last_fault, reg, wide};
use crate::worker::{copy_text, host::Agreed};

const CONNECTIONS: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections";
/// Flags of the stored setting: no proxy, a named proxy.
const PLAIN: u8 = 0b11;

pub fn read() -> Result<Value, Fault> {
    // The documented call hides a script and automatic detection. They are in the flags of the value
    // it reads, after a version and a counter of four bytes each.
    if let Some((_, data)) = reg::read(HKEY_LOCAL_MACHINE, CONNECTIONS, "WinHttpSettings")?
        && data.get(8).is_some_and(|flags| flags & !PLAIN != 0)
    {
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
