//! Embeds the Windows manifest and compiles the window.

use std::env;

fn main() {
    println!("cargo::rerun-if-changed=../win/exe.manifest");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let here = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        println!("cargo::rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo::rustc-link-arg=/MANIFESTUAC:NO");
        println!("cargo::rustc-link-arg=/MANIFESTINPUT:{here}/../win/exe.manifest");
    }
    #[cfg(feature = "window")]
    window::compile("spike");
    #[cfg(feature = "looks")]
    window::compile("looks");
}

#[cfg(feature = "window")]
mod window {
    use std::env;
    use std::path::PathBuf;

    /// Compiles `ui/<name>.slint` into `<name>.rs`, each with only its own components, so the size of
    /// one exe says nothing about the other.
    #[allow(
        clippy::expect_used,
        reason = "a build script fails the build by panicking"
    )]
    pub fn compile(name: &str) {
        let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
        let config = slint_build::CompilerConfiguration::new()
            .with_edition((1, 19))
            .with_bundled_translations("lang")
            .with_default_translation_context(slint_build::DefaultTranslationContext::None)
            // The tests look for elements by role and name.
            .with_debug_info(cfg!(feature = "looks"));
        let sources = slint_build::compile_with_output_path(
            format!("ui/{name}.slint"),
            out.join(format!("{name}.rs")),
            config,
        )
        .expect("the window compiles");
        for source in sources {
            println!("cargo::rerun-if-changed={}", source.display());
        }
        println!("cargo::rerun-if-changed=lang");
    }
}
