#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers of a test")]

use std::{env, fs, path::PathBuf, process::Command, time::Duration};

use mend_core::probe::{
    Answer, Limits,
    startup::{StartupEntry, StartupPlace},
};
use mend_win::probe::{startup::startup, throttle::throttle};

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
    let _undo = Undo(|| {
        reg(&["delete", run, "/v", "OxiMendTest", "/f"]);
        reg(&["delete", run32, "/v", "OxiMendTest32", "/f", "/reg:32"]);
        reg(&["delete", switch, "/v", "OxiMendTest", "/f"]);
        fs::remove_file(&file).unwrap();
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
        (found.command.as_str(), found.disabled),
        ("example.exe /quiet", false)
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
    assert!(
        entry(StartupPlace::UserRun, "OxiMendTest")
            .unwrap()
            .disabled
    );

    let none = startup(Limits { items: 0, ..LIMITS });
    let user_run = none
        .data()
        .unwrap()
        .iter()
        .find(|s| s.place == StartupPlace::UserRun);
    assert_eq!(user_run.unwrap().entries, Answer::Partial(vec![]));
}
