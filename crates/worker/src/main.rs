#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Err(error) = mend_win::dll::only_from_system32() {
        eprintln!("cannot limit DLL loading: {error}");
        return ExitCode::FAILURE;
    }

    if std::env::args_os().nth(1).is_some_and(|a| a == "--version") {
        println!("OxiMendWorker {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    #[cfg(windows)]
    if let Some(start) = mend_win::worker::host::Start::parse(std::env::args_os().skip(1)) {
        return match serve(&start) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    eprintln!("OxiMendWorker is started by OxiMend.");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn serve(start: &mend_win::worker::host::Start) -> std::io::Result<()> {
    use mend_win::worker::{
        dialog, folder, harden,
        host::{self, Limits},
        message::{Reply, Request},
    };

    harden::apply()?;
    host::run(
        start,
        &folder::program_data()?,
        Limits::default(),
        &dialog::ask,
        |Request::Ping {}, session| session.reply(&Reply::Pong {}),
    )
}
