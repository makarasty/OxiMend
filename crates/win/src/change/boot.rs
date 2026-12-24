//! Which start of Windows this is.

use mend_core::{contract::Fault, journal::BootId};
use windows_sys::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, REG_SZ};

use super::{fault, io_fault};
use crate::{
    reg::{self, Key, text},
    worker::random,
};

/// Under `Software`. Not inside a key that an installer may want: a lasting key cannot live in a
/// volatile one.
pub const KEY: &str = r"Software\OxiMend-boot";

/// The name the worker gave to this start of Windows, read without its rights. `None` before it gave one.
pub fn now() -> Result<Option<String>, u32> {
    let id = reg::read(HKEY_LOCAL_MACHINE, KEY, "Id")?;
    Ok(id.map(|(_, data)| text(&data)))
}

/// A random name kept in a volatile key, which Windows forgets only at a full shutdown, so a start
/// from the hibernated kernel keeps it. In `HKEY_CURRENT_USER` signing out ends it too; no change of a
/// user setting needs a restart, so nothing depends on that.
pub fn id(root: HKEY) -> Result<BootId, Fault> {
    let key = Key::volatile(root, KEY).map_err(fault)?;
    if let Some((REG_SZ, data)) = key.read("Id").map_err(fault)? {
        return Ok(BootId(text(&data)));
    }
    let id = format!("{:032x}", random().map_err(|e| io_fault(&e))?);
    let data: Vec<u8> = id
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    key.write("Id", Some((REG_SZ, &data))).map_err(fault)?;
    Ok(BootId(id))
}
