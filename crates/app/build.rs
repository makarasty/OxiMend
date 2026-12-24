//! Embeds the Windows manifest and compiles the window.

use std::{env, path::PathBuf};

fn main() {
    println!("cargo::rerun-if-changed=../win/exe.manifest");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let here = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo::rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo::rustc-link-arg=/MANIFESTUAC:NO");
        println!("cargo::rustc-link-arg=/MANIFESTINPUT:{here}/../win/exe.manifest");
        window();
    }
}

#[allow(
    clippy::expect_used,
    reason = "a build script fails the build by panicking"
)]
fn window() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("window.rs");
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_style("fluent".into())
        .with_bundled_translations("lang")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None)
        // The tests look for elements by role and name. A release has no use for that.
        .with_debug_info(env::var("PROFILE").as_deref() != Ok("release"));
    let sources = slint_build::compile_with_output_path("ui/window.slint", out, config)
        .expect("the window compiles");
    for source in sources {
        println!("cargo::rerun-if-changed={}", source.display());
    }
    println!("cargo::rerun-if-changed=lang");
}
