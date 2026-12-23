//! What the worker forbids itself. ARCHITECTURE "Hardening".

use std::io;

use windows_sys::Win32::System::Threading::{
    PROCESS_MITIGATION_POLICY, ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy,
    ProcessImageLoadPolicy, SetProcessMitigationPolicy,
};

/// No generated code, no DLLs from the network, no DLLs that other programs inject through input
/// methods, hooks or `AppInit`. In all three the lowest bit switches the rule on.
pub const POLICIES: [PROCESS_MITIGATION_POLICY; 3] = [
    ProcessDynamicCodePolicy,
    ProcessImageLoadPolicy,
    ProcessExtensionPointDisablePolicy,
];

/// Holds for the whole process and cannot be taken back.
pub fn apply() -> io::Result<()> {
    let on = 1u32;
    for policy in POLICIES {
        // SAFETY: each of these policies is one 32-bit set of flags, alive across the call.
        if unsafe { SetProcessMitigationPolicy(policy, (&raw const on).cast(), size_of::<u32>()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
