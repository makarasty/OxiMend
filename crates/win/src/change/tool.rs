//! Repairs that Windows offers only as a command.

use std::{
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use mend_core::contract::Fault;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use super::{io_fault, system_folder, windows_folder};
use crate::worker::host::Agreed;

const LIMIT: Duration = Duration::from_mins(1);

/// A command that ran past its limit. It is left to run: killed in the middle, it could leave half a
/// catalogue.
static LEFT: Mutex<Option<Child>> = Mutex::new(None);

fn left() -> MutexGuard<'static, Option<Child>> {
    LEFT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a command still runs. It changes Windows, so nothing else may.
pub fn is_running() -> bool {
    let mut left = left();
    let running = left
        .as_mut()
        .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
    if !running {
        *left = None;
    }
    running
}

/// Waits for such a command when dropped, however long it takes. Whoever holds the lock of the folder
/// keeps this too, so no other worker starts beside the command.
pub struct WaitAtEnd;

impl Drop for WaitAtEnd {
    fn drop(&mut self) {
        while is_running() {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `DnsFlushResolverCache` would do the same without a process, but Microsoft does not document it.
pub fn flush_dns_cache(_: &Agreed<'_>) -> Result<(), Fault> {
    run("ipconfig.exe", &["/flushdns"], LIMIT)
}

/// Only single providers can be removed through functions. The way back to the default is this one.
pub fn reset_winsock(_: &Agreed<'_>) -> Result<(), Fault> {
    run("netsh.exe", &["winsock", "reset"], LIMIT)
}

/// Runs a program of Windows with fixed arguments and without the user's environment.
fn run(program: &str, arguments: &[&str], limit: Duration) -> Result<(), Fault> {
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
                code => Err(Fault::Command(code.unwrap_or(1).cast_unsigned())),
            };
        }
        if started.elapsed() > limit {
            *left() = Some(child);
            return Err(Fault::Timeout);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_past_its_limit_is_waited_for() {
        // A second between two pings.
        let slow = ["-n", "4", "127.0.0.1"];
        let short = Duration::from_millis(300);
        assert_eq!(run("ping.exe", &slow, short), Err(Fault::Timeout));
        assert!(is_running());
        let started = Instant::now();
        drop(WaitAtEnd);
        assert!(started.elapsed() > Duration::from_secs(1));
        assert!(!is_running());

        assert_eq!(run("ping.exe", &["-n", "1", "127.0.0.1"], LIMIT), Ok(()));
        let failed = run("cmd.exe", &["/c", "exit 3"], LIMIT);
        assert_eq!(failed, Err(Fault::Command(3)));
        assert!(!is_running());
    }
}
