//! Facts about devices from the device database. Reading it never touches or wakes the device.

use mend_core::probe::{Refusal, utf16_list, utf16_text, utf16_units};
use windows_sys::Win32::{
    Devices::{
        DeviceAndDriverInstallation::{
            CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
            CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_LOCATE_DEVNODE_NORMAL,
            CM_Locate_DevNodeW, CM_MapCrToWin32Err, CR_BUFFER_SMALL, CR_NO_SUCH_VALUE,
        },
        Properties::{DEVPKEY_Device_DriverDesc, DEVPKEY_Device_ProblemCode},
    },
    Foundation::{DEVPROPKEY, ERROR_GEN_FAILURE},
};

use super::{check, wide};

/// `GUID_DEVCLASS_DISPLAY`: graphics adapters, without monitors.
pub const DISPLAY: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";
/// `GUID_DEVCLASS_NET`.
pub const NETWORK: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";

pub fn check_device(call: &str, code: u32) -> Result<(), Refusal> {
    // SAFETY: maps one number to another.
    check(call, unsafe { CM_MapCrToWin32Err(code, ERROR_GEN_FAILURE) })
}

/// The ids of all connected devices of a class, those included that are switched off.
pub fn of_class(class: &str) -> Result<Vec<String>, Refusal> {
    ids(class).map_err(|code| Refusal::from_win32("CM_Get_Device_ID_List", code))
}

/// The same with the error code of Windows.
pub(crate) fn ids(class: &str) -> Result<Vec<String>, u32> {
    let check = |code| {
        // SAFETY: maps one number to another.
        match unsafe { CM_MapCrToWin32Err(code, ERROR_GEN_FAILURE) } {
            0 => Ok(()),
            code => Err(code),
        }
    };
    let class = wide(class);
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    loop {
        let mut size = 0;
        // SAFETY: the filter is zero-terminated and `size` is ours.
        let code = unsafe { CM_Get_Device_ID_List_SizeW(&raw mut size, class.as_ptr(), flags) };
        check(code)?;
        let mut list = vec![0; size as usize];
        // SAFETY: `size` is the true length of `list`.
        let code =
            unsafe { CM_Get_Device_ID_ListW(class.as_ptr(), list.as_mut_ptr(), size, flags) };
        // A device may appear between the two calls.
        if code != CR_BUFFER_SMALL {
            check(code)?;
            return Ok(utf16_list(&list));
        }
    }
}

pub struct Device(u32);

impl Device {
    pub fn find(id: &str) -> Result<Self, Refusal> {
        let mut node = 0;
        let id = wide(id);
        // SAFETY: the id is zero-terminated and `node` is ours.
        let code =
            unsafe { CM_Locate_DevNodeW(&raw mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        check_device("CM_Locate_DevNode", code)?;
        Ok(Self(node))
    }

    pub fn name(&self) -> Result<String, Refusal> {
        Ok(self.text(&DEVPKEY_Device_DriverDesc)?.unwrap_or_default())
    }

    /// The Device Manager code, when there is a problem.
    pub fn problem(&self) -> Result<Option<u32>, Refusal> {
        Ok(self
            .property(&DEVPKEY_Device_ProblemCode)?
            .and_then(|bytes| Some(u32::from_le_bytes(bytes.try_into().ok()?)))
            .filter(|&code| code != 0))
    }

    pub fn text(&self, key: &DEVPROPKEY) -> Result<Option<String>, Refusal> {
        Ok(self
            .property(key)?
            .map(|bytes| utf16_text(&utf16_units(&bytes))))
    }

    fn property(&self, key: &DEVPROPKEY) -> Result<Option<Vec<u8>>, Refusal> {
        // Each of the properties asked for is a number or a short name.
        let mut bytes = vec![0; 2048];
        let (mut size, mut kind) = (2048, 0);
        // SAFETY: `size` is the true length of `bytes`; the other pointers are to locals.
        let code = unsafe {
            CM_Get_DevNode_PropertyW(
                self.0,
                key,
                &raw mut kind,
                bytes.as_mut_ptr(),
                &raw mut size,
                0,
            )
        };
        if code == CR_NO_SUCH_VALUE {
            return Ok(None);
        }
        check_device("CM_Get_DevNode_Property", code)?;
        bytes.truncate(size as usize);
        Ok(Some(bytes))
    }
}
