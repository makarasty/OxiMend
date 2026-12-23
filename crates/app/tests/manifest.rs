//! The app needs its manifest for sharp text, long paths and a start without a UAC prompt.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

#[test]
fn the_manifest_is_inside() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_OxiMend")).unwrap();
    for part in [
        "asInvoker",
        "longPathAware",
        "UTF-8</activeCodePage>",
        "PerMonitorV2",
    ] {
        let found = exe
            .windows(part.len())
            .any(|bytes| bytes == part.as_bytes());
        assert!(found, "{part}");
    }
}
