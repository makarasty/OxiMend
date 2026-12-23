//! The shipped worker, launched the way the app does it. It uses the real folder in `ProgramData`.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

#[path = "../../win/tests/worker_support/mod.rs"]
mod worker_support;

use std::{
    fs, io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{self, Command},
    sync::Arc,
    time::{Duration, Instant},
};

use mend_win::worker::{
    account::current_user,
    client::{Link, launch},
    folder::program_data,
    harden::POLICIES,
    host::Start,
    message::{Language, Reply, Request, Welcome},
    pipe::Event,
};
use windows_sys::Win32::System::Threading::GetProcessMitigationPolicy;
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
        let ["talk", pipe, worker] = order else {
            return Err(io::ErrorKind::InvalidInput.into());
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

fn policies(process: &OwnedHandle) -> [u32; 3] {
    POLICIES.map(|policy| {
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
    assert_eq!(policies(&first), [1, 1, 1]);
    assert_eq!(
        policies(&myself()),
        [0, 0, 0],
        "or the line above proves nothing"
    );

    let before = real.picture();
    assert!(before.len() >= 4, "{before:?}");
    let (place, user) = (Place::new(), User::new());
    let app = Peer::new(&place, Some(&user));
    let (start, second) = worker_for(&app, &user);
    let handle = app.give(&second, LAUNCHER_RIGHTS);
    let answer = app.ask(&format!("talk {} {handle}", start.pipe));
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
        let answer = app.ask(&format!("talk {} {handle}", start.pipe));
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
