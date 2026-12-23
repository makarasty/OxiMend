//! Every probe at once: what it may read as which user, what it costs, and a run by hand on a
//! real PC.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers of a test")]

use std::{
    collections::BTreeMap,
    env, fmt,
    fmt::Write,
    fs,
    hash::{BuildHasher, RandomState},
    process::{self, Command},
    ptr, thread,
    time::{Duration, Instant},
};

use mend_core::probe::{
    Answer, Limits,
    drive::Health,
    events::{Channel, DEFAULT_LEVELS},
};
use mend_win::probe::{
    drive, events,
    network::{self, PUBLIC_DNS, Route},
    passport, startup, throttle,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree, WAIT_OBJECT_0},
    Security::{Authorization::ConvertSidToStringSidW, LookupAccountNameW},
    System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{
            CREATE_NO_WINDOW, CreateProcessWithLogonW, GetCurrentProcess, GetExitCodeProcess,
            LOGON_WITH_PROFILE, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
            WaitForSingleObject,
        },
    },
    UI::Shell::{DeleteProfileW, IsUserAnAdmin},
};

const LIMITS: Limits = Limits {
    time: Duration::from_secs(20),
    items: 100,
};
const RESULT: &str = "result.txt";
/// Only administrators may read this log, so it proves that the second user is an ordinary one.
const CONTROL: &str = "control: Security log";

/// Runs every probe. `show` gets each answer with its name and status.
fn every_probe(mut show: impl FnMut(&str, &str, &dyn fmt::Debug)) {
    macro_rules! show {
        ($name:expr, $answer:expr) => {{
            // Once: many of these are probes, not values.
            let answer = &$answer;
            show($name, answer.status(), answer);
        }};
    }
    let facts = passport::passport(LIMITS);
    show!("Windows build", facts.windows);
    show!("memory", facts.memory);
    show!("physical cores", facts.cores);
    show!("GPUs", facts.gpus);
    show!("disks", facts.disks);
    for disk in facts
        .disks
        .data()
        .into_iter()
        .flatten()
        .filter(|disk| disk.system)
    {
        show!("disks: free space", disk.space);
    }
    show!("power plan", facts.power_plan);
    show!("link", facts.network.link);
    show!("addresses", facts.network.addresses);
    show!("gateways", facts.network.gateways);
    show!("system DNS", facts.network.system_dns);
    show!("another DNS", facts.network.other_dns);
    show!("HTTPS", facts.network.https);

    let proxy = network::proxy(LIMITS);
    show!("proxy", proxy);
    if let Some(proxy) = proxy.data() {
        show!("proxy: user", proxy.user);
        show!("proxy: services", proxy.services);
        show!("proxy: policy", proxy.policy);
    }
    show!(
        "HTTPS past the proxy",
        network::https(LIMITS, Route::Direct)
    );
    show!("HTTPS again", network::https(LIMITS, Route::AsConfigured));
    show!("DNS settings", network::dns_settings(LIMITS));
    show!("tunnels", network::tunnels(LIMITS));
    show!("hosts file", network::hosts(LIMITS));
    let management = network::management(LIMITS);
    show!("management", management);
    if let Some(management) = management.data() {
        show!("management: domain", management.domain);
        show!("management: Entra", management.entra);
        show!("management: MDM", management.mobile_device_management);
    }

    let log = |channel| events::by_level(LIMITS, channel, &DEFAULT_LEVELS);
    show!("System log", log(Channel::System));
    show!("Application log", log(Channel::Application));
    show!("hardware events", events::hardware(LIMITS));

    let drives = drive::drives(LIMITS);
    show!("drives", drives);
    for (index, drive) in drives.data().into_iter().flatten().enumerate() {
        let bus = drive.model.data().map(|model| model.bus);
        show!(&format!("drive {index}: model"), drive.model);
        show!(&format!("drive {index}: health, {bus:?}"), drive.health);
        if let Some(Health::Sata(health)) = drive.health.data() {
            show!(
                &format!("drive {index}: prediction"),
                health.predicts_failure
            );
            show!(&format!("drive {index}: attributes"), health.attributes);
        }
    }

    let throttle = throttle::throttle(LIMITS);
    show!("throttle", throttle);
    if let Some(facts) = throttle.data() {
        show!("throttle: power source", facts.power);
        show!("throttle: load", facts.load_percent);
        show!("throttle: clock", facts.clock_percent);
        show!("throttle: limit", facts.limit_percent);
        show!("throttle: limit flags", facts.limit_flags);
        show!("throttle: thermal zones", facts.zones);
    }

    let startup = startup::startup(LIMITS);
    show!("start-up", startup);
    for source in startup.data().into_iter().flatten() {
        show!(&format!("start-up: {:?}", source.place), source.entries);
    }
    show!(CONTROL, events::search(LIMITS, "Security", "*".into()));
}

/// Status and milliseconds by name. The parts of one answer carry the time of the first of them.
fn statuses() -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    let mut last = Instant::now();
    every_probe(|name, status, _| {
        let took = last.elapsed().as_millis();
        all.insert(name.into(), format!("{status} {took}"));
        last = Instant::now();
    });
    all
}

fn status(cell: &str) -> &str {
    cell.split(' ').next().unwrap_or_default()
}

fn is_admin() -> bool {
    // SAFETY: takes nothing.
    unsafe { IsUserAnAdmin() != 0 }
}

/// Started by `report_rights` as the second user. Writes beside its own exe.
#[test]
#[ignore = "started by report_rights as another user"]
fn second_user() {
    let mut text = format!("admin\t{}\n", is_admin());
    for (name, status) in statuses() {
        let _ = writeln!(text, "{name}\t{status}");
    }
    let path = env::current_exe().unwrap().with_file_name(RESULT);
    fs::write(path, text).unwrap();
}

struct Undo<F: FnMut()>(F);

impl<F: FnMut()> Drop for Undo<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Runs a program as another user, with that user's own registry, and waits for it.
fn run_as(user: &str, password: &str, exe: &str, arguments: &str) -> u32 {
    let (user, password, domain) = (wide(user), wide(password), wide("."));
    let program = wide(exe);
    let mut line = wide(&format!("\"{exe}\" {arguments}"));
    let startup = STARTUPINFOW {
        cb: u32::try_from(size_of::<STARTUPINFOW>()).unwrap(),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: every string is zero-terminated and outlives the call, the command line is writable,
    // and both handles are closed once.
    unsafe {
        let done = CreateProcessWithLogonW(
            user.as_ptr(),
            domain.as_ptr(),
            password.as_ptr(),
            LOGON_WITH_PROFILE,
            program.as_ptr(),
            line.as_mut_ptr(),
            CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            &raw const startup,
            &raw mut process,
        );
        assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
        let ended = WaitForSingleObject(process.hProcess, 150_000) == WAIT_OBJECT_0;
        if !ended {
            TerminateProcess(process.hProcess, 1);
        }
        let mut code = 0;
        GetExitCodeProcess(process.hProcess, &raw mut code);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
        assert!(ended, "the second user's run hangs");
        code
    }
}

/// An account made for one test. Goes with everything Windows made for it, found by its SID: a name
/// may belong to somebody else.
struct Account {
    name: String,
}

impl Account {
    /// Fails when the name is taken, so only an account of our own is ever deleted.
    fn new(name: &str, password: &str) -> Self {
        let added = Command::new("net")
            .args(["user", name, password, "/add"])
            .output()
            .unwrap();
        assert!(added.status.success(), "{added:?}");
        Self { name: name.into() }
    }

    fn sid(&self) -> Option<Vec<u16>> {
        let name = wide(&self.name);
        // A SID has at most 68 bytes and is aligned to four.
        let (mut sid, mut size) = ([0_u32; 17], 68);
        let (mut domain, mut length, mut kind) = ([0; 256], 256, 0);
        let mut text = ptr::null_mut();
        // SAFETY: the sizes are those of the buffers, and Windows' string is copied, then freed once.
        unsafe {
            let found = LookupAccountNameW(
                ptr::null(),
                name.as_ptr(),
                sid.as_mut_ptr().cast(),
                &raw mut size,
                domain.as_mut_ptr(),
                &raw mut length,
                &raw mut kind,
            );
            if found == 0 || ConvertSidToStringSidW(sid.as_mut_ptr().cast(), &raw mut text) == 0 {
                return None;
            }
            let units = (0..256).take_while(|&at| *text.add(at) != 0).count();
            let copy = std::slice::from_raw_parts(text, units + 1).to_vec();
            LocalFree(text.cast());
            Some(copy)
        }
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        // Windows lets go of the profile a moment after the last program of the user has ended.
        let gone = self.sid().is_some_and(|sid| {
            (0..20).any(|_| {
                // SAFETY: the SID is zero-terminated; the other two may be null.
                let done = unsafe { DeleteProfileW(sid.as_ptr(), ptr::null(), ptr::null()) } != 0;
                if !done {
                    thread::sleep(Duration::from_millis(500));
                }
                done
            })
        });
        if !gone {
            eprintln!("the profile of {} stays", self.name);
        }
        let deleted = Command::new("net")
            .args(["user", &self.name, "/delete"])
            .output();
        if !deleted.is_ok_and(|output| output.status.success()) {
            eprintln!("the account {} stays", self.name);
        }
    }
}

#[test]
fn report_rights() {
    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        eprintln!("skipped: it creates a user account");
        return;
    }
    let user = format!("oximend{}", process::id());
    // Longer than 14 characters and "net user" asks a question.
    let password = format!(
        "Aa1!{:010}",
        RandomState::new().hash_one(0) % 10_000_000_000
    );
    let account = Account::new(&user, &password);
    let folder = env::var("ProgramData").unwrap() + r"\" + &user;
    fs::create_dir(&folder).unwrap();
    let _undo = Undo(|| fs::remove_dir_all(&folder).unwrap_or_else(|error| eprintln!("{error}")));
    let exe = format!(r"{folder}\probe.exe");
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();

    let code = run_as(&user, &password, &exe, "--exact second_user --ignored");
    assert_eq!(code, 0);
    let text = fs::read_to_string(format!(r"{folder}\{RESULT}")).unwrap();
    let sid = account.sid().expect("a SID");
    let profiles = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\".to_owned()
        + &String::from_utf16_lossy(&sid[..sid.len() - 1]);
    let has_profile = || {
        let output = Command::new("reg").args(["query", &profiles]).output();
        output.unwrap().status.success()
    };
    assert!(has_profile());
    drop(account);
    assert!(!has_profile());
    let theirs: BTreeMap<&str, &str> = text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let ours = statuses();

    println!(
        "{:<36}{:<20}second user",
        "probe, milliseconds", "administrator"
    );
    for (name, cell) in &ours {
        println!(
            "{name:<36}{cell:<20}{}",
            theirs.get(name.as_str()).unwrap_or(&"-")
        );
    }
    assert!(is_admin());
    assert_eq!(theirs["admin"], "false");
    assert!(["data", "partial"].contains(&status(&ours[CONTROL])));
    assert_eq!(status(theirs[CONTROL]), "access_denied");
    for (name, cell) in &theirs {
        let refused = ["access_denied", "failed", "timeout"].contains(&status(cell));
        assert!(!refused || *name == CONTROL, "{name}: {cell}");
    }
}

fn private_bytes() -> (usize, usize) {
    let size = u32::try_from(size_of::<PROCESS_MEMORY_COUNTERS_EX>()).unwrap();
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the longer struct starts with the fields of the shorter one, and its size is given.
    let done = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut memory).cast(), size) };
    assert_ne!(done, 0);
    (memory.PrivateUsage, memory.PeakPagefileUsage)
}

/// One after another, each on its own.
fn time_steps() -> Vec<(&'static str, Duration)> {
    fn step<T>(
        name: &'static str,
        read: impl FnOnce(Limits) -> Answer<T>,
    ) -> (&'static str, Duration) {
        let begun = Instant::now();
        let answer = read(LIMITS);
        assert!(answer.data().is_some(), "{name}: {}", answer.status());
        (name, begun.elapsed())
    }
    vec![
        step("Windows build", passport::windows),
        step("memory", passport::memory),
        step("physical cores", passport::cores),
        step("GPUs", passport::gpus),
        step("disks", passport::disks),
        step("power plan", passport::power_plan),
        step("link", network::link),
        step("addresses", network::addresses),
        step("gateways", network::gateways),
        step("system DNS", network::system_dns),
        step("another DNS", |limits| {
            network::other_dns(limits, PUBLIC_DNS)
        }),
        step("HTTPS", |limits| {
            network::https(limits, Route::AsConfigured)
        }),
    ]
}

/// The CI profile runs it alone: a neighbour that sets a dead proxy would be measured too.
#[test]
fn report_passport_cost() {
    let (before, _) = private_bytes();
    let begun = Instant::now();
    let first = passport::passport(LIMITS);
    let cold = begun.elapsed();
    let begun = Instant::now();
    drop(passport::passport(LIMITS));
    let warm = begun.elapsed();
    // The passport's threads are gone by now or on their way.
    thread::sleep(Duration::from_millis(200));
    let (after, peak) = private_bytes();
    let steps = time_steps();

    let kb = |bytes: usize| bytes / 1024;
    println!(
        "passport on {} {}, {} cores, {} MB RAM, {} build",
        env::var("ImageOS").unwrap_or_else(|_| "a PC".into()),
        env::var("ImageVersion").unwrap_or_default(),
        first.cores.data().unwrap(),
        first.memory.data().unwrap().total_bytes >> 20,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
    );
    println!("  first {cold:.0?}, second {warm:.0?}; then each step alone:");
    for (name, took) in &steps {
        println!("  {name:<16}{took:.1?}");
    }
    println!(
        "  private memory {} KB before, {} KB after, {} KB at the peak",
        kb(before),
        kb(after),
        kb(peak)
    );
    // Both bounds are about three times what the runner needs.
    assert!(cold < Duration::from_secs(5), "{cold:?}");
    assert!(peak < 10 << 20, "{peak} bytes");
}

/// Read-only. The output holds facts about the PC: keep it out of the repository.
#[test]
#[ignore = "by hand on a real PC, see docs/PROBES.md"]
fn real_pc() {
    println!("administrator: {}", is_admin());
    every_probe(|name, status, answer| {
        println!("{name}: {status}");
        if name != CONTROL {
            println!("{answer:#?}\n");
        }
    });
}

/// For one CI run: the cost of a release build. Removed with the next commit.
#[test]
fn report_release_cost_once() {
    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        return;
    }
    let output = Command::new(env!("CARGO"))
        .args(["test", "--locked", "--release", "-p", "mend-win"])
        .args(["--test", "probe_report", "--"])
        .args(["--exact", "report_passport_cost", "--nocapture"])
        .output()
        .unwrap();
    println!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(output.status.success(), "{output:?}");
}
