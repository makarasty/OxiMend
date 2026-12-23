//! The places Windows starts programs from when a user signs in: the Run keys, the policy lists
//! and the start-up folders. Scheduled tasks, services and Store apps are other mechanisms.

use std::{collections::HashMap, ffi::c_void, fs, path::PathBuf, ptr};

use mend_core::probe::{
    Answer, Limits, Refusal,
    startup::{StartupEntry, StartupPlace, StartupSource, is_disabled},
};
use windows_sys::{
    Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup, SHGetKnownFolderPath},
    },
    core::GUID,
};

use super::{
    Budget, from_wide, optional,
    reg::{Key, Root},
    run,
};

const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce";
/// "Run these programs at user logon" in Logon.admx.
const POLICY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run";
const APPROVED: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

/// Place, key, and where Task Manager keeps its switches for it.
const KEYS: [(StartupPlace, Root, &str, Option<&str>); 8] = [
    (StartupPlace::UserRun, Root::User, RUN, Some("Run")),
    (StartupPlace::UserRunOnce, Root::User, RUN_ONCE, None),
    (StartupPlace::UserPolicy, Root::User, POLICY, None),
    (StartupPlace::MachineRun, Root::Machine, RUN, Some("Run")),
    (StartupPlace::MachineRunOnce, Root::Machine, RUN_ONCE, None),
    (StartupPlace::MachinePolicy, Root::Machine, POLICY, None),
    (
        StartupPlace::MachineRun32,
        Root::Machine32,
        RUN,
        Some("Run32"),
    ),
    (
        StartupPlace::MachineRunOnce32,
        Root::Machine32,
        RUN_ONCE,
        None,
    ),
];

/// The output limit counts for each place on its own.
pub fn startup(limits: Limits) -> Answer<Vec<StartupSource>> {
    run(limits, |budget| {
        let mut sources: Vec<_> = KEYS
            .into_iter()
            .map(|(place, root, path, switches)| StartupSource {
                place,
                entries: read_key(root, path, switches, budget).unwrap_or_else(Into::into),
            })
            .collect();
        for (place, root, folder) in [
            (StartupPlace::UserFolder, Root::User, &FOLDERID_Startup),
            (
                StartupPlace::MachineFolder,
                Root::Machine,
                &FOLDERID_CommonStartup,
            ),
        ] {
            sources.push(StartupSource {
                place,
                entries: read_folder(root, folder, budget).unwrap_or_else(Into::into),
            });
        }
        Answer::Data(sources)
    })
}

/// Which entries are switched off, by name.
fn switches(root: Root, kind: &str) -> Result<HashMap<String, bool>, Refusal> {
    // Task Manager keeps the switches of 32-bit entries in the 64-bit view.
    let root = if root == Root::User {
        Root::User
    } else {
        Root::Machine
    };
    let Some(key) = optional(Key::open(root, &format!(r"{APPROVED}\{kind}")))? else {
        return Ok(HashMap::new());
    };
    let (values, _) = key.values(usize::MAX)?;
    Ok(values
        .into_iter()
        .map(|value| (value.name.to_lowercase(), is_disabled(value.bytes())))
        .collect())
}

fn read_key(
    root: Root,
    path: &str,
    switch_kind: Option<&str>,
    budget: Budget,
) -> Result<Answer<Vec<StartupEntry>>, Refusal> {
    let key = Key::open(root, path)?;
    let switches = switch_kind.map_or_else(|| Ok(HashMap::new()), |kind| switches(root, kind))?;
    let (values, cut) = key.values(budget.items)?;
    let entries = values
        .into_iter()
        // Only a text can be a command line.
        .filter_map(|value| {
            Some(StartupEntry {
                command: value.text()?,
                disabled: switches.get(&value.name.to_lowercase()) == Some(&true),
                name: value.name,
            })
        })
        .collect();
    Ok(Answer::list(entries, cut))
}

fn read_folder(
    root: Root,
    folder: &GUID,
    budget: Budget,
) -> Result<Answer<Vec<StartupEntry>>, Refusal> {
    let switches = switches(root, "StartupFolder")?;
    let refused = |error: std::io::Error| match error.raw_os_error() {
        Some(code) => Refusal::from_win32("start-up folder", code.cast_unsigned()),
        None => Refusal::Failed(format!("start-up folder: {error}")),
    };
    let mut entries = Vec::new();
    for file in fs::read_dir(known_folder(folder)?).map_err(refused)? {
        let file = file.map_err(refused)?;
        let name = file.file_name().to_string_lossy().into_owned();
        // Explorer's own settings for the folder.
        if name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        if entries.len() == budget.items {
            return Ok(Answer::Partial(entries));
        }
        entries.push(StartupEntry {
            disabled: switches.get(&name.to_lowercase()) == Some(&true),
            command: file.path().to_string_lossy().into_owned(),
            name,
        });
    }
    Ok(Answer::list(entries, false))
}

fn known_folder(id: &GUID) -> Result<PathBuf, Refusal> {
    let mut path = ptr::null_mut();
    // SAFETY: no token means this user; `path` receives a string that is freed below in any case.
    let result = unsafe { SHGetKnownFolderPath(id, 0, ptr::null_mut(), &raw mut path) };
    // SAFETY: null or a string from the call above.
    let text = unsafe { from_wide(path) };
    // SAFETY: allocated by the call above and not used again.
    unsafe { CoTaskMemFree(path.cast::<c_void>()) };
    if result < 0 {
        return Err(Refusal::from_hresult("SHGetKnownFolderPath", result));
    }
    Ok(text.into())
}
