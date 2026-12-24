//! Network adapters: which there are, and their restart.

use std::{
    ptr, thread,
    time::{Duration, Instant},
};

use mend_core::contract::{Fault, IpFamily, Target, Value};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        CM_DISABLE_UI_NOT_OK, CM_Disable_DevNode, CM_Enable_DevNode, CM_Get_DevNode_Status,
        CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CM_MapCrToWin32Err, CM_Open_DevNode_Key,
        CM_PROB_DISABLED, CM_REGISTRY_SOFTWARE, CONFIGRET, DN_HAS_PROBLEM, DN_STARTED,
        RegDisposition_OpenExisting,
    },
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_GEN_FAILURE, ERROR_NO_DATA},
    NetworkManagement::{
        IpHelper::{
            ConvertInterfaceGuidToLuid, ConvertInterfaceLuidToAlias, GAA_FLAG_SKIP_ANYCAST,
            GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
            GetIpInterfaceEntry, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL,
            IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DHCP_ENABLED, InitializeIpInterfaceEntry,
            MIB_IPINTERFACE_ROW,
        },
        Ndis::{IF_MAX_STRING_SIZE, NET_LUID_LH},
    },
    Networking::WinSock::{AF_INET6, AF_UNSPEC, IpPrefixOriginManual, RouterDiscoveryDisabled},
    System::Registry::KEY_QUERY_VALUE,
};

use super::{check, fault, guid, wide};
use crate::{
    probe::devices::{NETWORK, ids},
    reg::{Key, text},
    worker::host::Agreed,
};

/// Those that an administrator can restart: tunnels and the loopback have no device.
pub fn list() -> Result<Vec<(Target, Value)>, Fault> {
    let up = all()?
        .into_iter()
        .filter(|adapter| read(adapter) == Ok(Value::AdapterUp));
    Ok(up
        .map(|adapter| (Target::Adapter { adapter }, Value::AdapterUp))
        .collect())
}

pub fn read(adapter: &str) -> Result<Value, Fault> {
    Ok(if Device::find(adapter)?.status()?.off {
        Value::AdapterDown
    } else {
        Value::AdapterUp
    })
}

/// Off and on again, like in Device Manager. Off is only until Windows restarts, so a power cut in
/// between leaves nothing behind.
pub fn restart(_: &Agreed<'_>, adapter: &str, expected: &Value) -> Result<bool, Fault> {
    const LIMIT: Duration = Duration::from_secs(30);
    let device = Device::find(adapter)?;
    if read(adapter)? != *expected {
        return Ok(false);
    }
    if *expected == Value::AdapterUp {
        // SAFETY: a device number that was just found.
        device_check(unsafe { CM_Disable_DevNode(device.0, CM_DISABLE_UI_NOT_OK) })?;
    }
    let started = Instant::now();
    loop {
        // Again and again: a driver that is still busy with its end may refuse the first time.
        // SAFETY: as above.
        let tried = device_check(unsafe { CM_Enable_DevNode(device.0, 0) });
        if device.status()?.started {
            return Ok(true);
        }
        if started.elapsed() > LIMIT {
            return Err(tried.err().unwrap_or(Fault::Timeout));
        }
        thread::sleep(Duration::from_millis(250));
    }
}

struct Device(u32);

struct Status {
    /// Switched off, by us or by the user.
    off: bool,
    started: bool,
}

impl Device {
    /// The device whose driver settings name the adapter.
    fn find(adapter: &str) -> Result<Self, Fault> {
        guid(adapter)?;
        for id in ids(NETWORK).map_err(fault)? {
            let mut device = 0;
            // SAFETY: a zero-terminated id and a live out pointer.
            let found = device_check(unsafe {
                CM_Locate_DevNodeW(&raw mut device, wide(id).as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
            });
            let device = Self(device);
            // One that was unplugged a moment ago, or has no driver yet, is not the one.
            if found.is_ok()
                && device
                    .adapter()
                    .is_ok_and(|found| found.eq_ignore_ascii_case(adapter))
            {
                return Ok(device);
            }
        }
        Err(Fault::Gone)
    }

    fn adapter(&self) -> Result<String, Fault> {
        let mut key = ptr::null_mut();
        // SAFETY: a device number and a live out pointer. The key becomes ours.
        let key = unsafe {
            device_check(CM_Open_DevNode_Key(
                self.0,
                KEY_QUERY_VALUE,
                0,
                RegDisposition_OpenExisting,
                &raw mut key,
                CM_REGISTRY_SOFTWARE,
            ))?;
            Key::from_raw(key)
        };
        let (_, id) = key
            .read("NetCfgInstanceId")
            .map_err(fault)?
            .ok_or(Fault::Gone)?;
        Ok(text(&id))
    }

    fn status(&self) -> Result<Status, Fault> {
        let (mut status, mut problem) = (0, 0);
        // SAFETY: live out pointers and a device number that was found before.
        device_check(unsafe {
            CM_Get_DevNode_Status(&raw mut status, &raw mut problem, self.0, 0)
        })?;
        Ok(Status {
            off: status & DN_HAS_PROBLEM != 0 && problem == CM_PROB_DISABLED,
            started: status & DN_STARTED != 0,
        })
    }
}

fn device_check(code: CONFIGRET) -> Result<(), Fault> {
    // SAFETY: turns one number into another.
    check(unsafe { CM_MapCrToWin32Err(code, ERROR_GEN_FAILURE) })
}

/// The adapters that take part in the network, without the loopback and tunnels.
pub fn all() -> Result<Vec<String>, Fault> {
    let mut all = Vec::new();
    each(|adapter| {
        if ![IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL].contains(&adapter.IfType) {
            // SAFETY: `each` passes a whole record, whose name is zero-terminated.
            all.push(unsafe { name(adapter) });
        }
    })?;
    Ok(all)
}

/// Whether the network tells the adapter its addresses, and with them its DNS servers.
pub fn is_automatic(adapter: &str, family: IpFamily) -> Result<bool, Fault> {
    let (mut dhcp, mut by_hand) = (None, false);
    each(|record| {
        // SAFETY: as in `all`; the flags are a plain number in every version of the record.
        unsafe {
            if name(record).eq_ignore_ascii_case(adapter) {
                dhcp = Some(record.Anonymous2.Flags & IP_ADAPTER_DHCP_ENABLED != 0);
                by_hand = has_ipv6_by_hand(record);
            }
        }
    })?;
    let dhcp = dhcp.ok_or(Fault::Gone)?;
    if family == IpFamily::V4 {
        return Ok(dhcp);
    }
    let mut row = MIB_IPINTERFACE_ROW::default();
    // SAFETY: a live row, which the first call prepares and the second one fills.
    let code = unsafe {
        InitializeIpInterfaceEntry(&raw mut row);
        row.Family = AF_INET6;
        row.InterfaceLuid = luid(adapter)?;
        GetIpInterfaceEntry(&raw mut row)
    };
    check(code)?;
    // Without a router's word there is no DHCP for IPv6 either. Listening to routers is on by default,
    // so it says nothing about an adapter that somebody gave an address.
    Ok(row.RouterDiscoveryBehavior != RouterDiscoveryDisabled
        && (!by_hand || crate::mutant("r2-ipv6")))
}

/// # Safety
/// `adapter` must be a record of `GetAdaptersAddresses` whose buffer is alive.
unsafe fn has_ipv6_by_hand(adapter: &IP_ADAPTER_ADDRESSES_LH) -> bool {
    let mut next = adapter.FirstUnicastAddress.cast_const();
    // SAFETY: the list ends in null and lies in the buffer, as the caller promises.
    while let Some(address) = unsafe { next.as_ref() } {
        // SAFETY: as above.
        let family = unsafe { address.Address.lpSockaddr.as_ref() }.map(|to| to.sa_family);
        if family == Some(AF_INET6) && address.PrefixOrigin == IpPrefixOriginManual {
            return true;
        }
        next = address.Next;
    }
    false
}

/// The name that the user knows.
pub fn alias(adapter: &str) -> Result<String, Fault> {
    const LENGTH: usize = IF_MAX_STRING_SIZE as usize + 1;
    let (luid, mut alias) = (luid(adapter)?, [0u16; LENGTH]);
    // SAFETY: a live id and a buffer of the given length, which comes back zero-terminated.
    check(unsafe { ConvertInterfaceLuidToAlias(&raw const luid, alias.as_mut_ptr(), LENGTH) })?;
    Ok(String::from_utf16_lossy(&alias)
        .trim_end_matches('\0')
        .into())
}

fn luid(adapter: &str) -> Result<NET_LUID_LH, Fault> {
    let (interface, mut luid) = (guid(adapter)?, NET_LUID_LH::default());
    // SAFETY: a live GUID and a live out pointer.
    check(unsafe { ConvertInterfaceGuidToLuid(&raw const interface, &raw mut luid) })?;
    Ok(luid)
}

/// # Safety
/// `adapter` must be a record of `GetAdaptersAddresses` whose buffer is alive.
unsafe fn name(adapter: &IP_ADAPTER_ADDRESSES_LH) -> String {
    // SAFETY: the name is zero-terminated, as the caller promises.
    let name = unsafe { std::ffi::CStr::from_ptr(adapter.AdapterName.cast()) };
    name.to_string_lossy().into_owned()
}

/// Shows `look` every adapter that has an address family.
fn each(mut look: impl FnMut(&IP_ADAPTER_ADDRESSES_LH)) -> Result<(), Fault> {
    const FLAGS: u32 = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024;
    loop {
        // The records hold pointers, hence u64.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: an aligned buffer of at least the given size.
        let code = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC.into(),
                FLAGS,
                ptr::null(),
                buffer.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        match code {
            // An adapter was added since the size was told.
            ERROR_BUFFER_OVERFLOW => continue,
            ERROR_NO_DATA => return Ok(()),
            _ => check(code)?,
        }
        let mut next: *const IP_ADAPTER_ADDRESSES_LH = buffer.as_ptr().cast();
        // SAFETY: the call filled the buffer with a list that ends in null, and everything in it
        // points into the same buffer.
        while let Some(adapter) = unsafe { next.as_ref() } {
            look(adapter);
            next = adapter.Next;
        }
        return Ok(());
    }
}
