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
    Limits,
    drive::Health,
    events::{Channel, DEFAULT_LEVELS},
};
use mend_win::probe::{
    drive, events,
    network::{self, Route},
    passport, startup, throttle,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{
            CREATE_NO_WINDOW, CreateProcessWithLogonW, GetCurrentProcess, GetExitCodeProcess,
            LOGON_WITH_PROFILE, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
            WaitForSingleObject,
        },
    },
    UI::Shell::IsUserAnAdmin,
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
        ($name:expr, $answer:expr) => {
            show($name, $answer.status(), &$answer)
        };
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
    let folder = env::var("ProgramData").unwrap() + r"\" + &user;
    let _undo = Undo(|| {
        let _ = Command::new("net")
            .args(["user", &user, "/delete"])
            .output();
        let _ = fs::remove_dir_all(&folder);
        // The profile folder and its registry hive.
        let forget = format!(
            "Get-CimInstance Win32_UserProfile | Where-Object LocalPath -Like '*\\{user}*' | Remove-CimInstance"
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-Command", &forget])
            .output();
    });
    let added = Command::new("net")
        .args(["user", &user, &password, "/add"])
        .output()
        .unwrap();
    assert!(added.status.success(), "{added:?}");
    fs::create_dir(&folder).unwrap();
    let exe = format!(r"{folder}\probe.exe");
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();

    let code = run_as(&user, &password, &exe, "--exact second_user --ignored");
    assert_eq!(code, 0);
    let text = fs::read_to_string(format!(r"{folder}\{RESULT}")).unwrap();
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

    let begun = Instant::now();
    let steps = network::steps(LIMITS);
    let network = begun.elapsed();
    assert!(steps.link.data().is_some());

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
    println!("  first {cold:?}, second {warm:?}, its network steps alone {network:?}");
    println!(
        "  private memory {} KB before, {} KB after, {} KB at the peak",
        kb(before),
        kb(after),
        kb(peak)
    );
    assert!(cold < LIMITS.time + Duration::from_secs(1));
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
