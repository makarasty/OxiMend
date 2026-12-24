//! The journal against a PC that can stop at any moment.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::struct_excessive_bools,
    reason = "helpers of tests, which the lints do not see as tests"
)]

mod common;

use std::{cell::RefCell, collections::BTreeMap, io, rc::Rc};

use common::{Pc, Random, adapter, broken_pc, dns, hosts, line};
use mend_core::{
    catalogue::{ENTRIES, TargetRule, find},
    contract::{
        Bytes, EntryId, Fault, Hive, Plan, Precondition, Reason, Scope, Step, Target, Value,
        Verdict,
    },
    journal::{
        BootId, ChangeId, Contents, Error, Journal, Outcome, Problem, SessionId, State, Stopped,
        Store, Undone,
    },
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
    aside: Vec<u8>,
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
    /// Recovery may look and take notes, never touch the PC.
    recovering: bool,
    /// Somebody writes this right before our next write.
    rush: Option<Value>,
    boot: u32,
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
            // The user lets the restart that was cut finish, always the latest change.
            None if *value == Value::Done => {
                *self.done.last_entry().unwrap().get_mut() = true;
            }
            _ => {}
        }
        self.pc.set(target, value).unwrap();
        self.ours.retain(|(t, _)| t != target);
        self.ours.push((target.clone(), value.clone()));
    }

    fn outsider(&mut self, target: &Target, value: &Value) {
        self.pc.set(target, value).unwrap();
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

    fn replace(&mut self, target: &Target, expected: &Value, value: &Value) -> Result<bool, Fault> {
        let mut world = self.0.borrow_mut();
        assert!(!world.recovering, "recovery touched the PC");
        if world.dead {
            return Err(Fault::Timeout);
        }
        if let Some(theirs) = world.rush.take() {
            world.outsider(target, &theirs);
        }
        if world.pc.read(target)? != *expected {
            return Ok(false);
        }
        let restart = matches!(target, Target::Adapter { .. });
        // Before, after, and for a restart also between "down" and "up".
        match world.strike(if restart { 3 } else { 2 }) {
            None => world.put(target, value),
            Some(0) => return Err(Fault::AccessDenied),
            Some(1) => {
                world.put(target, value);
                return Err(Fault::Timeout);
            }
            Some(_) => {
                world.pc.set(target, &Value::AdapterDown).unwrap();
                return Err(Fault::Timeout);
            }
        }
        Ok(true)
    }

    fn holds(&mut self, condition: Precondition, target: &Target) -> Result<bool, Fault> {
        self.0.borrow_mut().pc.holds(condition, target)
    }
}

impl Store for Handle {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.borrow().disk.clone())
    }

    fn set_aside(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut world = self.0.borrow_mut();
        let trouble = world.strike(2);
        if trouble != Some(0) {
            world.aside.extend(bytes);
        }
        trouble.map_or(Ok(()), |_| Err(io::Error::other("cut")))
    }

    fn truncate(&mut self, length: usize) -> io::Result<()> {
        let mut world = self.0.borrow_mut();
        let cut = world.disk[length..].to_vec();
        assert!(world.aside.ends_with(&cut), "bytes were destroyed");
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
            aside: Vec::new(),
            moments_left: None,
            moments_seen: 0,
            trouble: Trouble::Death,
            every_byte: false,
            dead: false,
            flushed: Vec::new(),
            ours: Vec::new(),
            undoing: false,
            recovering: false,
            rush: None,
            boot: 1,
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

    fn open(&self) -> Journal<Self> {
        self.open_as(Scope::System).unwrap()
    }

    fn open_as(&self, side: Scope) -> io::Result<Journal<Self>> {
        let boot = BootId(self.0.borrow().boot.to_string());
        Journal::open(self.clone(), side, boot)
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
        let value = entry.new_value(&world.pc.read(target).unwrap())?;
        let plan = Plan {
            steps: vec![Step {
                entry: EntryId(id.into()),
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

    fn undo(&self, journal: &mut Journal<Self>, session: SessionId) -> Undone {
        self.0.borrow_mut().undoing = true;
        let result = journal.undo(session, &[], &mut self.clone());
        self.0.borrow_mut().undoing = false;
        result
    }

    /// The next start. Returns the changes only the user can settle.
    fn recover(&self) -> io::Result<(Journal<Self>, Vec<ChangeId>)> {
        let mut journal = self.open_as(Scope::System)?;
        self.0.borrow_mut().recovering = true;
        let report = journal.recover(&mut self.clone());
        self.0.borrow_mut().recovering = false;
        let mut questions = Vec::new();
        for outcome in report? {
            if outcome.fault.is_some() {
                return Err(io::Error::other("Windows failed"));
            }
            questions.extend(outcome.question.map(|_| outcome.change));
        }
        Ok((journal, questions))
    }

    fn settle(
        &self,
        journal: &mut Journal<Self>,
        change: ChangeId,
        finish: bool,
    ) -> Result<Outcome, Error> {
        self.0.borrow_mut().undoing = true;
        let result = journal.settle(change, finish, &mut self.clone());
        self.0.borrow_mut().undoing = false;
        result
    }

    /// The next start, with a user who wants every cut change finished.
    fn recover_and_finish(&self) -> Result<Journal<Self>, Error> {
        let (mut journal, questions) = self.recover()?;
        for change in questions {
            self.settle(&mut journal, change, true)?;
        }
        Ok(journal)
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
            .contents()
            .changes
            .iter()
            .map(|c| (c.change, c.state))
            .collect();
        for record in &journal.contents().changes {
            let done = *world.done.get(&record.change).expect("an invented change");
            match record.state {
                State::NotApplied => assert!(
                    !done || world.disturbed.contains(&record.change),
                    "{record:?} did happen"
                ),
                // The second is also said of a command that may have begun.
                State::Unclear | State::NeedsRestart => {}
                State::Prepared | State::UndoPrepared => panic!("still open: {record:?}"),
                _ => assert!(
                    done || world.disturbed.contains(&record.change),
                    "{record:?} never happened"
                ),
            }
        }
        for (change, done) in &world.done {
            assert!(!done || recorded.contains_key(change), "{change:?} is lost");
        }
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
    let mut journal = world.open_as(Scope::System)?;
    let session = journal.next_session();
    let mut first = None;
    for (entry, target) in entries {
        let change = world.plan(entry, target).unwrap();
        first.get_or_insert(world.apply(&mut journal, session, &change)?.change);
    }
    journal.checked(first.unwrap(), Verdict::Verified)?;
    world.undo(&mut journal, session);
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
    whole.inspect(&whole.recover_and_finish().unwrap());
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
            let mut journal = world.recover_and_finish().unwrap();
            world.inspect(&journal);

            // A second recovery finds nothing left to do.
            assert_eq!(journal.recover(&mut world.clone()).unwrap(), []);

            // Whatever is left can still be undone.
            assert!(world.undo(&mut journal, SessionId(0)).stopped.is_none());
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
            let _ = world.recover_and_finish();
            let cut = world.0.borrow().moments_left.is_none();
            world.restart();
            let mut journal = world.recover_and_finish().unwrap();
            world.inspect(&journal);
            assert!(world.undo(&mut journal, SessionId(0)).stopped.is_none());
            assert_eq!(world.cells(), start);
            if !cut {
                break;
            }
        }
    }
}

/// When the old value is back, the next start only takes a note. When ours is still there, it asks:
/// somebody may have chosen that value after the undo.
#[test]
fn an_interrupted_undo_finishes_at_the_next_start() {
    let target = dns();
    let prepare = || {
        let world = Handle::new();
        let mut journal = world.open();
        let change = world.plan("adapter_dns_automatic", &target).unwrap();
        world.apply(&mut journal, SessionId(0), &change).unwrap();
        world.0.borrow_mut().moments_seen = 0;
        (world, journal, change)
    };
    let (world, mut journal, _) = prepare();
    assert!(world.undo(&mut journal, SessionId(0)).stopped.is_none());
    let moments = world.0.borrow().moments_seen;

    let (mut noted, mut asked) = (0, 0);
    for moment in 0..moments {
        let (world, mut journal, change) = prepare();
        world.arm(Trouble::Death, moment);
        assert!(world.undo(&mut journal, SessionId(0)).stopped.is_some());
        world.restart();
        let begun = world
            .0
            .borrow()
            .flushed
            .iter()
            .any(|line| line.windows(13).any(|w| w == b"undo_prepared"));
        let (mut journal, questions) = world.recover().unwrap();
        let state = journal.contents().changes[0].state;
        if !begun {
            assert_eq!((state, world.see(&target)), (State::Applied, Value::Absent));
            continue;
        }
        if state == State::Undone {
            noted += 1;
        } else {
            assert_eq!(questions, [ChangeId(0)]);
            let outcome = world.settle(&mut journal, ChangeId(0), true).unwrap();
            assert_eq!(outcome.state, State::Undone);
            asked += 1;
        }
        assert_eq!(world.see(&target), *change.old());
    }
    assert!(noted > 0 && asked > 0);
}

/// Random sessions, interruptions, and somebody else changing the same settings in between. The pretend
/// PC checks every value an undo overwrites, and that recovery overwrites none.
#[test]
fn undo_never_overwrites_a_value_the_app_did_not_write() {
    let targets = system_targets();
    let (mut undone, mut stopped, mut interrupted, mut asked) = (0, 0, 0, 0);
    for seed in 0..1500 {
        let mut random = Random(seed);
        let world = Handle::new();
        let mut journal = world.open();
        for turn in 0..30 {
            if random.below(4) == 0 {
                let trouble = *random.pick(&[Trouble::Death, Trouble::Failure]);
                world.arm(trouble, random.below(40));
            }
            let (entry, target) = random.pick(&targets);
            let failed = match random.below(4) {
                0 | 1 => world.plan(entry, target).is_ok_and(|change| {
                    let session = match journal.contents().changes.last() {
                        Some(last) if random.below(2) == 0 => last.session,
                        _ => journal.next_session(),
                    };
                    world.apply(&mut journal, session, &change).is_err()
                }),
                2 => {
                    let sessions = journal.next_session().0;
                    let session = SessionId(random.next() % sessions.max(1));
                    let result = world.undo(&mut journal, session);
                    undone += result.done.len();
                    let why = result.stopped.map(|(_, why)| why);
                    stopped += usize::from(matches!(why, Some(Stopped::Present(_))));
                    matches!(
                        why,
                        Some(Stopped::Fault(_) | Stopped::Store(_) | Stopped::NotRecorded(_))
                    )
                }
                _ => {
                    outsider(&world, &mut random, entry, target, turn);
                    false
                }
            };
            if failed {
                interrupted += 1;
                world.restart();
                if random.below(3) == 0 {
                    outsider(&world, &mut random, entry, target, turn);
                }
                let (recovered, questions) = world.recover().unwrap();
                journal = recovered;
                for change in questions {
                    asked += 1;
                    let before = world.cells();
                    let finish = random.below(2) == 0;
                    world.settle(&mut journal, change, finish).unwrap();
                    assert!(finish || world.cells() == before);
                }
                world.inspect(&journal);
            }
        }
    }
    assert!(
        undone > 1000 && stopped > 500 && interrupted > 1000 && asked > 100,
        "{undone} {stopped} {interrupted} {asked}"
    );
}

/// Somebody sets a value of their own, puts back one that was there before, or picks the very value the
/// app would write. No comparison can tell the last one from ours, so it counts as ours.
fn outsider(world: &Handle, random: &mut Random, entry: &str, target: &Target, turn: usize) {
    let mine = format!("192.0.2.{}", 100 + turn);
    let original = broken_pc().read(target).unwrap();
    let new = find(entry).unwrap().new_value(&original).unwrap();
    let same = new != Value::Done && random.below(4) == 0;
    let value = match target {
        _ if same => new,
        _ if random.below(3) == 0 => original,
        Target::HostsLine { .. } => line(&format!("{mine} example.net")),
        Target::AdapterDns { .. } => Value::Servers(mine),
        Target::Adapter { .. } => Value::AdapterDown,
        Target::WinHttpProxy => Value::Proxy {
            server: mine,
            bypass: None,
        },
        _ => return,
    };
    let mut world = world.0.borrow_mut();
    world.outsider(target, &value);
    if same {
        world.ours.push((target.clone(), value));
    }
}

fn apply_two(world: &Handle) -> Journal<Handle> {
    let mut journal = world.open();
    for (entry, target) in [
        ("adapter_dns_automatic", dns()),
        ("hosts_line_off", hosts(1)),
    ] {
        let change = world.plan(entry, &target).unwrap();
        world.apply(&mut journal, SessionId(0), &change).unwrap();
    }
    journal
}

fn states(journal: &Journal<Handle>) -> Vec<State> {
    let changes = &journal.contents().changes;
    changes.iter().map(|c| c.state).collect()
}

#[test]
fn undo_stops_at_a_value_it_did_not_write_until_told_to_keep_it() {
    let world = Handle::new();
    let mut journal = apply_two(&world);
    let theirs = line("192.0.2.7 example.net");
    world.0.borrow_mut().outsider(&hosts(1), &theirs);

    let result = journal.undo(SessionId(0), &[], &mut world.clone());
    assert_eq!(result.done, []);
    assert!(matches!(result.stopped, Some((ChangeId(1), Stopped::Present(v))) if v == theirs));
    assert_eq!(states(&journal), [State::Applied, State::Applied]);
    assert_eq!(world.see(&dns()), Value::Absent);

    let result = journal.undo(SessionId(0), &[ChangeId(1)], &mut world.clone());
    assert_eq!(result.done, [ChangeId(0)]);
    assert!(result.stopped.is_none());
    assert_eq!(world.see(&hosts(1)), theirs);
    assert_ne!(world.see(&dns()), Value::Absent);
}

#[test]
fn an_undo_goes_on_without_an_adapter_that_is_gone() {
    let world = Handle::new();
    let mut journal = world.open();
    for (entry, target) in [
        ("hosts_line_off", hosts(1)),
        ("adapter_dns_automatic", dns()),
        ("hosts_line_off", hosts(2)),
    ] {
        let change = world.plan(entry, &target).unwrap();
        world.apply(&mut journal, SessionId(0), &change).unwrap();
    }
    world.0.borrow_mut().pc.cells.retain(|(t, _)| *t != dns());

    let first = journal.undo(SessionId(0), &[], &mut world.clone());
    assert_eq!(first.done, [ChangeId(2)]);
    let Some((gone, Stopped::Fault(Fault::Gone))) = first.stopped else {
        panic!("{first:?}");
    };
    let second = journal.undo(SessionId(0), &[gone], &mut world.clone());
    assert_eq!(second.done, [ChangeId(0)]);
    assert!(second.stopped.is_none());
    for number in [1, 2] {
        assert_eq!(
            Ok(world.see(&hosts(number))),
            broken_pc().read(&hosts(number))
        );
    }
}

/// Both changes wrote the same new value, so comparing values alone would undo the older one.
#[test]
fn an_older_change_waits_for_the_newer_one() {
    let world = Handle::new();
    let mut journal = world.open();
    let first = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(0), &first).unwrap();
    let theirs = Value::Servers("192.0.2.7".into());
    world.0.borrow_mut().outsider(&dns(), &theirs);
    let second = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(1), &second).unwrap();

    assert!(world.undo(&mut journal, SessionId(0)).stopped.is_some());
    assert!(world.undo(&mut journal, SessionId(1)).stopped.is_none());
    assert_eq!(world.see(&dns()), theirs);
}

#[test]
fn what_is_in_effect_is_what_undo_would_take() {
    let world = Handle::new();
    let mut journal = apply_two(&world);
    let listed = |journal: &Journal<Handle>| -> Vec<ChangeId> {
        journal.in_effect().map(|c| c.change).collect()
    };
    assert_eq!(listed(&journal), [ChangeId(1), ChangeId(0)]);
    // One newer change of the same target, and one that cannot be undone.
    let theirs = Value::Servers("192.0.2.7".into());
    world.0.borrow_mut().outsider(&dns(), &theirs);
    for (session, entry, target) in [
        (2, "adapter_dns_automatic", dns()),
        (3, "dns_cache_flush", Target::DnsCache),
    ] {
        let change = world.plan(entry, &target).unwrap();
        let session = SessionId(session);
        world.apply(&mut journal, session, &change).unwrap();
    }
    assert_eq!(listed(&journal), [ChangeId(2), ChangeId(1)]);
    assert!(world.undo(&mut journal, SessionId(2)).stopped.is_none());
    assert_eq!(listed(&journal), [ChangeId(1), ChangeId(0)]);
    // The list outlives the program.
    assert_eq!(listed(&world.open()), [ChangeId(1), ChangeId(0)]);
}

/// The records look the same whether the restart was cut or the user switched the adapter off later.
#[test]
fn recovery_does_not_switch_on_an_adapter_the_user_switched_off() {
    for finish in [false, true] {
        let world = Handle::new();
        let mut journal = world.open();
        let change = world.plan("adapter_restart", &adapter()).unwrap();
        // Two reads would be too many: one read, five moments of the record, one before the write.
        world.arm(Trouble::Death, 6);
        assert!(world.apply(&mut journal, SessionId(0), &change).is_err());
        world.restart();
        let mut inner = world.0.borrow_mut();
        inner.outsider(&adapter(), &Value::AdapterDown);
        drop(inner);

        for _ in 0..2 {
            let (_, questions) = world.recover().unwrap();
            assert_eq!(questions, [ChangeId(0)], "asked until there is an answer");
        }
        assert_eq!(world.see(&adapter()), Value::AdapterDown);
        let (mut journal, _) = world.recover().unwrap();
        let outcome = world.settle(&mut journal, ChangeId(0), finish).unwrap();
        let expected = if finish {
            (State::Applied, Value::AdapterUp)
        } else {
            (State::Unclear, Value::AdapterDown)
        };
        assert_eq!((outcome.state, world.see(&adapter())), expected);
        assert_eq!(world.recover().unwrap().1, []);
    }
}

#[test]
fn recovery_does_not_put_an_old_value_over_a_later_choice() {
    let world = Handle::new();
    let mut journal = world.open();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(0), &change).unwrap();
    // Undo writes the old value and dies before its last record.
    world.arm(Trouble::Death, 7);
    assert!(world.undo(&mut journal, SessionId(0)).stopped.is_some());
    assert_eq!(world.see(&dns()), *change.old());
    world.restart();
    world.0.borrow_mut().outsider(&dns(), &Value::Absent);

    let (mut journal, questions) = world.recover().unwrap();
    assert_eq!(questions, [ChangeId(0)]);
    // Nothing new on this target until the question is answered.
    world.0.borrow_mut().pc.set(&dns(), change.old()).unwrap();
    let next = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.0.borrow_mut().pc.set(&dns(), &Value::Absent).unwrap();
    let result = world.apply(&mut journal, SessionId(1), &next);
    assert!(matches!(
        result,
        Err(Error::Question {
            change: ChangeId(0),
            target,
            ..
        }) if target == dns()
    ));

    world.settle(&mut journal, ChangeId(0), false).unwrap();
    assert_eq!(world.see(&dns()), Value::Absent);
    assert_eq!(states(&journal), [State::Unclear]);
}

#[test]
fn a_value_that_changes_right_before_the_write_is_left_alone() {
    let world = Handle::new();
    let mut journal = world.open();
    let theirs = Value::Servers("192.0.2.7".into());
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.0.borrow_mut().rush = Some(theirs.clone());
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(result, Err(Error::Refused(Reason::Changed))));
    assert_eq!(world.see(&dns()), theirs);
    assert_eq!(states(&journal), [State::NotApplied]);

    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(1), &change).unwrap();
    let newer = Value::Servers("192.0.2.8".into());
    world.0.borrow_mut().rush = Some(newer.clone());
    let result = world.undo(&mut journal, SessionId(1));
    assert!(matches!(result.stopped, Some((ChangeId(1), Stopped::Present(v))) if v == newer));
    assert_eq!(world.see(&dns()), newer);
}

/// Without a restart: Windows failed once, and the user simply tries again.
#[test]
fn an_open_change_is_settled_before_the_next_one_on_its_target() {
    let world = Handle::new();
    let mut journal = world.open();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    // One read, five moments of the first record, two of the write; then reading back fails.
    world.arm(Trouble::Failure, 8);
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(
        result,
        Err(Error::Open {
            change: ChangeId(0),
            fault: Fault::Timeout,
            ..
        })
    ));
    assert_eq!(states(&journal), [State::Prepared]);

    let theirs = Value::Servers("192.0.2.7".into());
    world.0.borrow_mut().outsider(&dns(), &theirs);
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.apply(&mut journal, SessionId(1), &change).unwrap();
    assert_eq!(states(&journal), [State::Unclear, State::Applied]);
}

#[test]
fn nothing_is_written_behind_a_torn_record() {
    let world = Handle::new();
    let mut journal = world.open();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    // One read, then half of the first record.
    world.arm(Trouble::Failure, 3);
    for _ in 0..2 {
        let result = world.apply(&mut journal, SessionId(0), &change);
        assert!(matches!(result, Err(Error::Store(_))));
    }
    assert_ne!(world.see(&dns()), Value::Absent);
    let (mut journal, _) = world.recover().unwrap();
    assert_eq!(world.0.borrow().disk, b"");
    world.apply(&mut journal, SessionId(0), &change).unwrap();
    world.inspect(&journal);
}

/// The line as this version writes it. The checksum is written out, so a change of the format fails here.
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
    let record = |sum: &str, state: &str| {
        [
            sum,
            r#" {"schema":1,"change":0,"session":0,"boot":"1","user_sid":"S-1-5-21-1-2-3-1001","#,
            r#""entry":"dropped_long_ago","#,
            r#""target":{"type":"registry_value","data":{"hive":"local_machine","key":"SOFTWARE\\Example","name":"Gone"}},"#,
            r#""old":{"type":"registry","data":{"kind":1,"data":"410042"}},"#,
            r#""new":{"type":"registry","data":{"kind":4,"data":"00000000"}},"state":""#,
            state,
            "\"}\n",
        ]
        .concat()
    };
    {
        let mut inner = world.0.borrow_mut();
        inner.pc.cells.push((target.clone(), ours.clone()));
        inner.ours.push((target.clone(), ours));
        inner.disk = [
            record("3c1a082d", "prepared"),
            record("0f61468f", "applied"),
            record("77a820d6", "verified"),
        ]
        .concat()
        .into();
    }
    assert!(find("dropped_long_ago").is_none());
    let mut journal = world.open();
    assert_eq!(world.undo(&mut journal, SessionId(0)).done, [ChangeId(0)]);
    assert_eq!(world.see(&target), odd);
}

/// The lines of `apply_two`: prepared and applied for DNS, then the same for a hosts line.
fn lines(world: &Handle) -> Vec<String> {
    let text = String::from_utf8(world.0.borrow().disk.clone()).unwrap();
    text.split_inclusive('\n').map(String::from).collect()
}

/// Changes the text of a line and gives it a matching checksum.
fn forge(line: &str, from: &str, to: &str) -> String {
    let json = line[9..].trim_end().replacen(from, to, 1);
    assert_ne!(json, line[9..].trim_end());
    let sum = json.bytes().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(byte), |sum, _| {
            (sum >> 1) ^ if sum & 1 == 1 { 0xedb8_8320 } else { 0 }
        })
    });
    format!("{:08x} {json}\n", !sum)
}

#[test]
fn an_unreadable_last_line_is_a_torn_one() {
    let world = Handle::new();
    apply_two(&world);
    let good = lines(&world);
    for tail in [
        "x",
        "x\n",
        "\n",
        "00000000 {}\n",
        "\0\0\0\0\0\0\0\0\0\0\n",
        good[3].trim_end(),
    ] {
        world.0.borrow_mut().disk = format!("{}{tail}", good[..3].concat()).into();
        let (journal, _) = world.recover().unwrap();
        assert_eq!(journal.contents().problem, None, "{tail:?}");
        // Only a complete line may have been more than a cut write. It is reported once.
        let lost = tail.ends_with('\n').then_some(3);
        assert_eq!(journal.contents().lost, lost, "{tail:?}");
        assert!(world.0.borrow().aside.ends_with(tail.as_bytes()));
        assert_eq!(world.open().contents().lost, None);
        // The last record is gone, and the PC says the same.
        assert_eq!(states(&journal), [State::Applied, State::Applied]);
        assert_eq!(world.see(&hosts(1)), line("# 0.0.0.0 example.com"));
    }
}

#[test]
fn a_bad_line_in_the_middle_leaves_undo_of_the_other_changes() {
    let new = |world: &Handle| {
        world
            .plan("winhttp_proxy_off", &Target::WinHttpProxy)
            .unwrap()
    };
    for bad in 0..3 {
        let world = Handle::new();
        apply_two(&world);
        let mut damaged = lines(&world);
        damaged[bad] = damaged[bad].replacen("schema", "sch_ma", 1);
        world.0.borrow_mut().disk = damaged.concat().into();
        let size = world.0.borrow().disk.len();

        let line = u32::try_from(bad).unwrap();
        let problem = Problem::Damaged { line };
        // Reading for display changes nothing.
        let seen = Contents::read(&world.0.borrow().disk, Scope::System);
        assert_eq!((seen.problem, seen.changes.len()), (Some(problem), 2));

        let (mut journal, _) = world.recover().unwrap();
        let session = journal.next_session();
        let result = world.apply(&mut journal, session, &new(&world));
        assert!(matches!(result, Err(Error::Journal(p)) if p == problem));
        assert!(world.0.borrow().disk.len() >= size, "nothing was cut");

        // The first change without its `prepared` is broken, and no verdict can ever reach it.
        let waiting = journal.waiting_for_check().map(|c| c.change);
        let waiting: Vec<ChangeId> = waiting.collect();
        assert_eq!(waiting.contains(&ChangeId(0)), bad != 0);
        for change in waiting {
            journal.checked(change, Verdict::NotVerified).unwrap();
        }

        // Line 1 only said that the first change was applied, and the PC shows that itself.
        let whole: &[ChangeId] = match bad {
            0 => &[ChangeId(1)],
            1 => &[ChangeId(1), ChangeId(0)],
            _ => &[ChangeId(0)],
        };
        let result = world.undo(&mut journal, SessionId(0));
        assert_eq!(result.done, whole, "line {bad}");
        assert!(result.stopped.is_none());
        assert_eq!(world.see(&dns()) == Value::Absent, bad == 0);

        // The undo is on disk behind the bad line and is read back.
        let (journal, _) = world.recover().unwrap();
        assert_eq!(journal.contents().problem, Some(problem));
        assert_eq!(journal.to_undo(SessionId(0), &[]).count(), 0);
    }
}

#[test]
fn records_that_cannot_have_happened_are_not_believed() {
    let world = Handle::new();
    apply_two(&world);
    let good = lines(&world);
    let to = |line: &str, state: &str| {
        forge(
            line,
            "\"state\":\"applied\"",
            &format!("\"state\":\"{state}\""),
        )
    };
    let problem = |parts: &[&str]| Contents::read(parts.concat().as_bytes(), Scope::System).problem;
    let damaged = |line| Some(Problem::Damaged { line });
    let (prepared, applied) = (good[0].as_str(), good[1].as_str());
    let undo = to(applied, "undo_prepared");
    let undone = to(applied, "undone");
    assert_eq!(problem(&[prepared, applied, &undo, &undone]), None);
    assert_eq!(
        problem(&[prepared, applied, &undo, &undone, &undo]),
        damaged(4)
    );
    assert_eq!(problem(&[prepared, applied, &undone]), damaged(2));
    assert_eq!(problem(&[prepared, &undo]), damaged(1));
    assert_eq!(problem(&[prepared, prepared]), damaged(1));
    assert_eq!(
        problem(&[prepared, &to(applied, "not_applied"), &undo]),
        damaged(2)
    );
    assert_eq!(problem(&[applied]), damaged(0), "never prepared");
    assert_eq!(problem(&[&good[2], prepared]), damaged(1), "ids go up");

    let other = forge(applied, "192.0.2.1", "192.0.2.9");
    assert_eq!(problem(&[prepared, &other]), damaged(1), "two old values");
    let old_schema = forge(prepared, "\"schema\":1", "\"schema\":0");
    assert_eq!(problem(&[&old_schema]), damaged(0));
    let newer = forge(prepared, "\"schema\":1", "\"schema\":2,\"more\":[]");
    assert_eq!(problem(&[&newer]), Some(Problem::Newer { line: 0 }));
    let theirs = Contents::read(prepared.as_bytes(), Scope::User);
    assert_eq!(theirs.problem, damaged(0), "the other journal");

    let action = forge(
        &undo,
        r#""new":{"type":"absent"}"#,
        r#""new":{"type":"done"}"#,
    );
    let begin = forge(
        prepared,
        r#""new":{"type":"absent"}"#,
        r#""new":{"type":"done"}"#,
    );
    let end = forge(
        applied,
        r#""new":{"type":"absent"}"#,
        r#""new":{"type":"done"}"#,
    );
    assert_eq!(
        problem(&[&begin, &end, &action]),
        damaged(2),
        "undo of an action"
    );
}

#[test]
fn a_change_that_moved_after_the_check_is_refused() {
    let world = Handle::new();
    let mut journal = world.open();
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
    let mut journal = world.open();
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(result, Err(Error::Refused(Reason::WrongScope))));

    let mut own = world.open_as(Scope::User).unwrap();
    let outcome = world.apply(&mut own, SessionId(0), &change).unwrap();
    assert_eq!(outcome.state, State::Applied);
    assert_eq!(own.contents().changes[0].user_sid, SID);
    assert_eq!(world.see(&target), Value::dword(0));
}

#[test]
fn a_verdict_only_moves_forward() {
    let world = Handle::new();
    let mut journal = world.open();
    let change = world.plan("adapter_restart", &adapter()).unwrap();
    let id = world
        .apply(&mut journal, SessionId(0), &change)
        .unwrap()
        .change;
    assert_eq!(journal.waiting_for_check().count(), 1);

    journal.checked(id, Verdict::NotVerified).unwrap();
    journal.checked(id, Verdict::Verified).unwrap();
    let size = world.0.borrow().disk.len();
    for verdict in [
        Verdict::NotVerified,
        Verdict::Verified,
        Verdict::NeedsRestart,
    ] {
        journal.checked(id, verdict).unwrap();
    }
    assert_eq!(world.0.borrow().disk.len(), size);
    assert_eq!(states(&journal), [State::Verified]);
    assert_eq!(journal.waiting_for_check().count(), 0);
    assert!(matches!(
        journal.checked(ChangeId(9), Verdict::Verified),
        Err(Error::NotWaiting)
    ));
    assert_eq!(journal.to_undo(SessionId(0), &[]).count(), 0);
}

#[test]
fn a_change_that_needs_a_restart_is_not_verified_before_one() {
    let world = Handle::new();
    let mut journal = world.open();
    let change = world
        .plan("winsock_reset", &Target::WinsockCatalog)
        .unwrap();
    let outcome = world.apply(&mut journal, SessionId(0), &change).unwrap();
    assert_eq!(outcome.state, State::NeedsRestart);
    for _ in 0..2 {
        for verdict in [Verdict::Verified, Verdict::NotVerified] {
            let result = journal.checked(outcome.change, verdict);
            assert!(matches!(result, Err(Error::RestartFirst)));
        }
        // A new worker is not a new start of Windows.
        journal = world.open();
    }
    world.0.borrow_mut().boot = 2;
    let mut journal = world.open();
    journal.checked(outcome.change, Verdict::Verified).unwrap();
    assert_eq!(states(&journal), [State::Verified]);
}

/// Whatever the command did before it failed, only a restart ends it.
#[test]
fn a_command_that_was_started_needs_a_restart() {
    let catalog = Target::WinsockCatalog;
    // One read and five moments of the record come before the command.
    for (moment, state) in [(6, State::Unclear), (7, State::NeedsRestart)] {
        let world = Handle::new();
        let mut journal = world.open();
        let change = world.plan("winsock_reset", &catalog).unwrap();
        world.arm(Trouble::Failure, moment);
        let outcome = world.apply(&mut journal, SessionId(0), &change).unwrap();
        assert_eq!(outcome.state, state);
        assert!(outcome.fault.is_some());
    }
    // Cut at the same place. After a restart of Windows there is nothing to wait for.
    for (boot, state) in [(1, State::NeedsRestart), (2, State::Unclear)] {
        let world = Handle::new();
        let mut journal = world.open();
        let change = world.plan("winsock_reset", &catalog).unwrap();
        world.arm(Trouble::Death, 7);
        assert!(world.apply(&mut journal, SessionId(0), &change).is_err());
        world.restart();
        world.0.borrow_mut().boot = boot;
        assert_eq!(states(&world.recover().unwrap().0), [state]);
    }
}

#[test]
fn a_cut_change_of_an_adapter_that_is_gone_can_be_closed() {
    let world = Handle::new();
    let mut journal = world.open();
    let change = world.plan("adapter_restart", &adapter()).unwrap();
    world.arm(Trouble::Death, 6);
    assert!(world.apply(&mut journal, SessionId(0), &change).is_err());
    world.restart();
    world
        .0
        .borrow_mut()
        .pc
        .cells
        .retain(|(t, _)| *t != adapter());

    let mut journal = world.open();
    for finish in [true, false] {
        let seen = journal.review(ChangeId(0), &mut world.clone()).unwrap();
        assert_eq!(
            (seen.state, seen.fault),
            (State::Prepared, Some(Fault::Gone))
        );
        let outcome = world.settle(&mut journal, ChangeId(0), finish).unwrap();
        assert_eq!(outcome.fault, Some(Fault::Gone));
    }
    assert_eq!(states(&journal), [State::Unclear]);
    assert_eq!(journal.recover(&mut world.clone()).unwrap(), []);
}

/// The disk is full right after the write, so the answer is the only one who knows.
#[test]
fn a_change_that_cannot_be_recorded_is_told_all_the_same() {
    // One read, five moments of the first record, two of the write, one read.
    const LAST_RECORD: usize = 9;
    let world = Handle::new();
    let mut journal = world.open();
    let change = world.plan("adapter_dns_automatic", &dns()).unwrap();
    world.arm(Trouble::Failure, LAST_RECORD);
    let result = world.apply(&mut journal, SessionId(0), &change);
    assert!(matches!(
        result,
        Err(Error::NotRecorded {
            change: ChangeId(0),
            state: State::Applied
        })
    ));
    assert_eq!(world.see(&dns()), Value::Absent);

    let (mut journal, _) = world.recover().unwrap();
    assert_eq!(states(&journal), [State::Applied]);
    world.arm(Trouble::Failure, LAST_RECORD);
    let result = world.undo(&mut journal, SessionId(0));
    assert!(matches!(
        result.stopped,
        Some((ChangeId(0), Stopped::NotRecorded(State::Undone)))
    ));
    assert_eq!(world.see(&dns()), *change.old());
}
