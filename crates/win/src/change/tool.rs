//! Repairs that Windows offers only as a command.

use std::{
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use mend_core::contract::Fault;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use super::{io_fault, system_folder, windows_folder};
use crate::worker::host::Agreed;

/// `DnsFlushResolverCache` would do the same without a process, but Microsoft does not document it.
pub fn flush_dns_cache(_: &Agreed<'_>) -> Result<(), Fault> {
    run("ipconfig.exe", &["/flushdns"])
}

/// Only single providers can be removed through functions. The way back to the default is this one.
pub fn reset_winsock(_: &Agreed<'_>) -> Result<(), Fault> {
    run("netsh.exe", &["winsock", "reset"])
}

/// Runs a program of Windows with fixed arguments and without the user's environment.
fn run(program: &str, arguments: &[&str]) -> Result<(), Fault> {
    const LIMIT: Duration = Duration::from_mins(1);
    let folder = system_folder()?;
    let mut child = Command::new(folder.join(program))
        .args(arguments)
        .env_clear()
        .env("SystemRoot", windows_folder()?)
        .current_dir(&folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| io_fault(&e))?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| io_fault(&e))? {
            return match status.code() {
                Some(0) => Ok(()),
                code => Err(Fault::Os(code.unwrap_or(1).cast_unsigned())),
            };
        }
        // It is left to run on: killed in the middle, it could leave half a catalogue.
        if started.elapsed() > LIMIT {
            return Err(Fault::Timeout);
        }
        thread::sleep(Duration::from_millis(20));
    }
}
