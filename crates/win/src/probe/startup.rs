//! The places Windows starts programs from when a user signs in: the Run keys, the policy lists
//! and the start-up folders. Scheduled tasks, services and Store apps are other mechanisms.

use std::{ffi::c_void, fs, mem, path::PathBuf, ptr};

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
    reg::{Key, Listed, Root, Value},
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
    run("start-up", limits, |budget| {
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

/// Task Manager's switches for one place, and whether some are missing. `None` when it has none.
struct Switches(Result<Option<(Vec<Listed>, bool)>, Refusal>);

impl Switches {
    fn read(root: Root, kind: &str) -> Self {
        // Task Manager keeps the switches of 32-bit entries in the 64-bit view.
        let root = if root == Root::User {
            Root::User
        } else {
            Root::Machine
        };
        let key = Key::open(root, &format!(r"{APPROVED}\{kind}"));
        Self(optional(key.and_then(|key| key.values(usize::MAX))))
    }

    /// Whether the entry is switched off. `None` when that cannot be told.
    fn off(&self, name: &str) -> Option<bool> {
        let Some((values, missing)) = self.0.as_ref().ok()? else {
            return Some(false);
        };
        let name = name.to_lowercase();
        let own = values
            .iter()
            .find(|value| value.name.to_lowercase() == name);
        match own {
            Some(value) => Some(is_disabled(value.data.as_ref()?.bytes())),
            None => (!missing).then_some(false),
        }
    }
}

fn read_key(
    root: Root,
    path: &str,
    switch_kind: Option<&str>,
    budget: Budget,
) -> Result<Answer<Vec<StartupEntry>>, Refusal> {
    let key = Key::open(root, path)?;
    let switches = switch_kind.map(|kind| Switches::read(root, kind));
    let (values, missing) = key.values(budget.items)?;
    let entries = values
        .into_iter()
        // Only a text can be a command line. What could not be read may be one.
        .filter(|value| value.data.as_ref().is_none_or(Value::is_text))
        .map(|value| StartupEntry {
            command: value.data.and_then(|data| data.text()),
            // The switch of a key that has none is never off.
            disabled: switches
                .as_ref()
                .map_or(Some(false), |switches| switches.off(&value.name)),
            hidden: value.name.contains('\0'),
            name: value.name,
        })
        .collect();
    Ok(Answer::list(entries, missing))
}

fn read_folder(
    root: Root,
    folder: &GUID,
    budget: Budget,
) -> Result<Answer<Vec<StartupEntry>>, Refusal> {
    let switches = Switches::read(root, "StartupFolder");
    let refused = |error: std::io::Error| match error.raw_os_error() {
        Some(code) => Refusal::from_win32("start-up folder", code.cast_unsigned()),
        None => Refusal::Failed(format!("start-up folder: {error}")),
    };
    let files = fs::read_dir(known_folder(folder)?).map_err(refused)?;
    // A folder that fails once may fail on every further call.
    let mut failed = false;
    // Listed first, so that a list as long as the limit is known to be whole.
    let files: Vec<_> = files
        .take_while(|file| !mem::replace(&mut failed, file.is_err()))
        // Explorer's own settings for the folder.
        .filter(|file| {
            !file
                .as_ref()
                .is_ok_and(|file| file.file_name().eq_ignore_ascii_case("desktop.ini"))
        })
        .collect();
    let entries = files.into_iter().map(|file| {
        let file = file.map_err(refused)?;
        let name = file.file_name().to_string_lossy().into_owned();
        Ok(StartupEntry {
            disabled: switches.off(&name),
            command: Some(file.path().to_string_lossy().into_owned()),
            hidden: false,
            name,
        })
    });
    Ok(Answer::gather(entries, budget.items))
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
