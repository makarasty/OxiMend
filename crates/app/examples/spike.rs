//! The page that `measure.ps1` measures:
//! `cargo build --release -p mend-app --example spike --features window`. `--typing` puts the caret in
//! the field.
#![windows_subsystem = "windows"]

use slint::ComponentHandle as _;

#[allow(
    unused_qualifications,
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    reason = "written by the Slint compiler"
)]
mod ui {
    include!(concat!(env!("OUT_DIR"), "/spike.rs"));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    mend_win::dll::only_from_system32()?;

    let window = ui::Spike::new()?;
    slint::select_bundled_translation("ru")?;
    // measure.ps1 looks at a fixed point of the screen.
    window
        .window()
        .set_position(slint::PhysicalPosition::new(60, 60));
    window.set_typing(std::env::args().any(|a| a == "--typing"));
    window.run()?;
    Ok(())
}
