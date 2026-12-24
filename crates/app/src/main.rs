#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(windows)]
mod page;
#[cfg(all(windows, test))]
mod tests;
#[cfg(windows)]
mod window;
#[cfg(windows)]
mod words;

#[cfg(windows)]
#[allow(
    unused_qualifications,
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    reason = "written by the Slint compiler"
)]
mod ui {
    include!(concat!(env!("OUT_DIR"), "/window.rs"));
}

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Err(error) = mend_win::dll::only_from_system32() {
        eprintln!("cannot limit DLL loading: {error}");
        return ExitCode::FAILURE;
    }

    if std::env::args_os().nth(1).is_some_and(|a| a == "--version") {
        println!("OxiMend {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    #[cfg(windows)]
    if let Err(error) = window::open() {
        eprintln!("the window does not open: {error}");
        return ExitCode::FAILURE;
    }
    if cfg!(windows) {
        return ExitCode::SUCCESS;
    }
    eprintln!("OxiMend runs only on Windows.");
    ExitCode::FAILURE
}
