//! Embeds the Windows manifest.

use std::env;

fn main() {
    println!("cargo::rerun-if-changed=../win/exe.manifest");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let here = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo::rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo::rustc-link-arg=/MANIFESTUAC:NO");
        println!("cargo::rustc-link-arg=/MANIFESTINPUT:{here}/../win/exe.manifest");
    }
}
