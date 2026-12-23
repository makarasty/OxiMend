#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers of a test")]

use std::{env, fs, path::PathBuf, process::Command, ptr, time::Duration};

use mend_core::probe::{
    Answer, Limits,
    startup::{StartupEntry, StartupPlace},
};
use mend_win::probe::{startup::startup, throttle::throttle};
use windows_sys::{
    Wdk::System::Registry::{NtDeleteValueKey, NtSetValueKey},
    Win32::{
        Foundation::UNICODE_STRING,
        System::Registry::{
            HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        },
    },
};

const LIMITS: Limits = Limits {
    time: Duration::from_secs(20),
    items: 64,
};

#[test]
fn throttle_facts_are_numbers_or_a_reason() {
    let facts = throttle(LIMITS);
    let facts = facts.data().expect("throttle facts");
    assert!(
        facts.load_percent.data().is_some_and(|&load| load <= 100),
        "{facts:?}"
    );
    assert!(
        facts.clock_percent.data().is_some_and(|&clock| clock > 0),
        "{facts:?}"
    );
    assert!(
        facts.limit_percent.data().is_some_and(|&limit| limit > 0),
        "{facts:?}"
    );
    assert!(facts.limit_flags.data().is_some(), "{facts:?}");
    assert!(facts.power.data().is_some(), "{facts:?}");
    // Microsoft promises the mode for Windows 10 and 11 only, and the runner is a server.
    assert!(
        !matches!(facts.mode, Answer::Empty | Answer::Partial(_)),
        "{facts:?}"
    );
    // A virtual machine has no thermal zones.
    assert!(
        matches!(facts.zones, Answer::Data(_) | Answer::Unsupported),
        "{facts:?}"
    );
}

struct Undo<F: FnMut()>(F);

impl<F: FnMut()> Drop for Undo<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn reg(arguments: &[&str]) {
    let output = Command::new("reg").args(arguments).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// Writes a text to the user's Run key, or deletes it, under a name that may hold zeros: only the
/// native calls take one.
fn native_run(name: &str, text: Option<&str>) {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let path = wide("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run\0");
    let mut name = wide(name);
    let bytes = u16::try_from(name.len() * 2).unwrap();
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_mut_ptr(),
    };
    let mut key = ptr::null_mut();
    // SAFETY: the path is zero-terminated, the name and the data carry their lengths, all of them
    // outlive the calls, and the key is closed once.
    unsafe {
        // A fresh account has no Run key yet.
        let code = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_SET_VALUE,
            ptr::null(),
            &raw mut key,
            ptr::null_mut(),
        );
        assert_eq!(code, 0);
        let status = if let Some(text) = text {
            let data = wide(&format!("{text}\0"));
            let size = u32::try_from(data.len() * 2).unwrap();
            NtSetValueKey(key, &raw const name, 0, REG_SZ, data.as_ptr().cast(), size)
        } else {
            NtDeleteValueKey(key, &raw const name)
        };
        RegCloseKey(key);
        // Deleting what is not there is fine.
        assert!(status == 0 || text.is_none(), "{status:#x}");
    }
}

fn entry(place: StartupPlace, name: &str) -> Option<StartupEntry> {
    let sources = startup(LIMITS);
    let sources = sources.data().expect("start-up places");
    let source = sources.iter().find(|source| source.place == place)?;
    let entries = source.entries.data()?;
    entries.iter().find(|entry| entry.name == name).cloned()
}

#[test]
fn startup_entries_are_found_with_their_switch() {
    let all = startup(LIMITS);
    assert_eq!(all.data().expect("start-up places").len(), 10);
    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        eprintln!("the rest changes Windows and was skipped");
        return;
    }

    let run = r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    let run32 = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    let switch = r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    let folder = PathBuf::from(env::var_os("APPDATA").unwrap())
        .join(r"Microsoft\Windows\Start Menu\Programs\Startup");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("oximend-test.cmd");
    // Some of it may not exist yet when a step fails.
    let _undo = Undo(|| {
        for arguments in [
            vec![run, "/v", "OxiMendTest", "/f"],
            vec![run32, "/v", "OxiMendTest32", "/f", "/reg:32"],
            vec![switch, "/v", "OxiMendTest", "/f"],
        ] {
            let _ = Command::new("reg").arg("delete").args(arguments).output();
        }
        let _ = fs::remove_file(&file);
    });
    reg(&[
        "add",
        run,
        "/v",
        "OxiMendTest",
        "/d",
        "example.exe /quiet",
        "/f",
    ]);
    reg(&[
        "add",
        run32,
        "/v",
        "OxiMendTest32",
        "/d",
        "example32.exe",
        "/f",
        "/reg:32",
    ]);
    reg(&[
        "add",
        switch,
        "/v",
        "OxiMendTest",
        "/t",
        "REG_BINARY",
        "/d",
        "020000000000000000000000",
        "/f",
    ]);
    fs::write(&file, "").unwrap();

    let found = entry(StartupPlace::UserRun, "OxiMendTest").expect("the user entry");
    assert_eq!(
        (found.command.as_deref(), found.disabled, found.hidden),
        (Some("example.exe /quiet"), Some(false), false)
    );

    assert!(entry(StartupPlace::MachineRun32, "OxiMendTest32").is_some());
    assert!(entry(StartupPlace::MachineRun, "OxiMendTest32").is_none());
    assert!(entry(StartupPlace::UserFolder, "oximend-test.cmd").is_some());

    reg(&[
        "add",
        switch,
        "/v",
        "OxiMendTest",
        "/t",
        "REG_BINARY",
        "/d",
        "030000000000000000000000",
        "/f",
    ]);
    let found = entry(StartupPlace::UserRun, "OxiMendTest").unwrap();
    assert_eq!(found.disabled, Some(true));

    // As many as the limit allows is still the whole list.
    let one = startup(Limits { items: 1, ..LIMITS });
    let folder = one
        .data()
        .unwrap()
        .iter()
        .find(|s| s.place == StartupPlace::UserFolder);
    assert_eq!(folder.unwrap().entries.status(), "data");

    let none = startup(Limits { items: 0, ..LIMITS });
    let user_run = none
        .data()
        .unwrap()
        .iter()
        .find(|s| s.place == StartupPlace::UserRun);
    assert_eq!(user_run.unwrap().entries, Answer::Partial(vec![]));
}

#[test]
fn an_entry_that_hides_or_does_not_fit_is_shown() {
    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        eprintln!("skipped: it writes to the Run key");
        return;
    }
    let (plain, hidden, large) = ("OxiMendOdd", "OxiMendOdd\0hidden", "OxiMendOddLarge");
    let _undo = Undo(|| {
        for name in [plain, hidden, large] {
            native_run(name, None);
        }
    });
    native_run(plain, Some("example.exe"));

    // Tools that ask for each value by its name stop at the zero.
    native_run(hidden, Some("example.exe /hidden"));
    let found = entry(StartupPlace::UserRun, hidden).expect("the hidden entry");
    assert!(found.hidden);
    assert_eq!(found.command.as_deref(), Some("example.exe /hidden"));
    assert!(entry(StartupPlace::UserRun, plain).is_some());

    // More than a megabyte: shown without its text, and the rest stays.
    native_run(large, Some(&"x".repeat(600_000)));
    let sources = startup(LIMITS);
    let source = &sources.data().unwrap()[0];
    assert_eq!(source.place, StartupPlace::UserRun);
    let Answer::Partial(entries) = &source.entries else {
        panic!("an unreadable entry must be told");
    };
    let found = entries.iter().find(|entry| entry.name == large);
    assert_eq!(found.expect("the large entry").command, None);
    assert!(entries.iter().any(|entry| entry.name == plain));
}
