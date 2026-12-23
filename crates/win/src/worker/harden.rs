//! What the worker forbids itself. ARCHITECTURE "Hardening".

use std::io;

use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED},
    System::Threading::{
        PROCESS_MITIGATION_POLICY, ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy,
        ProcessImageLoadPolicy, ProcessRedirectionTrustPolicy, ProcessSignaturePolicy,
        SetProcessMitigationPolicy,
    },
};

/// No generated code, no DLLs from the network, no DLLs that other programs inject through input
/// methods, hooks or `AppInit`, and only DLLs signed by Microsoft: a folder named after the exe with
/// `.local` at the end can replace even a system DLL. In all of them the lowest bit is the rule.
pub const POLICIES: [PROCESS_MITIGATION_POLICY; 4] = [
    ProcessDynamicCodePolicy,
    ProcessImageLoadPolicy,
    ProcessExtensionPointDisablePolicy,
    ProcessSignaturePolicy,
];

/// Holds for the whole process and cannot be taken back.
pub fn apply() -> io::Result<()> {
    POLICIES.into_iter().try_for_each(switch_on)?;
    // Junctions made without administrator rights are not followed. The paths are checked anyway, so
    // a Windows without this rule is no reason to stop.
    match switch_on(ProcessRedirectionTrustPolicy) {
        Err(e)
            if [ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED]
                .map(|code| Some(code.cast_signed()))
                .contains(&e.raw_os_error()) =>
        {
            Ok(())
        }
        other => other,
    }
}

fn switch_on(policy: PROCESS_MITIGATION_POLICY) -> io::Result<()> {
    let on = 1u32;
    // SAFETY: each of these policies is one 32-bit set of flags, alive across the call.
    let ok =
        unsafe { SetProcessMitigationPolicy(policy, (&raw const on).cast(), size_of::<u32>()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
