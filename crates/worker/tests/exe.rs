//! The shipped worker, launched the way the app does it. It uses the real folder in `ProgramData`.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

#[path = "../../win/tests/worker_support/mod.rs"]
mod worker_support;

use std::{
    env, fs, io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{self, Command},
    ptr,
    sync::Arc,
    time::{Duration, Instant},
};

use mend_win::worker::{
    account::current_user,
    client::{Link, launch},
    dialog::ask,
    folder::program_data,
    harden::{self, POLICIES},
    host::Start,
    message::{Language, Reply, Request, Welcome},
    pipe::Event,
};
use windows_sys::Win32::System::{
    LibraryLoader::LoadLibraryW,
    ProcessStatus::{K32EnumProcessModules, K32GetModuleFileNameExW},
    Threading::{GetProcessMitigationPolicy, ProcessRedirectionTrustPolicy},
};
use worker_support::{
    LAUNCHER_RIGHTS, Peer, Place, User, alone, disposable, ends_within, given, kill, myself, obey,
    say,
};

const WORKER: &str = env!("CARGO_BIN_EXE_OxiMendWorker");
const LIMIT: Duration = Duration::from_secs(20);
const SOON: Duration = Duration::from_secs(5);

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| {
        let (pipe, worker) = match order {
            ["talk", pipe, worker] => (pipe, worker),
            ["dialog", how] => return dialog(how),
            ["load", how, dll] => return load(how, dll),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let start = Start {
            pipe: (*pipe).into(),
            app_pid: process::id(),
            user: current_user()?,
        };
        let (mut link, welcome) = greet(&start, &given(worker))?;
        if welcome != (Welcome::Ready {}) {
            return Ok(format!("{welcome:?}"));
        }
        let reply = ping(&mut link)?;
        say(&format!("{welcome:?} {reply:?}"));
        // Holds the connection until the worker goes.
        link.receive::<Reply>(LIMIT)?;
        Ok(String::new())
    });
}

/// Opens the dialog and lets it close itself. Answers with the result and the copies of the common
/// controls that this process has loaded.
fn dialog(how: &str) -> io::Result<String> {
    prepare(how)?;
    let shown = ask(Language::En, &[], &|| true).is_ok();
    Ok(format!(
        "{shown}\n{}",
        common_controls(&myself()).join("\n")
    ))
}

/// Does what `main` of the worker does first, with or without the rules.
fn prepare(how: &str) -> io::Result<()> {
    mend_win::dll::only_from_system32()?;
    if how == "hardened" {
        harden::apply()?;
    }
    Ok(())
}

/// Loads a DLL by its full path. Answers with the error code, 0 for none.
fn load(how: &str, dll: &str) -> io::Result<String> {
    prepare(how)?;
    let dll: Vec<u16> = dll.encode_utf16().chain([0]).collect();
    // SAFETY: a zero-terminated path. The DLL is a copy of a Windows one with one changed letter.
    let module = unsafe { LoadLibraryW(dll.as_ptr()) };
    let error = io::Error::last_os_error().raw_os_error();
    Ok(if module.is_null() { error.unwrap() } else { 0 }.to_string())
}

/// Paths of every comctl32.dll in a process.
fn common_controls(process: &OwnedHandle) -> Vec<String> {
    let mut modules = [ptr::null_mut(); 1024];
    let mut size = 0;
    // SAFETY: an open handle with full access and a buffer of the given size.
    let ok = unsafe {
        K32EnumProcessModules(
            process.as_raw_handle(),
            modules.as_mut_ptr(),
            u32::try_from(size_of_val(&modules)).unwrap(),
            &raw mut size,
        )
    };
    assert!(ok != 0, "{}", io::Error::last_os_error());
    modules
        .iter()
        .take_while(|module| !module.is_null())
        .map(|&module| {
            let mut path = [0u16; 1024];
            // SAFETY: as above; the module was listed a moment ago.
            let length = unsafe {
                K32GetModuleFileNameExW(process.as_raw_handle(), module, path.as_mut_ptr(), 1024)
            };
            String::from_utf16_lossy(&path[..length as usize]).to_lowercase()
        })
        .filter(|path| path.ends_with("comctl32.dll"))
        .collect()
}

/// Puts a changed copy of the common controls where Windows looks first for this exe. The change is in
/// a text that nothing reads, so the DLL works, but Microsoft's signature is no longer valid.
fn plant(folder: &Path, exe: &str) -> PathBuf {
    const ASSEMBLY: &str = "amd64_microsoft.windows.common-controls_6595b64144ccf1df_6.0.";
    let windows = PathBuf::from(env::var_os("SystemRoot").unwrap());
    let local = folder.join(format!("{exe}.local"));
    let mut planted = None;
    for entry in fs::read_dir(windows.join("WinSxS")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(ASSEMBLY) {
            continue;
        }
        let mut dll = fs::read(entry.path().join("comctl32.dll")).unwrap();
        let text = b"This program";
        let at = dll.windows(text.len()).position(|w| w == text).unwrap();
        dll[at] = b't';
        let place = local.join(name);
        fs::create_dir_all(&place).unwrap();
        fs::write(place.join("comctl32.dll"), &dll).unwrap();
        fs::write(local.join("comctl32.dll"), dll).unwrap();
        planted = Some(place.join("comctl32.dll"));
    }
    planted.unwrap()
}

fn greet(start: &Start, worker: &OwnedHandle) -> io::Result<(Link, Welcome)> {
    let mut link = Link::open(start, worker, LIMIT, Arc::new(Event::new()?))?;
    let welcome = link.hello(Language::En, LIMIT)?;
    Ok((link, welcome))
}

fn ping(link: &mut Link) -> io::Result<Reply> {
    link.send(&Request::Ping {}, LIMIT)?;
    link.receive(LIMIT)
}

/// Starts the worker for this process. With UAC off, as on the runner, Windows asks nothing.
fn worker_for_me() -> (Start, OwnedHandle) {
    let start = Start::new().unwrap();
    let process = launch(Path::new(WORKER), &start).unwrap();
    (start, process)
}

/// Starts the worker for an app under another account.
fn worker_for(app: &Peer, user: &User) -> (Start, OwnedHandle) {
    let start = Start {
        app_pid: app.pid,
        user: user.sid.clone(),
        ..Start::new().unwrap()
    };
    let process = launch(Path::new(WORKER), &start).unwrap();
    (start, process)
}

/// The real folder, removed again after the test.
struct Real(PathBuf);

impl Real {
    fn new() -> Self {
        let path = program_data().unwrap().join("OxiMend");
        assert!(!path.exists(), "a leftover of another test");
        Self(path)
    }

    fn picture(&self) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let mut all: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let facts = entry.metadata().unwrap();
                (entry.path(), facts.len(), facts.modified().unwrap())
            })
            .collect();
        all.sort();
        all
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn policies(process: &OwnedHandle) -> [u32; 5] {
    let [a, b, c, d] = POLICIES;
    [a, b, c, d, ProcessRedirectionTrustPolicy].map(|policy| {
        let mut flags = 0u32;
        // SAFETY: an open handle; each of these policies is one 32-bit set of flags.
        let ok = unsafe {
            GetProcessMitigationPolicy(
                process.as_raw_handle(),
                policy,
                (&raw mut flags).cast(),
                size_of::<u32>(),
            )
        };
        assert!(ok != 0, "{}", io::Error::last_os_error());
        flags & 1
    })
}

#[test]
fn a_second_worker_is_busy_and_the_first_one_ends_with_its_app() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let real = Real::new();
    let (start, first) = worker_for_me();
    let (mut link, welcome) = greet(&start, &first).unwrap();
    assert_eq!(welcome, Welcome::Ready {});
    assert_eq!(ping(&mut link).unwrap(), Reply::Pong {});
    assert_eq!(policies(&first), [1; 5]);
    assert_eq!(
        policies(&myself()),
        [0; 5],
        "or the line above proves nothing"
    );

    let before = real.picture();
    assert!(before.len() >= 4, "{before:?}");
    let (place, user) = (Place::new(), User::new());
    let app = Peer::new(&place, Some(&user));
    let (start, second) = worker_for(&app, &user);
    let handle = app.give(&second, LAUNCHER_RIGHTS);
    let answer = app.ask(&["talk", &start.pipe, &handle]);
    assert_eq!(answer, "Busy");
    assert!(ends_within(&second, SOON));
    assert_eq!(real.picture(), before);
    assert_eq!(ping(&mut link).unwrap(), Reply::Pong {});

    drop(link);
    assert!(ends_within(&first, SOON));
    let (start, third) = worker_for_me();
    let (link, welcome) = greet(&start, &third).unwrap();
    assert_eq!(welcome, Welcome::Ready {});
    drop(link);
    assert!(ends_within(&third, SOON));
}

#[test]
fn an_app_of_another_account_works_with_it_and_neither_outlives_the_other() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let _real = Real::new();
    let (place, user) = (Place::new(), User::new());
    for kill_app in [true, false] {
        let app = Peer::new(&place, Some(&user));
        let (start, worker) = worker_for(&app, &user);
        let handle = app.give(&worker, LAUNCHER_RIGHTS);
        let answer = app.ask(&["talk", &start.pipe, &handle]);
        assert_eq!(answer, "Ready Pong");
        assert!(!ends_within(&worker, Duration::from_millis(500)));
        if kill_app {
            app.kill();
            assert!(ends_within(&worker, SOON));
        } else {
            kill(&worker);
            assert_eq!(app.hear(), "error UnexpectedEof");
        }
    }
}

#[test]
fn a_planted_copy_of_the_common_controls_is_not_loaded() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let ask = |order: &str, how: &str| {
        let mut dll = PathBuf::new();
        let peer = Peer::prepared(&place, None, |folder| dll = plant(folder, "peer.exe"));
        if order == "load" {
            peer.ask(&[order, how, dll.to_str().unwrap()])
        } else {
            peer.ask(&[order, how])
        }
    };
    // TEMP
    let key = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
    worker_support::run(
        "reg",
        &[
            "add",
            key,
            "/v",
            "DevOverrideEnable",
            "/t",
            "REG_DWORD",
            "/d",
            "1",
            "/f",
        ],
    );
    for (order, how) in [
        ("load", "plain"),
        ("load", "hardened"),
        ("dialog", "plain"),
        ("dialog", "hardened"),
    ] {
        eprintln!("DIAG {order} {how}: {:?}", ask(order, how));
    }
    worker_support::run("reg", &["delete", key, "/v", "DevOverrideEnable", "/f"]);
    for (order, how) in [("dialog", "plain"), ("dialog", "hardened")] {
        eprintln!("DIAG off {order} {how}: {:?}", ask(order, how));
    }
    assert!(place.0.as_os_str().is_empty(), "TEMP");

    // The shipped exe in such a folder still works and loads nothing from it.
    let _real = Real::new();
    let exe = place.0.join("OxiMendWorker.exe");
    fs::copy(WORKER, &exe).unwrap();
    plant(&place.0, "OxiMendWorker.exe");
    let start = Start::new().unwrap();
    let worker = launch(&exe, &start).unwrap();
    let (mut link, welcome) = greet(&start, &worker).unwrap();
    assert_eq!(welcome, Welcome::Ready {});
    assert_eq!(ping(&mut link).unwrap(), Reply::Pong {});
    assert_eq!(policies(&worker), [1; 5]);
    let loaded = common_controls(&worker);
    assert!(
        !loaded.iter().any(|path| path.contains(".local\\")),
        "{loaded:?}"
    );
    drop(link);
    assert!(ends_within(&worker, SOON));
}

#[test]
fn it_leaves_when_no_app_comes_or_the_arguments_are_wrong() {
    if !disposable() {
        return;
    }
    // Neither case gets as far as the folder.
    let (_, lonely) = worker_for_me();
    for arguments in [&["--yes"][..], &["x", "1", "S-1-1-0"], &[]] {
        let status = Command::new(WORKER).args(arguments).status().unwrap();
        assert_eq!(status.code(), Some(1), "{arguments:?}");
    }
    let started = Instant::now();
    assert!(!ends_within(&lonely, SOON), "it has to wait for its app");
    assert!(ends_within(&lonely, Duration::from_secs(40)));
    assert!(started.elapsed() > Duration::from_secs(20));
}

#[test]
fn the_manifest_is_inside() {
    let exe = fs::read(WORKER).unwrap();
    for part in [
        "asInvoker",
        "longPathAware",
        "UTF-8</activeCodePage>",
        "Common-Controls",
    ] {
        let found = exe
            .windows(part.len())
            .any(|bytes| bytes == part.as_bytes());
        assert!(found, "{part}");
    }
}
