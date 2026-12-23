use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Err(error) = mend_win::dll::only_from_system32() {
        eprintln!("cannot limit DLL loading: {error}");
        return ExitCode::FAILURE;
    }

    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("OxiMendWorker {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    eprintln!("OxiMendWorker is started by OxiMend.");
    ExitCode::FAILURE
}
