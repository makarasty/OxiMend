use std::{
    cell::RefCell,
    env,
    ffi::OsString,
    fs::{self, File},
    path::PathBuf,
    process::Command,
    slice, thread,
    time::{Duration, Instant},
};

use mend_core::{
    catalogue::TargetRule,
    contract::{IpFamily, Precondition, Scope, Step, Token},
    journal::BootId,
};

use super::*;
use crate::{pc_support::is_disposable, worker::folder::Folder};

/// A PC of three settings, one for each test thread.
#[derive(Default)]
struct World {
    values: Vec<(Target, Value)>,
    /// A write to this one fails like this.
    fails: Option<(Target, Fault)>,
    list_fails: bool,
    busy: bool,
    /// Happens when this target is written: a cancel, or a command that outlives its minute.
    stops: Option<Target>,
    leaves_running: Option<Target>,
    stopped: bool,
    /// How often Windows was restarted.
    boot: u32,
}

thread_local! {
    static WORLD: RefCell<World> = RefCell::default();
}

fn world<T>(act: impl FnOnce(&mut World) -> T) -> T {
    WORLD.with_borrow_mut(act)
}

enum Fake {}

impl Side for Fake {
    const SCOPE: Scope = Scope::System;

    fn boot() -> Result<BootId, Fault> {
        Ok(BootId(world(|world| world.boot.to_string())))
    }

    fn list(rule: &TargetRule, _: &Path) -> Result<Vec<(Target, Value)>, Fault> {
        world(|world| {
            if world.list_fails {
                return Err(Fault::AccessDenied);
            }
            let values = world.values.iter();
            Ok(values.filter(|(t, _)| rule.fits(t)).cloned().collect())
        })
    }

    fn read(target: &Target, _: &Path) -> Result<Value, Fault> {
        world(|world| {
            let mut values = world.values.iter();
            let found = values.find(|(t, _)| t == target);
            Ok(found.map_or(Value::Unknown, |(_, value)| value.clone()))
        })
    }

    fn replace(
        _: &Agreed<'_>,
        target: &Target,
        expected: &Value,
        value: &Value,
        files: &Path,
        _: ChangeId,
    ) -> Result<bool, Fault> {
        assert_eq!(Self::read(target, files).as_ref(), Ok(expected));
        world(|world| {
            world.stopped |= world.stops.as_ref() == Some(target);
            world.busy |= world.leaves_running.as_ref() == Some(target);
            if let Some((_, fault)) = world.fails.as_ref().filter(|(t, _)| t == target) {
                return Err(*fault);
            }
            for (_, present) in world.values.iter_mut().filter(|(t, _)| t == target) {
                *present = value.clone();
            }
            Ok(true)
        })
    }

    fn holds(_: Precondition, _: &Target) -> Result<bool, Fault> {
        Ok(true)
    }

    fn is_busy() -> bool {
        world(|world| world.busy)
    }
}

fn dns() -> Target {
    Target::AdapterDns {
        adapter: "{A}".into(),
        family: IpFamily::V4,
    }
}

fn servers() -> Value {
    Value::Servers("192.0.2.1".into())
}

fn proxy() -> Value {
    Value::Proxy {
        server: "a.example:80".into(),
        bypass: None,
    }
}

struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let folder = format!("oximend-{name}-{}", std::process::id());
        let place = Self(env::temp_dir().join(folder));
        fs::create_dir(&place.0).unwrap();
        place
    }

    fn file(&self, name: &str) -> File {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        options.open(self.0.join(name)).unwrap()
    }

    /// A desk over the fake PC, and what it says at its start.
    fn desk(&self) -> (Desk<Fake>, Vec<Reply>) {
        let file = JournalFile::new(self.file("journal"), self.file("damaged"));
        let (desk, replies, _) = with_window(|window| {
            Desk::<Fake>::open(file, "user".into(), self.0.clone(), window).unwrap()
        });
        (desk, replies)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `act` for a user who agrees to everything. Returns the replies and how many questions there were.
fn with_window<T>(act: impl FnOnce(&Window<'_>) -> T) -> (T, Vec<Reply>, Vec<String>) {
    let (replies, shown) = (RefCell::default(), RefCell::new(Vec::new()));
    let result = act(&Window {
        language: Language::En,
        consent: &|_, changes, _| {
            shown.borrow_mut().extend_from_slice(changes);
            Ok(true)
        },
        reply: &|reply| {
            let replies: &RefCell<Vec<Reply>> = &replies;
            replies.borrow_mut().push(reply.clone());
            Ok(())
        },
        stop: &|| world(|world| world.stopped),
    });
    (result, replies.into_inner(), shown.into_inner())
}

/// The replies without the last one, which says that the request is over, and the lines of the dialog.
fn ask<S: Side>(desk: &mut Desk<S>, request: Request) -> (Vec<Reply>, Vec<String>) {
    let (done, mut replies, shown) = with_window(|window| desk.handle(request, window));
    done.unwrap();
    assert_eq!(replies.pop(), Some(Reply::Finished));
    (replies, shown)
}

fn first_token<S: Side>(desk: &mut Desk<S>, entry: &str) -> Token {
    let entry = EntryId(entry.into());
    let (replies, _) = ask(desk, Request::Targets { entry });
    let [Reply::Targets { offers, .. }] = &replies[..] else {
        panic!("{replies:?}")
    };
    offers[0].token
}

fn step(entry: &str, token: Option<Token>, value: Value) -> Step {
    let entry = EntryId(entry.into());
    Step {
        entry,
        token,
        value,
    }
}

/// DNS servers, the proxy of services, the DNS cache.
fn three_steps(desk: &mut Desk<Fake>) -> Request {
    let token = first_token(desk, "adapter_dns_automatic");
    let steps = vec![
        step("adapter_dns_automatic", Some(token), Value::Absent),
        step("winhttp_proxy_off", None, Value::Absent),
        step("dns_cache_flush", None, Value::Done),
    ];
    let plan = Plan { steps };
    Request::Apply { plan }
}

fn result(change: u64, state: State, fault: Option<Fault>) -> Reply {
    Reply::Result {
        session: SessionId(0),
        change: ChangeId(change),
        state,
        fault,
    }
}

fn progress(step: u32) -> Reply {
    Reply::Progress { step, of: 3 }
}

fn two_settings() -> World {
    World {
        values: vec![(dns(), servers()), (Target::WinHttpProxy, proxy())],
        ..World::default()
    }
}

#[test]
fn a_plan_ends_at_the_step_that_fails_or_is_stopped() {
    let applied = |change| result(change, State::Applied, None);
    let denied = Fault::AccessDenied;
    for (name, set, expected, proxy_after) in [
        (
            "all",
            World::default(),
            vec![
                progress(0),
                applied(0),
                progress(1),
                applied(1),
                progress(2),
                applied(2),
            ],
            Value::Absent,
        ),
        // The reason comes with the result, and the third step does not run.
        (
            "fails",
            World {
                fails: Some((Target::WinHttpProxy, denied)),
                ..World::default()
            },
            vec![
                progress(0),
                applied(0),
                progress(1),
                result(1, State::NotApplied, Some(denied)),
            ],
            proxy(),
        ),
        // The step at work is finished and told.
        (
            "stopped",
            World {
                stops: Some(Target::WinHttpProxy),
                ..World::default()
            },
            vec![progress(0), applied(0), progress(1), applied(1)],
            Value::Absent,
        ),
        (
            "stopped-early",
            World {
                stops: Some(dns()),
                ..World::default()
            },
            vec![progress(0), applied(0)],
            proxy(),
        ),
        // Nothing runs beside a command that outlived its minute.
        (
            "busy",
            World {
                leaves_running: Some(dns()),
                ..World::default()
            },
            vec![progress(0), applied(0), still_running(1)],
            proxy(),
        ),
    ] {
        let place = Place::new(name);
        WORLD.set(World {
            values: two_settings().values,
            ..set
        });
        let (mut desk, _) = place.desk();
        let plan = three_steps(&mut desk);
        let (replies, shown) = ask(&mut desk, plan);
        assert_eq!(replies, expected, "{name}");
        assert_eq!(shown.len(), 3, "{name}");
        let read = |target: &Target| Fake::read(target, &place.0);
        assert_eq!(read(&dns()), Ok(Value::Absent), "{name}");
        assert_eq!(read(&Target::WinHttpProxy), Ok(proxy_after), "{name}");
    }
}

#[test]
fn the_list_holds_what_can_be_undone_and_is_still_there() {
    let place = Place::new("list");
    WORLD.set(two_settings());
    let (mut desk, _) = place.desk();
    let plan = three_steps(&mut desk);
    ask(&mut desk, plan);
    let mut listed = || {
        let (replies, shown) = ask(&mut desk, Request::Changes);
        assert_eq!(shown, [""; 0]);
        let [Reply::Changes { changes }] = &replies[..] else {
            panic!("{replies:?}")
        };
        changes.clone()
    };
    let change = |change, entry: &str, target| InEffect {
        session: SessionId(0),
        change: ChangeId(change),
        entry: EntryId(entry.into()),
        target,
    };
    let servers = change(0, "adapter_dns_automatic", dns());
    let proxy_off = change(1, "winhttp_proxy_off", Target::WinHttpProxy);
    assert_eq!(listed(), [proxy_off, servers.clone()]);
    // Somebody has set a proxy since.
    world(|world| world.values[1].1 = proxy());
    assert_eq!(listed(), [servers]);
}

#[test]
fn a_change_waits_for_a_restart_only_until_there_was_one() {
    let place = Place::new("boot");
    WORLD.set(World::default());
    let (mut desk, _) = place.desk();
    let steps = vec![step("winsock_reset", None, Value::Done)];
    let plan = Plan { steps };
    ask(&mut desk, Request::Apply { plan });
    drop(desk);
    for state in [State::NeedsRestart, State::Applied] {
        assert_eq!(place.desk().1, [result(0, state, None)]);
        world(|world| world.boot += 1);
    }
}

#[test]
fn nothing_is_asked_or_changed_while_a_command_runs() {
    let place = Place::new("running");
    WORLD.set(two_settings());
    let (mut desk, _) = place.desk();
    let plan = three_steps(&mut desk);
    ask(&mut desk, plan);
    let plan = three_steps_again();
    world(|world| world.busy = true);
    let undo = Request::Undo {
        session: SessionId(0),
        keep: vec![],
    };
    for request in [plan, undo] {
        let (replies, shown) = ask(&mut desk, request);
        assert_eq!(replies, [still_running(0)]);
        assert_eq!(shown, [""; 0]);
    }
    assert_eq!(Fake::read(&dns(), &place.0), Ok(Value::Absent));
}

fn three_steps_again() -> Request {
    let steps = vec![step("dns_cache_flush", None, Value::Done)];
    let plan = Plan { steps };
    Request::Apply { plan }
}

#[test]
fn a_list_that_fails_ends_the_tokens_of_the_one_before() {
    let place = Place::new("tokens");
    WORLD.set(two_settings());
    let (mut desk, _) = place.desk();
    let plan = three_steps(&mut desk);
    world(|world| world.list_fails = true);
    let entry = EntryId("adapter_dns_automatic".into());
    let refused = |reason| Reply::Refused(Refusal { step: 0, reason });
    let (replies, _) = ask(&mut desk, Request::Targets { entry });
    let denied = Reason::Unreadable(Fault::AccessDenied);
    assert_eq!(replies, [refused(denied)]);
    let (replies, shown) = ask(&mut desk, plan);
    assert_eq!(replies, [refused(Reason::StaleToken)]);
    assert_eq!(shown, [""; 0]);
}

/// An undo that Windows refused stays open. By the time the user wants to finish it, the target may
/// hold something else, and then there is nothing to ask.
#[test]
fn finishing_asks_only_when_there_is_something_to_write() {
    for (present, state, questions) in [
        (Value::Absent, State::Undone, 1),
        (servers(), State::Undone, 0),
        (Value::Servers("192.0.2.9".into()), State::Unclear, 0),
    ] {
        let place = Place::new("finish");
        WORLD.set(two_settings());
        let (mut desk, _) = place.desk();
        let token = first_token(&mut desk, "adapter_dns_automatic");
        let steps = vec![step("adapter_dns_automatic", Some(token), Value::Absent)];
        ask(
            &mut desk,
            Request::Apply {
                plan: Plan { steps },
            },
        );
        world(|world| world.fails = Some((dns(), Fault::Timeout)));
        let undo = Request::Undo {
            session: SessionId(0),
            keep: vec![],
        };
        let change = ChangeId(0);
        let why = UndoStop::Fault(Fault::Timeout);
        assert_eq!(ask(&mut desk, undo).0, [Reply::UndoStopped { change, why }]);
        world(|world| {
            world.fails = None;
            world.values[0].1 = present.clone();
        });
        let finish = true;
        let (replies, shown) = ask(&mut desk, Request::Settle { change, finish });
        assert_eq!(replies, [result(0, state, None)]);
        assert_eq!(shown.len(), questions, "{shown:?}");
        let untouched = if questions == 1 { servers() } else { present };
        assert_eq!(Fake::read(&dns(), &place.0), Ok(untouched));
    }
}

const TEXT: &[u8] =
    b"# ours\r\n192.0.2.1 a.example\r\n192.0.2.2 b.example\r\n192.0.2.3 c.example\r\n";

fn hosts_file() -> PathBuf {
    PathBuf::from(env::var_os("SystemRoot").unwrap()).join(r"System32\drivers\etc\hosts")
}

/// The desk of the worker over the folder in `base`, without the worker.
fn system_desk(base: &Path) -> (Folder, Desk<System>, Vec<Reply>) {
    let folder = Folder::open(base).unwrap().unwrap();
    let file = folder.journal().unwrap();
    let (desk, replies, _) = with_window(|window| {
        Desk::<System>::open(file, "user".into(), folder.backups(), window).unwrap()
    });
    (folder, desk, replies)
}

const CUT: &str = "OXIMEND_CUT";

/// Switches off the first line that is on.
fn switch_off(desk: &mut Desk<System>) -> Vec<Reply> {
    let entry = EntryId("hosts_line_off".into());
    let (replies, _) = ask(desk, Request::Targets { entry });
    let [Reply::Targets { offers, .. }] = &replies[..] else {
        panic!("{replies:?}")
    };
    let known = catalogue::find("hosts_line_off").unwrap();
    let new = known.new_value(&offers[0].present).unwrap();
    let steps = vec![step(known.id, Some(offers[0].token), new)];
    let plan = Plan { steps };
    ask(desk, Request::Apply { plan }).0
}

fn undo_first(desk: &mut Desk<System>) -> Vec<Reply> {
    let (session, keep) = (SessionId(0), vec![]);
    ask(desk, Request::Undo { session, keep }).0
}

/// The second process of the next tests. It is killed in the middle of a write: the one of its first
/// change, or the undo of it, or the one of its second change.
#[test]
#[ignore = "the second process of the tests here"]
fn cut_in_the_middle() {
    let Some(base) = env::var_os(CUT).map(PathBuf::from) else {
        return;
    };
    let (undo, second) = (base.ends_with("undo"), base.ends_with("second"));
    let (_folder, mut desk, _) = system_desk(&base);
    if undo || second {
        switch_off(&mut desk);
    }
    let stop = base.join("in the middle");
    hosts::tests::STOP.set(stop).unwrap();
    if undo {
        undo_first(&mut desk);
    } else {
        switch_off(&mut desk);
    }
}

/// Lets that process do its work in the folder `name` and kills it. Returns the folder and what the
/// hosts file holds then.
fn cut_write(place: &Place, name: &str) -> (PathBuf, Vec<u8>) {
    fs::write(hosts_file(), TEXT).unwrap();
    let base = place.0.join(name);
    fs::create_dir(&base).unwrap();
    let mut worker = Command::new(env::current_exe().unwrap())
        .args(["--exact", "change::desk::tests::cut_in_the_middle"])
        .args(["--ignored", "--nocapture"])
        .env(CUT, &base)
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !base.join("in the middle").exists() {
        assert_eq!(worker.try_wait().unwrap(), None, "{name}: it ended early");
        assert!(started.elapsed() < Duration::from_mins(1), "{name}");
        thread::sleep(Duration::from_millis(20));
    }
    worker.kill().unwrap();
    worker.wait().unwrap();
    (base, fs::read(hosts_file()).unwrap())
}

fn copies(folder: &Folder) -> Vec<Vec<u8>> {
    fs::read_dir(folder.backups())
        .unwrap()
        .map(|entry| fs::read(entry.unwrap().path()).unwrap())
        .collect()
}

/// Keeps other tests away, and puts the hosts file back at the end, failed or not.
struct Hosts {
    before: Vec<u8>,
    _alone: File,
}

impl Hosts {
    fn alone() -> Self {
        let mut path = OsString::from(env::temp_dir());
        path.push("/oximend-tests.lock");
        let lock = File::create(path).unwrap();
        lock.lock().unwrap();
        Self {
            before: fs::read(hosts_file()).unwrap(),
            _alone: lock,
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        fs::write(hosts_file(), &self.before).unwrap();
    }
}

#[test]
fn a_hosts_file_cut_in_the_middle_of_a_write_can_be_put_back() {
    if !is_disposable() {
        return;
    }
    let _hosts = Hosts::alone();
    let place = Place::new("cut");
    for (name, finish) in [("apply", true), ("undo", true), ("leave", false)] {
        let (base, damaged) = cut_write(&place, name);

        // It is told as a question, and nobody writes to such a file meanwhile.
        let (folder, mut desk, news) = system_desk(&base);
        let (change, present) = (ChangeId(0), Value::Extended);
        // The first line of the file is a comment.
        let target = Target::HostsLine { line: 1 };
        let question = Reply::Question {
            change,
            target,
            present,
        };
        assert_eq!(news, [question], "{name}");
        let entry = EntryId("hosts_line_off".into());
        let (replies, _) = ask(&mut desk, Request::Targets { entry });
        let reason = Reason::Unreadable(hosts::DAMAGED);
        assert_eq!(replies, [Reply::Refused(Refusal { step: 0, reason })]);
        assert_eq!(fs::read(hosts_file()).unwrap(), damaged);

        let (replies, shown) = ask(&mut desk, Request::Settle { change, finish });
        let copies = copies(&folder);
        if finish {
            let (state, lines) = if name == "undo" {
                (State::Undone, 2)
            } else {
                (State::NotApplied, 1)
            };
            assert_eq!(replies, [result(0, state, None)], "{name}");
            assert!(shown[0].contains("whole hosts file"), "{shown:?}");
            assert_eq!(shown.len(), lines, "{shown:?}");
            assert_eq!(fs::read(hosts_file()).unwrap(), TEXT, "{name}");
            assert_eq!(copies, [b""; 0], "{name}");
        } else {
            let expected = result(0, State::Unclear, Some(hosts::DAMAGED));
            assert_eq!(replies, [expected]);
            assert_eq!(shown, [""; 0]);
            assert_eq!(fs::read(hosts_file()).unwrap(), damaged);
            assert_eq!(copies.len(), 1);
            assert!(
                copies[0].starts_with(TEXT),
                "the old file stays for the user"
            );
        }
        first_token(&mut desk, "hosts_line_off");
    }
}

/// The write of the second change was cut. The first one is done, or its last record is missing too.
#[test]
fn a_cut_write_is_a_question_about_the_change_that_made_it() {
    if !is_disposable() {
        return;
    }
    let _hosts = Hosts::alone();
    for first_is_open in [false, true] {
        let place = Place::new("owner");
        let (base, damaged) = cut_write(&place, "second");
        if first_is_open {
            let path = base.join(r"OxiMend\journal");
            let journal = fs::read(&path).unwrap();
            let mut lines: Vec<&[u8]> = journal.split_inclusive(|&b| b == b'\n').collect();
            assert_eq!(lines.len(), 3);
            lines.remove(1);
            fs::write(path, lines.concat()).unwrap();
        }
        let question = Reply::Question {
            change: ChangeId(1),
            target: Target::HostsLine { line: 2 },
            present: Value::Extended,
        };
        let (folder, mut desk, news) = system_desk(&base);
        let expected = if first_is_open {
            let open = Reply::Failed(Failure::Open {
                change: ChangeId(0),
                target: Target::HostsLine { line: 1 },
                fault: hosts::DAMAGED,
            });
            [open, question.clone()]
        } else {
            [question.clone(), result(0, State::Applied, None)]
        };
        assert_eq!(news, expected);

        // Whatever is asked of the first change, the answer is about the second, whose copy stays.
        let settle = |change, finish| Request::Settle {
            change: ChangeId(change),
            finish,
        };
        let mut requests = vec![Request::Undo {
            session: SessionId(0),
            keep: vec![],
        }];
        if first_is_open {
            requests.extend([settle(0, true), settle(0, false)]);
        }
        for request in requests {
            let (replies, shown) = ask(&mut desk, request);
            assert_eq!(replies, slice::from_ref(&question));
            assert_eq!(shown, [""; 0]);
            assert_eq!(fs::read(hosts_file()).unwrap(), damaged);
            assert_eq!(copies(&folder).len(), 1);
        }

        let (replies, _) = ask(&mut desk, settle(1, true));
        let put_back = Reply::Result {
            session: SessionId(1),
            change: ChangeId(1),
            state: State::NotApplied,
            fault: None,
        };
        assert_eq!(replies, [put_back]);
        assert_eq!(copies(&folder), [b""; 0]);
        if first_is_open {
            let (replies, shown) = ask(&mut desk, settle(0, true));
            assert_eq!(replies, [result(0, State::Applied, None)]);
            assert_eq!(shown, [""; 0]);
        }
        assert_eq!(undo_first(&mut desk), [result(0, State::Undone, None)]);
        assert_eq!(fs::read(hosts_file()).unwrap(), TEXT);
    }
}

/// Its record is lost, and another program holds the copy, so it cannot be renamed.
#[test]
fn a_copy_that_nobody_can_explain_is_never_deleted() {
    if !is_disposable() {
        return;
    }
    let _hosts = Hosts::alone();
    let place = Place::new("lost");
    let (base, damaged) = cut_write(&place, "apply");
    fs::write(base.join(r"OxiMend\journal"), "no record\n").unwrap();
    let copy = base.join(r"OxiMend\backups\hosts");
    let mut options = OpenOptions::new();
    options.read(true).share_mode(FILE_SHARE_READ);
    let held = options.open(&copy).unwrap();
    let targets = || Request::Targets {
        entry: EntryId("hosts_line_off".into()),
    };
    // The next start no longer knows that a record was lost.
    for news in [vec![Reply::RecordLost { line: 0 }], vec![]] {
        let (_folder, mut desk, told) = system_desk(&base);
        assert_eq!(told, news);
        ask(&mut desk, targets());
        assert!(copy.exists());
    }
    drop(held);
    let (folder, mut desk, _) = system_desk(&base);
    ask(&mut desk, targets());
    assert!(!copy.exists());
    let copies = copies(&folder);
    assert_eq!(copies.len(), 1);
    assert!(copies[0].starts_with(TEXT));
    assert_eq!(fs::read(hosts_file()).unwrap(), damaged);
}

/// A reset that failed has begun all the same: it needs a restart, and the plan ends there.
#[test]
fn a_step_with_a_fault_ends_the_plan_even_when_it_needs_a_restart() {
    let place = Place::new("fault");
    let failed = Fault::Command(1);
    WORLD.set(World {
        fails: Some((Target::WinsockCatalog, failed)),
        ..two_settings()
    });
    let (mut desk, _) = place.desk();
    let steps = vec![
        step("winsock_reset", None, Value::Done),
        step("winhttp_proxy_off", None, Value::Absent),
    ];
    let plan = Plan { steps };
    let (replies, _) = ask(&mut desk, Request::Apply { plan });
    let first = Reply::Progress { step: 0, of: 2 };
    let reset = result(0, State::NeedsRestart, Some(failed));
    assert_eq!(replies, [first, reset]);
    let untouched = Fake::read(&Target::WinHttpProxy, &place.0);
    assert_eq!(untouched, Ok(proxy()));
}
