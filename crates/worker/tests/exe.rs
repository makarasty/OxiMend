//! The shipped worker, launched the way the app does it. It uses the real folder in `ProgramData`.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test stops at the first surprise"
)]

#[path = "../../win/tests/change_support/mod.rs"]
mod change_support;
mod window;
#[path = "../../win/tests/worker_support/mod.rs"]
mod worker_support;

use std::{
    env, fs, io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{self, Command},
    ptr,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use change_support::{
    FOREIGN, Loopback, foreign_provider, hosts, hosts_with, ipv4_dns, output, set_dns,
};
use mend_core::{
    catalogue,
    contract::{
        EntryId, Failure, IpFamily, Language, Plan, ProtectedProbe, Reply, Request, Step, Target,
        Value, Verdict,
    },
    journal::State,
};
use mend_win::worker::{
    account::current_user,
    client::{Link, launch},
    dialog::ask,
    folder::program_data,
    harden::{self, POLICIES},
    host::Start,
    message::Welcome,
    pipe::Event,
};
use windows_sys::Win32::Foundation::ERROR_INVALID_IMAGE_HASH;
use windows_sys::Win32::System::{
    LibraryLoader::LoadLibraryW,
    ProcessStatus::{K32EnumProcessModules, K32GetModuleFileNameExW},
    Threading::{GetProcessId, GetProcessMitigationPolicy, ProcessRedirectionTrustPolicy},
};
use worker_support::{
    LAUNCHER_RIGHTS, Peer, Place, READY, User, alone, answers, ask as request, disposable,
    ends_within, given, kill, myself, obey,
    pc_support::{is_emulated, winhttp_proxy},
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
        if welcome != READY {
            return Ok(format!("{welcome:?}"));
        }
        say(&format!("{}", answers(&mut link)?));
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

/// The common controls that a program with our manifest gets on this Windows. The folder is named after the
/// kind of processor, and for a translated program that is not the one it was built for.
fn genuine(place: &Place) -> PathBuf {
    let answer = Peer::new(place, None).ask(&["dialog", "plain"]);
    let mut paths = answer.lines().filter(|line| line.contains("\\winsxs\\"));
    PathBuf::from(paths.next().unwrap())
}

/// Puts a changed copy of the common controls where Windows looks first for this exe. The change is in
/// a text that nothing reads, so the DLL works, but Microsoft's signature is no longer valid.
fn plant(genuine: &Path, folder: &Path, exe: &str) -> PathBuf {
    let mut dll = fs::read(genuine).unwrap();
    let text = b"This program";
    let at = dll.windows(text.len()).position(|w| w == text).unwrap();
    dll[at] = b't';
    let local = folder.join(format!("{exe}.local"));
    let place = local.join(genuine.parent().unwrap().file_name().unwrap());
    fs::create_dir_all(&place).unwrap();
    fs::write(local.join("comctl32.dll"), &dll).unwrap();
    let planted = place.join("comctl32.dll");
    fs::write(&planted, dll).unwrap();
    planted
}

fn greet(start: &Start, worker: &OwnedHandle) -> io::Result<(Link, Welcome)> {
    let mut link = Link::open(start, worker, LIMIT, Arc::new(Event::new()?))?;
    let welcome = link.hello(Language::En, LIMIT)?;
    Ok((link, welcome))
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
                let facts = fs::metadata(entry.path()).unwrap();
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

/// The rules a worker has. Windows accepts the one against generated code from a translated program and does not
/// keep it: the translation is generated code.
fn kept() -> [u32; 5] {
    [u32::from(!is_emulated()), 1, 1, 1, 1]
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
    assert_eq!(welcome, READY);
    assert!(answers(&mut link).unwrap());
    assert_eq!(policies(&first), kept());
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
    assert_eq!(answer, format!("{:?}", Welcome::Contract(Reply::Busy)));
    assert!(ends_within(&second, SOON));
    assert_eq!(real.picture(), before);
    assert!(answers(&mut link).unwrap());

    drop(link);
    assert!(ends_within(&first, SOON));
    let (start, third) = worker_for_me();
    let (link, welcome) = greet(&start, &third).unwrap();
    assert_eq!(welcome, READY);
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
        assert_eq!(answer, "true");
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

/// One full round through the shipped worker: list, plan, consent, change, check, undo.
fn round(link: &mut Link, worker: u32, entry: &str, wanted: impl Fn(&Target) -> bool) {
    let entry = catalogue::find(entry).unwrap();
    let id = EntryId(entry.id.into());
    let (token, value) = if entry.target.fixed().is_some() {
        // The one the test has set, or nothing to read.
        let value = if entry.can_be_undone() {
            Value::Absent
        } else {
            Value::Done
        };
        (None, value)
    } else {
        let listed = request(link, &Request::Targets { entry: id.clone() }).unwrap();
        let offers = listed.into_iter().flat_map(|reply| match reply {
            Reply::Targets { offers, .. } => offers,
            other => panic!("{other:?}"),
        });
        let offer = offers
            .into_iter()
            .find(|offer| wanted(&offer.target))
            .unwrap();
        (Some(offer.token), entry.new_value(&offer.present).unwrap())
    };
    let steps = vec![Step {
        entry: id,
        token,
        value,
    }];
    let applied = agreed(
        link,
        worker,
        &Request::Apply {
            plan: Plan { steps },
        },
    );
    let [
        Reply::Progress { step: 0, of: 1 },
        Reply::Result {
            session,
            change,
            state,
            fault: None,
        },
    ] = applied[..]
    else {
        panic!("{}: {applied:?}", entry.id)
    };
    let (expected, answer) = if entry.needs_restart {
        let first = Reply::Failed(Failure::RestartFirst);
        (State::NeedsRestart, vec![first])
    } else {
        (State::Applied, vec![])
    };
    assert_eq!(state, expected, "{}", entry.id);
    let verdict = Verdict::Verified;
    let checked = request(link, &Request::Checked { change, verdict }).unwrap();
    assert_eq!(checked, answer, "{}", entry.id);
    if entry.can_be_undone() {
        let undone = agreed(
            link,
            worker,
            &Request::Undo {
                session,
                keep: vec![],
            },
        );
        let state = State::Undone;
        assert_eq!(
            undone,
            [Reply::Result {
                session,
                change,
                state,
                fault: None,
            }],
            "{}",
            entry.id
        );
    }
}

/// Sends a request and clicks "yes" in the dialog of the worker.
fn agreed(link: &mut Link, worker: u32, what: &Request) -> Vec<Reply> {
    thread::scope(|scope| {
        scope.spawn(|| window::agree(worker));
        request(link, what).unwrap()
    })
}

#[test]
fn the_shipped_worker_makes_checks_and_undoes_changes() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let _real = Real::new();
    let text = b"# ours\r\n192.0.2.7 shop.example\r\n";
    let _hosts = hosts_with(text);
    let loopback = Loopback::new();
    set_dns(&loopback.guid, IpFamily::V4, "192.0.2.1 192.0.2.2");
    let dns = ipv4_dns(&loopback.guid);
    let _proxy = winhttp_proxy();
    output(
        "netsh",
        &["winhttp", "set", "proxy", "a.example:80", "<local>"],
    );
    let _provider = foreign_provider();
    let catalog = || output("netsh", &["winsock", "show", "catalog"]);
    assert!(catalog().contains(FOREIGN));
    let proxy = output("netsh", &["winhttp", "show", "proxy"]);
    assert!(proxy.contains("a.example:80"), "{proxy}");

    let (start, worker) = worker_for_me();
    let (mut link, welcome) = greet(&start, &worker).unwrap();
    assert_eq!(welcome, READY);
    assert_eq!(policies(&worker), kept());
    // SAFETY: an open handle.
    let id = unsafe { GetProcessId(worker.as_raw_handle()) };
    let ours = |target: &Target| match target {
        Target::Adapter { adapter } | Target::AdapterDns { adapter, .. } => {
            *adapter == loopback.guid
        }
        _ => true,
    };
    let probe = ProtectedProbe::DriveHealth;
    let drives = request(&mut link, &Request::Probe { probe }).unwrap();
    assert!(
        matches!(&drives[..], [Reply::Probe { answer, .. }] if answer.status() == "data"),
        "{drives:?}"
    );
    // The rules of the worker must not keep any of them from working.
    for entry in [
        "hosts_line_off",
        "adapter_dns_automatic",
        "winhttp_proxy_off",
        "dns_cache_flush",
        "adapter_restart",
        "winsock_reset",
    ] {
        round(&mut link, id, entry, ours);
    }
    assert!(!catalog().contains(FOREIGN));
    assert_eq!(fs::read(hosts()).unwrap(), text);
    assert_eq!(ipv4_dns(&loopback.guid), dns);
    assert_eq!(output("netsh", &["winhttp", "show", "proxy"]), proxy);

    // A no changes nothing. Closing the window is one.
    let entry = EntryId("dns_cache_flush".into());
    let steps = vec![Step {
        entry,
        token: None,
        value: Value::Done,
    }];
    let journal = program_data().unwrap().join(r"OxiMend\journal");
    let before = fs::metadata(&journal).unwrap().len();
    let refused = thread::scope(|scope| {
        scope.spawn(|| window::click_in(window::dialog_of(id), 2));
        request(
            &mut link,
            &Request::Apply {
                plan: Plan { steps },
            },
        )
        .unwrap()
    });
    assert_eq!(refused, [Reply::Declined]);
    assert_eq!(fs::metadata(&journal).unwrap().len(), before);
    drop(link);
    assert!(ends_within(&worker, SOON));
}

#[test]
fn a_planted_copy_of_the_common_controls_is_not_loaded() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let genuine = genuine(&place);
    let ask = |order: &str, how: &str| {
        let mut dll = PathBuf::new();
        let peer = Peer::prepared(&place, None, |folder| {
            dll = plant(&genuine, folder, "peer.exe");
        });
        if order == "load" {
            peer.ask(&[order, how, dll.to_str().unwrap()])
        } else {
            peer.ask(&[order, how])
        }
    };
    // The rule itself: the changed DLL works, and only the rule keeps it out.
    assert_eq!(ask("load", "plain"), "0", "or this test proves nothing");
    let error = ask("load", "hardened");
    assert_eq!(error, ERROR_INVALID_IMAGE_HASH.to_string());

    // The dialog in such a folder. Windows ignores the folder for a program with a manifest unless a
    // developer switch is on, so the real library is found.
    let answer = ask("dialog", "hardened");
    let (shown, loaded) = answer.split_once('\n').unwrap();
    assert_eq!(shown, "true");
    assert!(
        loaded.contains("comctl32.dll") && !loaded.contains(".local\\"),
        "{loaded}"
    );

    // The shipped exe beside such a folder still works and loads nothing from it.
    let _real = Real::new();
    let exe = place.0.join("OxiMendWorker.exe");
    fs::copy(WORKER, &exe).unwrap();
    plant(&genuine, &place.0, "OxiMendWorker.exe");
    let start = Start::new().unwrap();
    let worker = launch(&exe, &start).unwrap();
    let (mut link, welcome) = greet(&start, &worker).unwrap();
    assert_eq!(welcome, READY);
    assert!(answers(&mut link).unwrap());
    assert_eq!(policies(&worker), kept());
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
