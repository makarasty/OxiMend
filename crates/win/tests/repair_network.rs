//! The repair of the network on a real Windows, through what a window would use. The tests break the
//! network of the runner for programs like this one and put it back.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test stops at the first surprise"
)]

mod change_support;
mod worker_support;

use std::{
    collections::VecDeque,
    fs, io,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use change_support::{AtEnd, hosts, hosts_with, ipv4_dns, output, set_dns};
use mend_core::{
    catalogue,
    contract::{
        EntryId, Fault, IpFamily, Language, Plan, Precondition, Scope, Step, Target, Value,
    },
    journal::{BootId, Journal, SessionId, State},
    machine::Machine,
    policy::{self, Tokens},
    probe::{Limits as ProbeLimits, network::Origin},
    repair::{Cause, Certainty, Finding, Helped, Reach, Remedy, Why},
};
use mend_win::{
    change::{Pc, System, serve},
    probe::network,
    repair::{self, End, Event, Offer, Open, Run, Say, Setup, Trouble, Wait},
    worker::{
        account::current_user,
        host::{Limits, Start},
    },
};
use windows_sys::Win32::Foundation::ERROR_CANCELLED;
use worker_support::{
    Peer, Place, User, alone, disposable, kill, myself, obey,
    pc_support::{INTERNET_SETTINGS, Saved, set_user_proxy, user_proxy},
    run, say, with_consent,
};

const BLOCKED: &str = "127.0.0.1 learn.microsoft.com cp.cloudflare.com";

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| {
        let (base, pipe, app) = match order {
            ["serve", base, pipe, app] => (base, pipe, app),
            ["read", guid] => return Ok(preview(guid)),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let start = Start {
            pipe: (*pipe).into(),
            app_pid: app.parse().unwrap(),
            user: current_user()?,
        };
        // Nobody answers the question. The test ends this process while it is on the screen.
        let consent = |_, _: &[String], stop: &dyn Fn() -> bool| {
            say("asked");
            while !stop() {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(false)
        };
        serve(&start, Path::new(base), Limits::default(), &consent)?;
        Ok(String::new())
    });
}

/// What the app shows as the old value of each kind of system setting.
fn preview(guid: &str) -> String {
    let adapter = || guid.to_owned();
    let family = IpFamily::V4;
    let targets = [
        Target::HostsLine { line: 0 },
        Target::AdapterDns {
            adapter: adapter(),
            family,
        },
        Target::Adapter { adapter: adapter() },
        Target::WinHttpProxy,
    ];
    let mut pc = Pc::<System>::look("none".as_ref());
    let values = targets.map(|target| pc.read(&target));
    let automatic = Target::AdapterDns {
        adapter: adapter(),
        family,
    };
    let holds = pc.holds(Precondition::AddressIsAutomatic, &automatic);
    format!("{values:?} {holds:?}")
}

/// The app runs without administrator rights and still has to say what a change would replace.
#[test]
fn an_ordinary_user_sees_the_old_values() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let (place, user) = (Place::new(), User::new());
    let _hosts = hosts_with(b"192.0.2.1 a.example\r\n");
    let (guid, _) = main_adapter();
    let mine = preview(&guid);
    assert!(!mine.contains("Err"), "{mine}");
    let peer = Peer::new(&place, Some(&user));
    assert_eq!(peer.ask(&["read", &guid]), mine);
}

/// How the next question of the worker is answered. Without one it is a yes.
#[derive(Clone, Copy, PartialEq)]
enum Click {
    No,
    /// The person looks at the dialog until it goes away.
    Nothing,
}

/// What the window and the worker of a test have in common.
#[derive(Clone, Default)]
struct Desk {
    clicks: Arc<Mutex<VecDeque<Click>>>,
    /// How often Windows was asked for a worker.
    launches: Arc<AtomicU32>,
    /// The next prompts of Windows that the person refuses.
    refusals: Arc<AtomicU32>,
}

impl Desk {
    /// Launches a worker on a thread of this process. Its journal lies in `base`.
    fn launch(&self, base: PathBuf) -> Box<repair::Launch> {
        let desk = self.clone();
        Box::new(move |start| {
            desk.launches.fetch_add(1, Ordering::Relaxed);
            let refused = desk
                .refusals
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    left.checked_sub(1)
                });
            if refused.is_ok() {
                return Err(io::Error::from_raw_os_error(ERROR_CANCELLED.cast_signed()));
            }
            let (start, base, clicks) = (start.clone(), base.clone(), Arc::clone(&desk.clicks));
            thread::spawn(move || {
                let consent = |_, _: &[String], stop: &dyn Fn() -> bool| {
                    let click = clicks.lock().unwrap().pop_front();
                    while click == Some(Click::Nothing) && !stop() {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Ok(click.is_none())
                };
                serve(&start, &base, Limits::default(), &consent)
            });
            Ok(myself())
        })
    }
}

/// The window: it hears everything and says what the test wants.
struct Window {
    run: Option<Run>,
    events: Receiver<Event>,
    /// Since the last `until`.
    heard: Vec<Event>,
}

impl Window {
    fn open(place: &Place, launch: Box<repair::Launch>) -> Self {
        Self::with(place, launch, |_| {})
    }

    /// `meanwhile` runs while the repair waits for the window to take the event.
    fn with(
        place: &Place,
        launch: Box<repair::Launch>,
        meanwhile: impl Fn(&Event) + Send + 'static,
    ) -> Self {
        let (send, events) = channel();
        let setup = Setup {
            base: user_base(place),
            language: Language::En,
            launch,
        };
        let run = repair::start(setup, move |event| {
            meanwhile(&event);
            let _ = send.send(event);
        });
        Self {
            run: Some(run.unwrap()),
            events,
            heard: Vec::new(),
        }
    }

    /// The first event that `pick` takes. What comes before it stays in `heard`.
    fn until<T>(&mut self, what: &str, pick: impl Fn(&Event) -> Option<T>) -> T {
        self.heard.clear();
        let limit = Instant::now() + Duration::from_secs(70);
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) => {
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                    self.heard.push(event);
                }
                Err(RecvTimeoutError::Timeout) => panic!("no {what}: {:#?}", self.heard),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("ended, no {what}: {:#?}", self.heard)
                }
            }
        }
    }

    fn end(&mut self) -> End {
        self.until("end", |event| match event {
            Event::Ended(end) => Some(*end),
            _ => None,
        })
    }

    fn offer(&mut self) -> Offer {
        self.until("offer", |event| match event {
            Event::Offer(offer) => Some(offer.clone()),
            _ => None,
        })
    }

    fn found(&mut self) -> (Reach, Vec<Finding>) {
        self.until("findings", |event| match event {
            Event::Found { reach, findings } => Some((*reach, findings.clone())),
            _ => None,
        })
    }

    fn change(&mut self) -> (Scope, SessionId, State) {
        self.until("change", |event| match event {
            Event::Change {
                scope,
                session,
                state,
                ..
            } => Some((*scope, *session, *state)),
            _ => None,
        })
    }

    fn checked(&mut self) -> Helped {
        self.until("check", |event| match event {
            Event::Checked { helped, .. } => Some(*helped),
            _ => None,
        })
    }

    fn trouble(&mut self) -> Trouble {
        self.until("trouble", |event| match event {
            Event::Trouble { trouble, .. } => Some(trouble.clone()),
            _ => None,
        })
    }

    fn say(&self, say: Say) {
        self.run.as_ref().unwrap().say(say);
    }

    fn cancel(&self) {
        self.run.as_ref().unwrap().cancel();
    }

    fn answer(&self, offer: &Offer, yes: bool) {
        let offer = offer.number;
        self.say(Say::Answer { offer, yes });
    }

    fn undo(&mut self, scope: Scope, session: SessionId) {
        let keep = Vec::new();
        self.say(Say::Undo {
            scope,
            session,
            keep,
        });
        assert_eq!(self.change(), (scope, session, State::Undone));
    }
}

/// The guards of a test put Windows back after this, so the thread of the repair has to be over.
impl Drop for Window {
    fn drop(&mut self) {
        drop(self.run.take());
        while self.events.recv_timeout(Duration::from_mins(1)).is_ok() {}
    }
}

/// Apart from the folder of the worker, as on a real PC.
fn user_base(place: &Place) -> PathBuf {
    place.0.join("user")
}

fn never() -> Box<repair::Launch> {
    Box::new(|_| panic!("nobody has agreed to a change of the system"))
}

fn proxy_switch() -> Saved {
    Saved::user(INTERNET_SETTINGS, "ProxyEnable")
}

/// A port of this PC where nobody listens.
fn dead_proxy() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().to_string()
}

#[test]
fn a_dead_proxy_is_found_repaired_proven_and_undone() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    set_user_proxy(Some(&dead_proxy()));
    let switch = proxy_switch();
    let on = switch.now();

    // Another program sets its own proxy between the first look and the offer.
    let server = dead_proxy();
    let (theirs, first) = (server.clone(), AtomicBool::new(true));
    let mut window = Window::with(&place, never(), move |event| {
        if matches!(event, Event::Found { .. }) && first.swap(false, Ordering::Relaxed) {
            set_user_proxy(Some(&theirs));
        }
    });
    let offer = window.offer();
    let facts = window.heard.iter();
    assert_eq!(
        facts.filter(|one| matches!(one, Event::Fact(_))).count(),
        2 * 13
    );
    assert_eq!(
        offer.finding.cause,
        Cause::Proxy {
            server,
            status: None
        }
    );
    assert_eq!(offer.finding.certainty, Certainty::Sure);
    assert_eq!(offer.finding.origin, Some(Origin::Leftover));
    assert_eq!(offer.entry.id, "user_proxy_off");
    assert!(offer.entry.can_be_undone());
    assert_eq!(offer.changes[0].old, Some(Value::dword(1)));
    assert_eq!(offer.changes[0].new, Some(Value::dword(0)));

    // A no changes nothing, and a late click on an old offer is no yes.
    window.answer(&offer, false);
    assert_eq!(window.end(), End::Explained);
    assert_eq!(switch.now(), on);
    window.say(Say::Again);
    let again = window.offer();
    window.answer(&offer, true);
    window.answer(&again, true);
    let (scope, session, state) = window.change();
    assert_eq!((scope, state), (Scope::User, State::Applied));
    assert_eq!(window.checked(), Helped::Back);
    assert_eq!(window.end(), End::Works);
    assert_ne!(switch.now(), on);

    // The app is started again and still knows what it can undo.
    drop(window);
    let mut window = Window::open(&place, never());
    let changes = window.until("list", |event| match event {
        Event::InEffect {
            scope: Scope::User,
            changes,
        } => Some(changes.clone()),
        _ => None,
    });
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].session, session);
    assert_eq!(changes[0].entry.0, "user_proxy_off");
    assert_eq!(window.end(), End::Works);
    window.undo(scope, session);
    assert_eq!(switch.now(), on);
    assert_eq!(window.found().0, Reach::Broken);
}

/// Answers every request like a proxy whose own way out is broken.
fn living_proxy() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
        }
    });
    server
}

/// The registry of a PC that a company manages, as far as Windows looks at it.
fn managed() -> impl Drop {
    const ID: &str = "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF";
    let keys = [
        format!(r"HKLM\SOFTWARE\Microsoft\Enrollments\{ID}"),
        format!(r"HKLM\SOFTWARE\Microsoft\Provisioning\OMADM\Accounts\{ID}"),
    ];
    let set = |key: &str, name: &str, kind: &str, data: &str| {
        run(
            "reg",
            &["add", key, "/v", name, "/t", kind, "/d", data, "/f"],
        );
    };
    set(&keys[0], "EnrollmentState", "REG_DWORD", "1");
    set(&keys[0], "EnrollmentType", "REG_DWORD", "0");
    set(&keys[0], "IsFederated", "REG_DWORD", "0");
    set(&keys[1], "Flags", "REG_DWORD", "0xd6fb7f");
    set(&keys[1], "AcctUId", "REG_SZ", "0x0000000000000000");
    set(&keys[1], "RoamingCount", "REG_DWORD", "0");
    set(&keys[1], "ProtoVer", "REG_SZ", "1.2");
    AtEnd(move || {
        for key in &keys {
            output("reg", &["delete", key, "/f"]);
        }
    })
}

/// What the window hears when it looks again, up to the end of a run that offers nothing.
fn explained(window: &mut Window) -> Finding {
    window.say(Say::Again);
    let (reach, findings) = window.found();
    assert_eq!(reach, Reach::Broken);
    assert_eq!(window.end(), End::Explained);
    assert!(window.heard.is_empty(), "{:?}", window.heard);
    let mut proxies = findings.into_iter();
    proxies
        .find(|one| matches!(one.cause, Cause::Proxy { .. }))
        .unwrap()
}

#[test]
fn a_proxy_in_use_a_policy_and_a_managed_pc_are_left_alone() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    let text = fs::read_to_string(hosts()).unwrap();
    let _hosts = hosts_with(text.as_bytes());
    let switch = proxy_switch();
    let mut window = Window::open(&place, never());
    assert_eq!(window.end(), End::Works);

    set_user_proxy(Some(&dead_proxy()));
    let on = switch.now();
    {
        let panel = r"SOFTWARE\Policies\Microsoft\Internet Explorer\Control Panel";
        let policy = Saved::machine(panel, "Proxy");
        policy.put_number(1);
        let finding = explained(&mut window);
        assert_eq!(finding.origin, Some(Origin::Policy));
        assert_eq!(finding.remedy, Remedy::Nothing(Why::Policy));
    }
    {
        let _managed = managed();
        let finding = explained(&mut window);
        assert!(matches!(finding.remedy, Remedy::AskFirst(_, Why::Managed)));
    }
    set_user_proxy(Some(&living_proxy()));
    let finding = explained(&mut window);
    assert_eq!(finding.origin, Some(Origin::OnPurpose));
    assert!(matches!(
        finding.cause,
        Cause::Proxy {
            status: Some(502),
            ..
        }
    ));
    assert!(matches!(
        finding.remedy,
        Remedy::AskFirst(_, Why::OnPurpose)
    ));
    assert_eq!(switch.now(), on);

    // Only when the person asks for it. It does not help while the sites are blocked too, so it is put
    // back.
    fs::write(hosts(), format!("{text}\r\n{BLOCKED}\r\n")).unwrap();
    let pick = Say::Pick(finding.fix().unwrap().clone());
    window.say(pick.clone());
    let offer = window.offer();
    assert_eq!(offer.entry.id, "user_proxy_off");
    window.answer(&offer, true);
    assert_eq!(window.change().2, State::Applied);
    assert_eq!(window.checked(), Helped::NoHelp);
    assert_eq!(window.change().2, State::Undone);
    assert_eq!(switch.now(), on);
    // Then comes what is left.
    assert_eq!(window.offer().entry.id, "hosts_line_off");
    window.cancel();
    assert_eq!(window.end(), End::Cancelled);

    // When its check is cut short, the next look says that it did not help.
    window.say(pick);
    let offer = window.offer();
    window.answer(&offer, true);
    let (_, session, state) = window.change();
    window.cancel();
    assert_eq!(state, State::Applied);
    assert_eq!(window.end(), End::Cancelled);
    assert_ne!(switch.now(), on);
    window.say(Say::Again);
    let undo = window.until("bad news", |event| match event {
        Event::DidNotHelp {
            session: of, undo, ..
        } if *of == session => *undo,
        _ => None,
    });
    window.say(Say::Answer {
        offer: undo,
        yes: true,
    });
    assert_eq!(window.change().2, State::Undone);
    assert_eq!(switch.now(), on);
}

/// The person says no to Windows, then to the worker, then goes away from its question, and in the end
/// agrees. Each time the app can go on from there.
#[test]
fn a_blocked_site_is_freed_after_every_kind_of_no() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let before = fs::read_to_string(hosts()).unwrap();
    // Behind the lines of a block list.
    let list = "0.0.0.0 ads.example\r\n".repeat(200);
    let text = format!("{before}\r\n{list}{BLOCKED}\r\n# theirs\r\n");
    let _hosts = hosts_with(text.as_bytes());
    let is_blocked = || fs::read_to_string(hosts()).unwrap() == text;
    let desk = Desk::default();
    desk.refusals.store(1, Ordering::Relaxed);
    desk.clicks
        .lock()
        .unwrap()
        .extend([Click::No, Click::Nothing]);

    let mut window = Window::open(&place, desk.launch(place.base()));
    let offer = window.offer();
    assert!(matches!(offer.finding.cause, Cause::HostsLines { .. }));
    assert_eq!(offer.finding.certainty, Certainty::Sure);
    assert_eq!(offer.finding.origin, Some(Origin::Unclear));
    let line = |text: &str| Some(Value::Line(mend_core::contract::Bytes(text.into())));
    assert_eq!(offer.changes[0].old, line(BLOCKED));
    assert_eq!(offer.changes[0].new, line(&format!("# {BLOCKED}")));
    assert_eq!(desk.launches.load(Ordering::Relaxed), 0, "before the yes");
    window.answer(&offer, true);
    assert_eq!(window.trouble(), Trouble::ElevationDeclined);
    assert_eq!(window.end(), End::Explained);

    window.say(Say::Again);
    let offer = window.offer();
    window.answer(&offer, true);
    assert_eq!(window.trouble(), Trouble::Declined);
    assert_eq!(window.end(), End::Explained);

    window.say(Say::Again);
    let offer = window.offer();
    window.answer(&offer, true);
    window.until("question of the worker", |event| {
        matches!(event, Event::Waiting(Wait::Worker)).then_some(())
    });
    let clicked = Instant::now();
    window.cancel();
    assert!(clicked.elapsed() < Duration::from_millis(100));
    assert_eq!(window.end(), End::Cancelled);
    assert!(is_blocked());

    // A cancel right after the change: it stays, and the next look proves it.
    window.say(Say::Again);
    let offer = window.offer();
    window.answer(&offer, true);
    let (scope, session, state) = window.change();
    window.cancel();
    assert_eq!((scope, state), (Scope::System, State::Applied));
    assert_eq!(window.end(), End::Cancelled);
    assert!(!is_blocked());
    window.say(Say::Again);
    assert_eq!(window.end(), End::Works);
    assert_eq!(
        desk.launches.load(Ordering::Relaxed),
        2,
        "one worker did it all"
    );
    assert!(!user_base(&place).join(r"OxiMend\system-open").exists());

    window.undo(scope, session);
    assert!(is_blocked());
}

/// The adapter that carries the job: its GUID and its DNS server, which the network named.
fn main_adapter() -> (String, String) {
    const LIMITS: ProbeLimits = ProbeLimits {
        time: Duration::from_secs(20),
        items: 64,
    };
    let gateways = network::gateways(LIMITS);
    let name = gateways.data().unwrap()[0].adapter.clone();
    let links = network::link(LIMITS);
    let mut links = links.data().unwrap().iter();
    let guid = links
        .find(|link| link.adapter == name)
        .unwrap()
        .guid
        .clone();
    let settings = network::dns_settings(LIMITS);
    let mut adapters = settings.data().unwrap().adapters.iter();
    let own = adapters.find(|one| one.adapter == name).unwrap();
    assert!(!own.fixed);
    let server = own.servers[0].to_string();
    (guid.unwrap(), server)
}

/// Names that the job itself needs are still looked up at the servers from before.
fn github_stays(servers: &str) -> impl Drop {
    let script = format!(
        "Add-DnsClientNrptRule -Comment oximend-test -NameServers {servers} -Namespace \
         '.github.com','.githubusercontent.com','.githubapp.com','.windows.net','.azure.com'"
    );
    run("powershell", &["-NoProfile", "-Command", &script]);
    AtEnd(|| {
        let script = "Get-DnsClientNrptRule | Where-Object Comment -eq oximend-test | \
                      Remove-DnsClientNrptRule -Force";
        output("powershell", &["-NoProfile", "-Command", script]);
    })
}

#[test]
fn a_dns_server_that_is_gone_is_found_repaired_proven_and_undone() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let (guid, real) = main_adapter();
    let _github = github_stays(&real);
    let _automatic = AtEnd(|| set_dns(&guid, IpFamily::V4, ""));
    set_dns(&guid, IpFamily::V4, "127.0.0.1");
    let broken = ipv4_dns(&guid);

    let desk = Desk::default();
    let mut window = Window::open(&place, desk.launch(place.base()));
    let offer = window.offer();
    assert!(
        matches!(offer.finding.cause, Cause::DnsServers { .. }),
        "{offer:?}"
    );
    assert_eq!(offer.finding.certainty, Certainty::Sure);
    assert_eq!(offer.finding.origin, Some(Origin::Leftover));
    assert_eq!(
        offer.changes[0].old,
        Some(Value::Servers("127.0.0.1".into()))
    );
    assert_eq!(offer.changes[0].new, Some(Value::Absent));
    window.answer(&offer, true);
    let (scope, session, state) = window.change();
    assert_eq!((scope, state), (Scope::System, State::Applied));
    assert_eq!(window.checked(), Helped::Back);
    assert_eq!(window.end(), End::Works);
    assert_ne!(ipv4_dns(&guid), broken);
    window.undo(scope, session);
    assert_eq!(ipv4_dns(&guid), broken);
}

#[test]
fn a_killed_worker_ends_nothing_and_the_next_one_goes_on() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let before = fs::read_to_string(hosts()).unwrap();
    let text = format!("{before}\r\n{BLOCKED}\r\n");
    let _hosts = hosts_with(text.as_bytes());

    // The first worker is a process that dies, the next one lives.
    let first = Arc::new(Mutex::new(Some(Peer::new(&place, None))));
    let desk = Desk::default();
    let (healthy, base) = (desk.launch(place.base()), place.base());
    let doomed = Arc::clone(&first);
    let killers = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::clone(&killers);
    let launch = move |start: &Start| {
        let Some(peer) = doomed.lock().unwrap().take() else {
            return healthy(start);
        };
        let app = process::id().to_string();
        peer.tell(&["serve", base.to_str().unwrap(), &start.pipe, &app]);
        let process = peer.process.try_clone().unwrap();
        started.lock().unwrap().push(thread::spawn(move || {
            assert_eq!(peer.hear(), "asked");
            kill(&peer.process);
        }));
        Ok(process)
    };
    let mut window = Window::open(&place, Box::new(launch));
    let note = user_base(&place).join(r"OxiMend\system-open");
    let offer = window.offer();
    window.answer(&offer, true);
    assert_eq!(window.trouble(), Trouble::WorkerLost);
    assert_eq!(window.end(), End::Explained);
    assert_eq!(fs::read_to_string(hosts()).unwrap(), text);
    assert!(note.exists(), "the next start has to know");
    for killer in killers.lock().unwrap().drain(..) {
        killer.join().unwrap();
    }

    window.say(Say::Again);
    let offer = window.offer();
    window.answer(&offer, true);
    assert_eq!(window.checked(), Helped::Back);
    assert_eq!(window.end(), End::Works);
    assert!(!note.exists());
}

/// Windows as it is, but nothing can be written any more.
struct Stuck<'a>(Pc<'a, System>);

impl Machine for Stuck<'_> {
    fn read(&mut self, target: &Target) -> Result<Value, Fault> {
        self.0.read(target)
    }
    fn replace(&mut self, _: &Target, _: &Value, _: &Value) -> Result<bool, Fault> {
        Err(Fault::Timeout)
    }
    fn holds(&mut self, condition: Precondition, target: &Target) -> Result<bool, Fault> {
        self.0.holds(condition, target)
    }
}

/// A journal whose last change was being undone when everything stopped.
fn cut_undo(base: &Path) {
    with_consent(base, |session, agreed| {
        let files = session.folder.backups();
        let file = session.folder.journal().unwrap();
        let mut journal = Journal::open(file, Scope::System, BootId("cut".into())).unwrap();
        let entry = catalogue::find("hosts_line_off").unwrap();
        let mut pc = Pc::<System>::change(agreed, &files, mend_core::journal::ChangeId(0));
        let target = Target::HostsLine { line: 0 };
        let mut tokens = Tokens::new(1);
        let value = entry.new_value(&pc.read(&target).unwrap()).unwrap();
        let steps = vec![Step {
            entry: EntryId(entry.id.into()),
            token: Some(tokens.hand_out(entry, vec![target])[0].0),
            value,
        }];
        let changes = policy::check(&Plan { steps }, Scope::System, &tokens, &mut pc).unwrap();
        journal
            .apply(SessionId(0), "user", &changes[0], &mut pc)
            .unwrap();
        let undone = journal.undo(SessionId(0), &[], &mut Stuck(pc));
        assert!(undone.stopped.is_some());
        fs::remove_file(files.join("hosts")).unwrap();
    });
}

#[test]
fn a_change_left_unfinished_is_found_at_the_start_and_settled() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let text = "192.0.2.1 a.example\r\n";
    let _hosts = hosts_with(text.as_bytes());
    cut_undo(&place.base());
    let folder = user_base(&place).join("OxiMend");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("system-open"), "").unwrap();

    let desk = Desk::default();
    let mut window = Window::open(&place, desk.launch(place.base()));
    assert_eq!(window.trouble(), Trouble::MayBeUnfinished(Vec::new()));
    // The app works meanwhile, and asks for no rights by itself.
    assert_eq!(window.end(), End::Works);
    assert_eq!(desk.launches.load(Ordering::Relaxed), 0);
    window.say(Say::Look);
    let (change, why) = window.until("question", |event| match event {
        Event::Unfinished { change, why, .. } => Some((*change, why.clone())),
        _ => None,
    });
    assert!(matches!(why, Open::Asks(Value::Line(_))), "{why:?}");
    window.say(Say::Settle {
        change,
        finish: true,
    });
    assert_eq!(window.change().2, State::Undone);
    assert_eq!(fs::read_to_string(hosts()).unwrap(), text);
    assert_eq!(window.end(), End::Works);
    assert!(!folder.join("system-open").exists());
}
