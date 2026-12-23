//! The journal against a PC that can stop at any moment.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "the lint only knows `#[test]` functions, not their helpers"
)]

mod common;

use std::{cell::RefCell, collections::BTreeMap, io, rc::Rc};

use common::{Pc, Random, adapter, broken_pc, dns, hosts, line};
use mend_core::{
    catalogue::{ENTRIES, TargetRule, find},
    contract::{
        Bytes, Fault, Hive, Plan, Precondition, Reason, Scope, Step, Target, Value, Verdict,
    },
    journal::{ChangeId, Error, Journal, Outcome, SessionId, State, Store},
    machine::Machine,
    policy::{Change, Tokens, check},
};

const SID: &str = "S-1-5-21-1-2-3-1001";

#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    /// The program is gone: nothing after this moment happens.
    Death,
    /// One call fails and the program goes on.
    Failure,
}

struct World {
    pc: Pc,
    disk: Vec<u8>,
    /// Counts down through every moment something can go wrong.
    moments_left: Option<usize>,
    moments_seen: usize,
    trouble: Trouble,
    /// Cut a journal line after each of its bytes, not only at the five places that differ most.
    every_byte: bool,
    dead: bool,
    /// Whole lines that reached the disk. Kept apart from `disk`, which the journal may cut.
    flushed: Vec<Vec<u8>>,
    /// The last value the app wrote to a target nobody else has touched since.
    ours: Vec<(Target, Value)>,
    undoing: bool,
    /// Changes whose new value really reached the PC.
    done: BTreeMap<ChangeId, bool>,
    /// Changes whose target somebody else touched before the recovery could look.
    disturbed: Vec<ChangeId>,
    current: Option<(ChangeId, Value)>,
}

/// Stands for both the PC and the journal file, so that one count covers every call.
#[derive(Clone)]
struct Handle(Rc<RefCell<World>>);

impl World {
    /// Whether trouble strikes inside a call with this many moments, and at which.
    fn strike(&mut self, moments: usize) -> Option<usize> {
        self.moments_seen += moments;
        let left = self.moments_left?;
        if left < moments {
            self.moments_left = None;
            self.dead = self.trouble == Trouble::Death;
            return Some(left);
        }
        self.moments_left = Some(left - moments);
        None
    }

    fn put(&mut self, target: &Target, value: &Value) {
        if self.undoing && *value != Value::Done {
            let present = self.pc.read(target).unwrap();
            assert!(
                self.ours.contains(&(target.clone(), present.clone())),
                "undo overwrote {present:?}, which the app did not write"
            );
        }
        match &self.current {
            Some((change, new)) if new == value => {
                self.done.insert(*change, true);
            }
            // A recovery completes the restart that was cut, always the latest change.
            None if *value == Value::Done => {
                *self.done.last_entry().unwrap().get_mut() = true;
            }
            _ => {}
        }
        self.pc.write(target, value).unwrap();
        self.ours.retain(|(t, _)| t != target);
        self.ours.push((target.clone(), value.clone()));
    }

    fn outsider(&mut self, target: &Target, value: &Value) {
        self.pc.write(target, value).unwrap();
        self.ours.retain(|(t, _)| t != target);
        self.disturbed.extend(self.done.keys().next_back());
    }
}

impl Machine for Handle {
    fn read(&mut self, target: &Target) -> Result<Value, Fault> {
        let mut world = self.0.borrow_mut();
        if world.dead || world.strike(1).is_some() {
            return Err(Fault::Timeout);
        }
        world.pc.read(target)
    }

    fn write(&mut self, target: &Target, value: &Value) -> Result<(), Fault> {
        let mut world = self.0.borrow_mut();
        if world.dead {
            return Err(Fault::Timeout);
        }
        let restart = matches!(target, Target::Adapter { .. });
        // Before, after, and for a restart also between "down" and "up".
        match world.strike(if restart { 3 } else { 2 }) {
            None => world.put(target, value),
            Some(0) => return Err(Fault::Timeout),
            Some(1) => {
                world.put(target, value);
                return Err(Fault::Timeout);
            }
            Some(_) => {
                world.pc.write(target, &Value::AdapterDown).unwrap();
                return Err(Fault::Timeout);
            }
        }
        Ok(())
    }

    fn holds(&mut self, condition: Precondition, target: &Target) -> Result<bool, Fault> {
        self.0.borrow_mut().pc.holds(condition, target)
    }
}

impl Store for Handle {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().disk.clone())
    }

    fn truncate(&mut self, length: usize) -> io::Result<()> {
        let mut world = self.0.borrow_mut();
        let trouble = world.strike(2);
        if trouble != Some(0) {
            world.disk.truncate(length);
        }
        trouble.map_or(Ok(()), |_| Err(io::Error::other("cut")))
    }

    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        let mut world = self.0.borrow_mut();
        if world.dead {
            return Err(io::Error::other("dead"));
        }
        // Any number of bytes may have reached the disk, all of them included.
        let len = line.len();
        let trouble = if world.every_byte {
            world.strike(len + 1)
        } else {
            world.strike(5).map(|at| [0, 1, len / 2, len - 1, len][at])
        };
        let written = trouble.unwrap_or(len);
        world.disk.extend(&line[..written]);
        if written == line.len() {
            world.flushed.push(line.to_vec());
        }
        trouble.map_or(Ok(()), |_| Err(io::Error::other("cut")))
    }
}

impl Handle {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(World {
            pc: broken_pc(),
            disk: Vec::new(),
            moments_left: None,
            moments_seen: 0,
            trouble: Trouble::Death,
            every_byte: false,
            dead: false,
            flushed: Vec::new(),
            ours: Vec::new(),
            undoing: false,
            done: BTreeMap::new(),
            disturbed: Vec::new(),
            current: None,
        })))
    }

    fn arm(&self, trouble: Trouble, moment: usize) {
        let mut world = self.0.borrow_mut();
        world.trouble = trouble;
        world.moments_left = Some(moment);
    }

    fn restart(&self) {
        let mut world = self.0.borrow_mut();
        world.dead = false;
        world.moments_left = None;
        world.current = None;
    }

    fn open(&self) -> Result<Journal<Self>, Error> {
        Journal::open(self.clone(), Scope::System)
    }

    fn see(&self, target: &Target) -> Value {
        self.0.borrow_mut().pc.read(target).unwrap()
    }

    fn cells(&self) -> Vec<(Target, Value)> {
        self.0.borrow().pc.cells.clone()
    }

    /// A checked change, or the reason there is none. The check itself is not under test here.
    fn plan(&self, id: &str, target: &Target) -> Result<Change, Reason> {
        let entry = find(id).unwrap();
        let mut tokens = Tokens::new(1);
        let token = match entry.target.fixed() {
            Some(_) => None,
            None => Some(tokens.hand_out(entry, vec![target.clone()])[0].0),
        };
        let mut world = self.0.borrow_mut();
        let value = entry
            .new_value(&world.pc.read(target).unwrap())
            .ok_or(Reason::ValueNotPermitted)?;
        let plan = Plan {
            steps: vec![Step {
                entry: mend_core::contract::EntryId(id.into()),
                token,
                value,
            }],
        };
        check(&plan, entry.scope, &tokens, &mut world.pc)
            .map(|mut changes| changes.remove(0))
            .map_err(|refusal| refusal.reason)
    }

    fn apply(
        &self,
        journal: &mut Journal<Self>,
        session: SessionId,
        change: &Change,
    ) -> Result<Outcome, Error> {
        let id = ChangeId(journal.next_session().0);
        {
            let mut world = self.0.borrow_mut();
            world.current = Some((id, change.new_value().clone()));
            world.done.insert(id, false);
        }
        let result = journal.apply(session, SID, change, &mut self.clone());
        self.0.borrow_mut().current = None;
        result
    }

    fn undo(&self, journal: &mut Journal<Self>, session: SessionId) -> Result<bool, Error> {
        self.0.borrow_mut().undoing = true;
        let result = journal.undo(session, &[], &mut self.clone());
        self.0.borrow_mut().undoing = false;
        result.map(|undone| undone.stopped.is_none())
    }

    fn recover(&self) -> Result<Journal<Self>, Error> {
        let mut journal = self.open()?;
        self.0.borrow_mut().undoing = true;
        let report = journal.recover(&mut self.clone());
        self.0.borrow_mut().undoing = false;
        match report?.iter().find_map(|outcome| outcome.fault) {
            Some(fault) => Err(Error::Machine(fault)),
            None => Ok(journal),
        }
    }

    /// What must be true after any interruption and a recovery.
    fn inspect(&self, journal: &Journal<Self>) {
        let world = self.0.borrow();
        let mut disk = world.disk.as_slice();
        for flushed in &world.flushed {
            disk = disk
                .strip_prefix(flushed.as_slice())
                .expect("a flushed record is gone");
        }
        assert_eq!(disk, b"", "a record nobody flushed");

        let recorded: BTreeMap<ChangeId, State> = journal
            .changes()
            .iter()
            .map(|c| (c.change, c.state))
            .collect();
        for record in journal.changes() {
            let done = *world.done.get(&record.change).expect("an invented change");
            match record.state {
                State::NotApplied => assert!(
                    !done || world.disturbed.contains(&record.change),
                    "{record:?} did happen"
                ),
                State::Unclear => {}
                // Never written, unclear because of somebody else, and then the old value came back.
                State::Undone if world.disturbed.contains(&record.change) => {}
                State::Prepared | State::UndoPrepared => panic!("still open: {record:?}"),
                _ => assert!(done, "{record:?} never happened"),
            }
        }
        for (change, done) in &world.done {
            assert!(!done || recorded.contains_key(change), "{change:?} is lost");
        }
        assert!(world.pc.cells.iter().all(|(_, v)| *v != Value::AdapterDown));
    }
}

fn system_targets() -> Vec<(&'static str, Target)> {
    let mut all = Vec::new();
    for entry in ENTRIES.iter().filter(|e| e.scope == Scope::System) {
        match entry.target {
            TargetRule::HostsLine => all.extend([(entry.id, hosts(1)), (entry.id, hosts(2))]),
            TargetRule::AdapterDns => all.push((entry.id, dns())),
            TargetRule::Adapter => all.push((entry.id, adapter())),
            _ => all.push((entry.id, entry.target.fixed().unwrap())),
        }
    }
    all
}

/// One session with these entries, a verdict for the first change, then its undo.
fn session(world: &Handle, entries: &[(&str, Target)]) -> Result<(), Error> {
    let mut journal = world.open()?;
    let session = journal.next_session();
    let mut first = None;
    for (entry, target) in entries {
        let change = world.plan(entry, target).unwrap();
        first.get_or_insert(world.apply(&mut journal, session, &change)?.change);
    }
    journal.checked(first.unwrap(), Verdict::Verified)?;
    world.undo(&mut journal, session)?;
    Ok(())
}

/// Trouble of both kinds at each moment of one session, then a restart.
fn interrupt(entries: &[(&str, Target)], every_byte: bool) -> usize {
    let new = || {
        let world = Handle::new();
        world.0.borrow_mut().every_byte = every_byte;
        world
    };
    let whole = new();
    let start = whole.cells();
    session(&whole, entries).unwrap();
    whole.inspect(&whole.recover().unwrap());
    assert_eq!(whole.cells(), start, "undo puts everything back");

    let moments = whole.0.borrow().moments_seen;
    for trouble in [Trouble::Death, Trouble::Failure] {
        for moment in 0..moments {
            let world = new();
            world.arm(trouble, moment);
            // A failed call may still end well, when the PC shows that the change is there.
            let _ = session(&world, entries);
            assert!(world.0.borrow().moments_left.is_none());
            world.restart();
            let mut journal = world.recover().unwrap();
            world.inspect(&journal);

            // A second recovery finds nothing left to do.
            assert_eq!(journal.recover(&mut world.clone()).unwrap(), []);

            // Whatever is left can still be undone.
            assert!(world.undo(&mut journal, SessionId(0)).unwrap());
            assert_eq!(world.cells(), start);
        }
    }
    moments
}

#[test]
fn an_interruption_at_any_moment_loses_and_invents_nothing() {
    assert!(interrupt(&system_targets(), false) > 100);
}

#[test]
fn a_record_cut_after_any_byte_loses_and_invents_nothing() {
    for entry in [
        ("adapter_dns_automatic", dns()),
        ("adapter_restart", adapter()),
    ] {
        assert!(interrupt(&[entry], true) > 500);
    }
}

/// The recovery itself is cut, too, at each of its moments.
#[test]
fn an_interrupted_recovery_can_be_run_again() {
    let whole = Handle::new();
    let start = whole.cells();
    session(&whole, &system_targets()).unwrap();
    let moments = whole.0.borrow().moments_seen;

    for first in 0..moments {
        for second in 0.. {
            let world = Handle::new();
            world.arm(Trouble::Death, first);
            let _ = session(&world, &system_targets());
            world.restart();
            world.arm(Trouble::Death, second);
            let _ = world.recover();
            let cut = world.0.borrow().moments_left.is_none();
            world.restart();
            let mut journal = world.recover().unwrap();
            world.inspect(&journal);
            assert!(world.undo(&mut journal, SessionId(0)).unwrap());
            assert_eq!(world.cells(), start);
            if !cut {
                break;
            }
        }
    }
}

#[test]
fn an_interrupted_undo_finishes_at_the_next_start() {
    let target = dns();
    let prepare = || {
        let world = Handle::new();
        let mut journal = world.open().unwrap();
        let change = world.plan("adapter_dns_automatic", &target).unwrap();
        world.apply(&mut journal, SessionId(0), &change).unwrap();
        world.0.borrow_mut().moments_seen = 0;
        (world, journal, change)
    };
    let (world, mut journal, _) = prepare();
    world.undo(&mut journal, SessionId(0)).unwrap();
    let moments = world.0.borrow().moments_seen;

    let mut finished_by_recovery = 0;
    for moment in 0..moments {
        let (world, mut journal, change) = prepare();
        world.arm(Trouble::Death, moment);
        assert!(world.undo(&mut journal, SessionId(0)).is_err());
        world.restart();
        let begun = world
            .0
            .borrow()
            .flushed
            .iter()
            .any(|line| line.windows(13).any(|w| w == b"undo_prepared"));
        let present = world.see(&target);
        let journal = world.recover().unwrap();
        let state = journal.changes()[0].state;
        if begun {
            assert_eq!(
                (state, world.see(&target)),
                (State::Undone, change.old().clone())
            );
            finished_by_recovery += usize::from(present != *change.old());
        } else {
            assert_eq!((state, world.see(&target)), (State::Applied, Value::Absent));
        }
    }
    assert!(finished_by_recovery > 0);
}

/// Random sessions, interruptions, and somebody else changing the same settings in between. The pretend
/// PC checks every value an undo overwrites.
#[test]
fn undo_never_overwrites_a_value_the_app_did_not_write() {
    let targets = system_targets();
    let (mut undone, mut stopped, mut interrupted) = (0, 0, 0);
    for seed in 0..1500 {
        let mut random = Random(seed);
        let world = Handle::new();
        let mut journal = world.open().unwrap();
        for turn in 0..30 {
            if random.below(4) == 0 {
                let trouble = *random.pick(&[Trouble::Death, Trouble::Failure]);
                world.arm(trouble, random.below(40));
            }
            let (entry, target) = random.pick(&targets);
            let result = match random.below(4) {
                0 | 1 => match world.plan(entry, target) {
                    Ok(change) => {
                        let session = match journal.changes().last() {
                            Some(last) if random.below(2) == 0 => last.session,
                            _ => journal.next_session(),
                        };
                        world.apply(&mut journal, session, &change).map(|_| ())
                    }
                    Err(_) => Ok(()),
                },
                2 => {
                    let sessions = journal.next_session().0;
                    let session = SessionId(random.next() % sessions.max(1));
                    world.undo(&mut journal, session).map(|whole| {
                        undone += usize::from(whole);
                        stopped += usize::from(!whole);
                    })
                }
                _ => {
                    outsider(&world, &mut random, target, turn);
                    Ok(())
                }
            };
            if result.is_err() {
                interrupted += 1;
                world.restart();
                if random.below(3) == 0 {
                    outsider(&world, &mut random, target, turn);
                }
                journal = world.recover().unwrap();
                world.inspect(&journal);
            }
        }
    }
    assert!(
        undone > 1000 && stopped > 500 && interrupted > 1000,
        "{undone} {stopped} {interrupted}"
    );
}

/// Somebody sets a value of their own, or puts back one that was there before.
fn outsider(world: &Handle, random: &mut Random, target: &Target, turn: usize) {
    let mine = format!("192.0.2.{}", 100 + turn);
    let original = broken_pc().read(target).unwrap();
    let value = match target {
        _ if random.below(3) == 0 => original,
        Target::HostsLine { .. } => line(&format!("{mine} example.net")),
        Target::AdapterDns { .. } => Value::Servers(mine),
        Target::WinHttpProxy => Value::Proxy {
            server: mine,
            bypass: None,
        },
        _ => return,
    };
    world.0.borrow_mut().outsider(target, &value);
}

#[test]
fn undo_stops_at_a_value_it_did_not_write_until_told_to_keep_it() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    for (entry, target) in [
        ("adapter_dns_automatic", dns()),
        ("hosts_line_off", hosts(1)),
    ] {
        let change = world.plan(entry, &target).unwrap();
        world.apply(&mut journal, SessionId(0), &change).unwrap();
    }
    let theirs = line("192.0.2.7 example.net");
    world.0.borrow_mut().outsider(&hosts(1), &theirs);

    let result = journal.undo(SessionId(0), &[], &mut world.clone()).unwrap();
    assert_eq!(result.done, []);
    assert_eq!(result.stopped, Some((ChangeId(1), theirs.clone())));
    assert_eq!(journal.changes()[1].state, State::Applied);
    assert_eq!(world.see(&dns()), Value::Absent);

    let result = journal
        .undo(SessionId(0), &[ChangeId(1)], &mut world.clone())
        .unwrap();
    assert_eq!((result.done, result.stopped), (vec![ChangeId(0)], None));
    assert_eq!(world.see(&hosts(1)), theirs);
    assert_ne!(world.see(&dns()), Value::Absent);
}

/// Both changes wrote the same new value, so comparing values alone would undo the older one.
#[test]
fn an_older_change_waits_for_the_newer_one() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    let first = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(0), &first).unwrap();
    let theirs = Value::Servers("192.0.2.7".into());
    world.0.borrow_mut().outsider(&dns(), &theirs);
    let second = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(1), &second).unwrap();

    assert!(!world.undo(&mut journal, SessionId(0)).unwrap());
    assert!(world.undo(&mut journal, SessionId(1)).unwrap());
    assert_eq!(world.see(&dns()), theirs);
}

/// Without a restart: Windows failed once, and the user simply tries again.
#[test]
fn an_open_change_is_settled_before_the_next_one_on_its_target() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    // One read, five moments of the first record, two of the write; then reading back fails.
    world.arm(Trouble::Failure, 8);
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(result, Err(Error::Machine(Fault::Timeout))));
    assert_eq!(journal.changes()[0].state, State::Prepared);

    let theirs = Value::Servers("192.0.2.7".into());
    world.0.borrow_mut().outsider(&dns(), &theirs);
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(1), &change).unwrap();
    let states: Vec<State> = journal.changes().iter().map(|c| c.state).collect();
    assert_eq!(states, [State::Unclear, State::Applied]);
}

#[test]
fn nothing_is_written_behind_a_torn_record() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    // One read, then half of the first record.
    world.arm(Trouble::Failure, 3);
    for _ in 0..2 {
        let result = world.apply(&mut journal, SessionId(0), &change);
        assert!(matches!(result, Err(Error::Store(_))));
    }
    assert_ne!(world.see(&dns()), Value::Absent);
    let mut journal = world.recover().unwrap();
    assert_eq!(world.0.borrow().disk, b"");
    world.apply(&mut journal, SessionId(0), &change).unwrap();
    world.inspect(&journal);
}

#[test]
fn a_record_of_an_older_version_can_be_undone_without_its_entry() {
    let world = Handle::new();
    let target = Target::RegistryValue {
        hive: Hive::LocalMachine,
        key: r"SOFTWARE\Example".into(),
        name: "Gone".into(),
    };
    let ours = Value::dword(0);
    let odd = Value::Registry {
        kind: 1,
        data: Bytes(vec![0x41, 0x00, 0x42]),
    };
    {
        let mut inner = world.0.borrow_mut();
        inner.pc.cells.push((target.clone(), ours.clone()));
        inner.ours.push((target.clone(), ours));
        inner.disk = concat!(
            r#"{"schema":1,"change":0,"session":0,"user_sid":"S-1-5-21-1-2-3-1001","#,
            r#""entry":"dropped_long_ago","#,
            r#""target":{"type":"registry_value","data":{"hive":"local_machine","key":"SOFTWARE\\Example","name":"Gone"}},"#,
            r#""old":{"type":"registry","data":{"kind":1,"data":"410042"}},"#,
            r#""new":{"type":"registry","data":{"kind":4,"data":"00000000"}},"state":"verified"}"#,
            "\n"
        )
        .into();
    }
    assert!(find("dropped_long_ago").is_none());
    let mut journal = world.open().unwrap();
    assert!(world.undo(&mut journal, SessionId(0)).unwrap());
    assert_eq!(world.see(&target), odd);
}

#[test]
fn a_file_that_cannot_be_trusted_is_not_opened() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    for (entry, target) in [
        ("adapter_dns_automatic", dns()),
        ("hosts_line_off", hosts(1)),
    ] {
        let change = world.plan(entry, &target).unwrap();
        world.apply(&mut journal, SessionId(0), &change).unwrap();
    }
    let good = String::from_utf8(world.0.borrow().disk.clone()).unwrap();
    let lines: Vec<&str> = good.split_inclusive('\n').collect();
    let open = |text: String| {
        let world = Handle::new();
        world.0.borrow_mut().disk = text.into();
        world.open().map(|journal| journal.changes().len())
    };
    assert_eq!(open(good.clone()).unwrap(), 2);
    assert_eq!(open(format!("{good}{{\"schema\":1,")).unwrap(), 2, "torn");

    let damaged = |text: String| match open(text) {
        Err(Error::Damaged { line }) => line,
        other => panic!("{other:?}"),
    };
    assert_eq!(damaged(format!("{}garbage\n{}", lines[0], lines[1])), 1);
    assert_eq!(damaged(good.replacen("\"schema\":1", "\"schema\":0", 1)), 0);
    assert_eq!(damaged([lines[2], lines[0]].concat()), 1, "ids go up");
    assert_eq!(
        damaged(good.replacen("192.0.2.1", "192.0.2.9", 1)),
        1,
        "two records disagree about one change"
    );
    let user =
        r#""target":{"type":"registry_value","data":{"hive":"current_user","key":"k","name":"n"}}"#;
    let system = r#""target":{"type":"adapter_dns","data":{"adapter":"{A}","family":"v4"}}"#;
    assert_eq!(damaged(good.replace(system, user)), 0, "the other journal");

    let newer = good.replacen("\"schema\":1", "\"schema\":2,\"more\":[]", 1);
    assert!(matches!(open(newer), Err(Error::Newer { line: 0 })));
}

#[test]
fn a_change_that_moved_after_the_check_is_refused() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    let theirs = Value::Servers("192.0.2.7".into());
    world.0.borrow_mut().outsider(&dns(), &theirs);
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(result, Err(Error::Refused(Reason::Changed))));

    world.0.borrow_mut().pc.ready = false;
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(result, Err(Error::Refused(Reason::NotMet(_)))));
    assert_eq!(world.see(&dns()), theirs);
    assert_eq!(world.0.borrow().disk, b"");
}

#[test]
fn a_user_setting_does_not_enter_the_system_journal() {
    let world = Handle::new();
    let target = find("user_proxy_off").unwrap().target.fixed().unwrap();
    let change = world.plan("user_proxy_off", &target).unwrap();
    let mut journal = world.open().unwrap();
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(result, Err(Error::Refused(Reason::WrongScope))));

    let mut own = Journal::open(world.clone(), Scope::User).unwrap();
    assert_eq!(
        world.apply(&mut own, SessionId(0), &change).unwrap().state,
        State::Applied
    );
    assert_eq!(world.see(&target), Value::dword(0));
}

#[test]
fn a_verdict_only_moves_forward() {
    let world = Handle::new();
    let mut journal = world.open().unwrap();
    let change = world
        .plan("winsock_reset", &Target::WinsockCatalog)
        .unwrap();
    let id = world.apply(&mut journal, SessionId(0), &change).unwrap();
    assert_eq!(id.state, State::NeedsRestart);
    assert_eq!(journal.waiting_for_check().count(), 1);

    journal.checked(id.change, Verdict::NotVerified).unwrap();
    journal.checked(id.change, Verdict::Verified).unwrap();
    let size = world.0.borrow().disk.len();
    for verdict in [
        Verdict::NotVerified,
        Verdict::Verified,
        Verdict::NeedsRestart,
    ] {
        journal.checked(id.change, verdict).unwrap();
    }
    assert_eq!(world.0.borrow().disk.len(), size);
    assert_eq!(journal.changes()[0].state, State::Verified);
    assert_eq!(journal.waiting_for_check().count(), 0);
    assert!(matches!(
        journal.checked(ChangeId(9), Verdict::Verified),
        Err(Error::NotWaiting)
    ));
    assert_eq!(journal.to_undo(SessionId(0), &[]).count(), 0);
}
