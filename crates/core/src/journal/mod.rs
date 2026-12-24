//! What was changed on this PC, and how to put it back.
//!
//! Every step is on disk before the next one starts, so whatever stops the program, the next start can
//! compare the PC with the last record and say what happened. The caller holds the exclusive lock.

mod record;

use std::io;

use serde::Deserialize;

pub use record::{BootId, ChangeId, Record, SCHEMA, SessionId, State};

use crate::{
    catalogue,
    contract::{EntryId, Failure, Fault, Reason, Refusal, Reply, Scope, Target, Value, Verdict},
    machine::Machine,
    policy::Change,
};

/// The journal file.
pub trait Store {
    fn read(&mut self) -> io::Result<Vec<u8>>;
    /// Adds bytes that are about to be cut off to a file for damaged records, and returns only once they
    /// are on the disk. They may come twice, after a crash in between.
    fn set_aside(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Cuts the file to its first `length` bytes.
    fn truncate(&mut self, length: usize) -> io::Result<()>;
    /// Writes at the end and returns only once the bytes are on the disk.
    fn append(&mut self, line: &[u8]) -> io::Result<()>;
}

/// Why the journal takes no new changes. Lines are counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The line is broken, or says something that cannot have happened.
    Damaged { line: u32 },
    /// A newer version of the app wrote it.
    Newer { line: u32 },
}

#[derive(Debug)]
pub enum Error {
    /// The journal could not be written. It accepts nothing more until it is opened again.
    Store(io::Error),
    Journal(Problem),
    Refused(Reason),
    /// Windows failed half-way. The change stays open, and the next recovery looks again.
    Open {
        change: ChangeId,
        target: Target,
        fault: Fault,
    },
    /// The change came out like this, but the journal could not be written. The next recovery looks again.
    NotRecorded {
        change: ChangeId,
        state: State,
    },
    /// Only the user can say what became of this earlier change. See `Journal::settle`.
    Question {
        change: ChangeId,
        target: Target,
        present: Value,
    },
    /// No change with this id is waiting for this.
    NotWaiting,
    /// The change is complete only after a restart, and there has been none.
    RestartFirst,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Store(error)
    }
}

impl Error {
    /// What the app is told. `step` is the step of the plan at work, 0 outside a plan.
    pub fn reply(self, step: u32) -> Reply {
        Reply::Failed(match self {
            Self::Store(_) => Failure::JournalWrite,
            Self::Journal(Problem::Damaged { line }) => Failure::JournalDamaged { line },
            Self::Journal(Problem::Newer { line }) => Failure::JournalNewer { line },
            Self::Refused(reason) => return Reply::Refused(Refusal { step, reason }),
            Self::Open {
                change,
                target,
                fault,
            } => Failure::Open {
                change,
                target,
                fault,
            },
            Self::NotRecorded { change, state } => Failure::NotRecorded { change, state },
            Self::Question {
                change,
                target,
                present,
            } => {
                return Reply::Question {
                    change,
                    target,
                    present,
                };
            }
            Self::NotWaiting => Failure::NotWaiting,
            Self::RestartFirst => Failure::RestartFirst,
        })
    }
}

/// How a change stands after one call.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub change: ChangeId,
    pub target: Target,
    pub state: State,
    /// What Windows said when something went wrong.
    pub fault: Option<Fault>,
    /// What the target holds, when only the user can say whether the change was cut or somebody chose
    /// this value later. The change stays open until `Journal::settle`.
    pub question: Option<Value>,
}

#[derive(Debug)]
pub enum Stopped {
    /// The target holds something else than we wrote.
    Present(Value),
    Fault(Fault),
    /// Nothing was changed.
    Store(io::Error),
    /// The write was tried and the target now stands like this, but the journal could not be written.
    NotRecorded(State),
}

#[derive(Debug)]
pub struct Undone {
    pub done: Vec<ChangeId>,
    /// The change undo stopped at. To go on without it, call `undo` again with it in `keep`.
    pub stopped: Option<(ChangeId, Stopped)>,
}

/// What a journal file says. Reading changes nothing, so the app can show a copy of the file.
#[derive(Debug)]
pub struct Contents {
    /// The last readable record of every change, oldest first.
    pub changes: Vec<Record>,
    /// The first line that cannot be used.
    pub problem: Option<Problem>,
    /// The last line, when it is complete and yet unreadable. A cut write seldom looks like that, so it may
    /// be the only record of a change that was made. The user has to know: `Journal::open` sets the line
    /// aside, and the next start no longer sees it.
    pub lost: Option<u32>,
    /// Changes with a record missing or out of place. They are shown, and never undone.
    broken: Vec<ChangeId>,
    /// The length without a torn last line.
    whole: usize,
}

impl Contents {
    pub fn read(bytes: &[u8], side: Scope) -> Self {
        let mut contents = Self {
            changes: Vec::new(),
            problem: None,
            lost: None,
            broken: Vec::new(),
            whole: 0,
        };
        for (line, text) in (0..).zip(bytes.split_inclusive(|&b| b == b'\n')) {
            let end = contents.whole + text.len();
            let problem = match record::intact(text) {
                Some(json) => contents.take(json, side, line).err(),
                // Only the last line can be a write that was cut. Such a line never took effect: the next
                // step waits until it is on the disk.
                None if end == bytes.len() => {
                    contents.lost = text.ends_with(b"\n").then_some(line);
                    break;
                }
                None => Some(Problem::Damaged { line }),
            };
            contents.problem = contents.problem.or(problem);
            contents.whole = end;
        }
        contents
    }

    fn take(&mut self, json: &[u8], side: Scope, line: u32) -> Result<(), Problem> {
        #[derive(Deserialize)]
        struct Version {
            schema: u32,
        }
        let damaged = Problem::Damaged { line };
        let version: Version = serde_json::from_slice(json).map_err(|_| damaged)?;
        if version.schema > SCHEMA {
            return Err(Problem::Newer { line });
        }
        let record: Record = serde_json::from_slice(json).map_err(|_| damaged)?;
        let id = record.change;
        let earlier = self.changes.iter().find(|c| c.change == id);
        let fits = match earlier {
            None => self.changes.last().is_none_or(|last| last.change < id),
            Some(earlier) => {
                Record {
                    state: record.state,
                    boot: record.boot.clone(),
                    ..earlier.clone()
                } == record
            }
        };
        let possible = version.schema == SCHEMA
            && record.target.scope() == side
            && record.state.follows(earlier.map(|c| c.state))
            && !(record.new == Value::Done && record.state == State::UndoPrepared);
        if fits {
            remember(&mut self.changes, record);
        }
        if fits && possible {
            return Ok(());
        }
        self.broken.push(id);
        Err(damaged)
    }
}

#[derive(Debug)]
pub struct Journal<S> {
    store: S,
    side: Scope,
    boot: BootId,
    contents: Contents,
    write_failed: bool,
}

impl<S: Store> Journal<S> {
    /// Call `recover` next. With a `problem` the journal still undoes the changes whose own records are
    /// whole, and refuses new ones.
    pub fn open(mut store: S, side: Scope, boot: BootId) -> io::Result<Self> {
        let bytes = store.read()?;
        let contents = Contents::read(&bytes, side);
        // Left in place, a torn line would swallow the start of the next record.
        if contents.whole < bytes.len() {
            store.set_aside(&bytes[contents.whole..])?;
            store.truncate(contents.whole)?;
        }
        Ok(Self {
            store,
            side,
            boot,
            contents,
            write_failed: false,
        })
    }

    pub fn contents(&self) -> &Contents {
        &self.contents
    }

    /// Changes whose probe has not run since, or which waited for a restart. Not the broken ones:
    /// `checked` takes no verdict for them, so they would wait forever.
    pub fn waiting_for_check(&self) -> impl Iterator<Item = &Record> {
        self.contents
            .changes
            .iter()
            .filter(|c| matches!(c.state, State::Applied | State::NeedsRestart))
            .filter(|c| !self.contents.broken.contains(&c.change))
    }

    /// Whether the change counts only after a restart that has not been yet.
    pub fn waits_for_restart(&self, record: &Record) -> bool {
        record.state == State::NeedsRestart && record.boot == self.boot
    }

    /// The session for a plan about to be applied.
    pub fn next_session(&self) -> SessionId {
        SessionId(self.next_id())
    }

    fn next_id(&self) -> u64 {
        let last = self.contents.changes.last();
        last.map_or(0, |last| last.change.0 + 1)
    }

    fn append(&mut self, record: Record) -> io::Result<()> {
        if self.write_failed {
            return Err(io::Error::other("an earlier journal write failed"));
        }
        let line = record::encode(&record)?;
        if let Err(error) = self.store.append(&line) {
            // Part of the line may be there. Another record behind it would be unreadable.
            self.write_failed = true;
            return Err(error);
        }
        remember(&mut self.contents.changes, record);
        Ok(())
    }

    fn record(&mut self, change: &Record, state: State) -> io::Result<State> {
        self.append(Record {
            state,
            boot: self.boot.clone(),
            ..change.clone()
        })?;
        Ok(state)
    }

    /// For what became of a write: when the record fails, the answer still says it.
    fn conclude(&mut self, change: &Record, state: State) -> Result<State, Error> {
        self.record(change, state).map_err(|_| Error::NotRecorded {
            change: change.change,
            state,
        })
    }

    pub fn apply(
        &mut self,
        session: SessionId,
        user_sid: &str,
        change: &Change,
        machine: &mut impl Machine,
    ) -> Result<Outcome, Error> {
        if let Some(problem) = self.contents.problem {
            return Err(Error::Journal(problem));
        }
        if change.target().scope() != self.side {
            return Err(Error::Refused(Reason::WrongScope));
        }
        // Nothing new touches a target while an older change of it is open: the new value would be
        // taken for the outcome of the old change.
        let changes = &self.contents.changes;
        let open = changes
            .iter()
            .find(|c| is_open(c) && c.target == *change.target())
            .cloned();
        if let Some(open) = open {
            let outcome = self.look(&open, machine)?;
            let (change, target) = (open.change, open.target);
            if let Some(fault) = outcome.fault {
                return Err(Error::Open {
                    change,
                    target,
                    fault,
                });
            }
            if let Some(present) = outcome.question {
                return Err(Error::Question {
                    change,
                    target,
                    present,
                });
            }
        }
        change.still_true(machine).map_err(Error::Refused)?;
        let record = Record {
            schema: SCHEMA,
            change: ChangeId(self.next_id()),
            session,
            boot: self.boot.clone(),
            user_sid: user_sid.into(),
            entry: EntryId(change.entry().id.into()),
            target: change.target().clone(),
            old: change.old().clone(),
            new: change.new_value().clone(),
            state: State::Prepared,
        };
        self.append(record.clone())?;
        let fault = match machine.replace(&record.target, &record.old, &record.new) {
            Ok(true) => None,
            Ok(false) => {
                self.conclude(&record, State::NotApplied)?;
                return Err(Error::Refused(Reason::Changed));
            }
            Err(fault) => Some(fault),
        };
        let mut state =
            after_write(&record, fault.is_none(), machine).map_err(|fault| Error::Open {
                change: record.change,
                target: record.target.clone(),
                fault,
            })?;
        // A command that failed or still runs has begun its work all the same.
        let begun = matches!(fault, None | Some(Fault::Timeout | Fault::Command(_)));
        if begun && change.entry().needs_restart && state != State::NotApplied {
            state = State::NeedsRestart;
        }
        self.conclude(&record, state)?;
        Ok(Outcome {
            change: record.change,
            target: record.target,
            state,
            fault,
            question: None,
        })
    }

    /// Notes what the probe said. A verdict only moves forward, so a caller that repeats itself cannot
    /// fill the disk.
    pub fn checked(&mut self, change: ChangeId, verdict: Verdict) -> Result<(), Error> {
        let rank = |state| match state {
            State::Applied => Some(0),
            State::NeedsRestart => Some(1),
            State::NotVerified => Some(2),
            State::Verified => Some(3),
            _ => None,
        };
        let state = match verdict {
            Verdict::NeedsRestart => State::NeedsRestart,
            Verdict::NotVerified => State::NotVerified,
            Verdict::Verified => State::Verified,
        };
        let record = self
            .whole(change)
            .filter(|c| rank(c.state).is_some())
            .ok_or(Error::NotWaiting)?;
        if rank(record.state) < rank(state) {
            if record.state == State::NeedsRestart && record.boot == self.boot {
                return Err(Error::RestartFirst);
            }
            self.record(&record, state)?;
        }
        Ok(())
    }

    /// Looks at every change that was cut short and records what became of it. It never changes the PC:
    /// what the records cannot tell comes back as a question.
    pub fn recover(&mut self, machine: &mut impl Machine) -> io::Result<Vec<Outcome>> {
        let Contents {
            changes, broken, ..
        } = &self.contents;
        let open: Vec<Record> = changes
            .iter()
            .filter(|c| is_open(c) && !broken.contains(&c.change))
            .cloned()
            .collect();
        open.iter()
            .map(|record| self.look(record, machine))
            .collect()
    }

    fn look(&mut self, record: &Record, machine: &mut impl Machine) -> io::Result<Outcome> {
        let mut outcome = Outcome {
            change: record.change,
            target: record.target.clone(),
            state: record.state,
            fault: None,
            question: None,
        };
        match machine.read(&record.target) {
            Err(fault) => outcome.fault = Some(fault),
            Ok(present) => match verdict(record, &present) {
                // Nobody can tell whether it began. If it did, only a restart ends it.
                Some(State::Unclear) if self.may_wait_for_restart(record) => {
                    outcome.state = self.record(record, State::NeedsRestart)?;
                }
                Some(state) => outcome.state = self.record(record, state)?,
                None => outcome.question = Some(present),
            },
        }
        Ok(outcome)
    }

    fn may_wait_for_restart(&self, record: &Record) -> bool {
        record.state == State::Prepared
            && record.boot == self.boot
            && catalogue::find(&record.entry.0).is_some_and(|entry| entry.needs_restart)
    }

    /// Looks at one open change again. With a question in the answer, `settle` would write.
    pub fn review(
        &mut self,
        change: ChangeId,
        machine: &mut impl Machine,
    ) -> Result<Outcome, Error> {
        let record = self
            .whole(change)
            .filter(is_open)
            .ok_or(Error::NotWaiting)?;
        Ok(self.look(&record, machine)?)
    }

    /// The user's answer to a question: finish the change, or leave what is there. Leaving also closes a
    /// change whose target cannot be read any more, such as an adapter that is gone.
    pub fn settle(
        &mut self,
        change: ChangeId,
        finish: bool,
        machine: &mut impl Machine,
    ) -> Result<Outcome, Error> {
        let record = self
            .whole(change)
            .filter(is_open)
            .ok_or(Error::NotWaiting)?;
        let mut outcome = self.look(&record, machine)?;
        let question = outcome.question.take();
        if question.is_none() && (finish || outcome.fault.is_none()) {
            return Ok(outcome);
        }
        outcome.state = if let Some(present) = question
            && finish
        {
            let undo = record.state == State::UndoPrepared;
            let value = if undo { &record.old } else { &record.new };
            let failed = |fault| Error::Open {
                change,
                target: record.target.clone(),
                fault,
            };
            let written = machine.replace(&record.target, &present, value);
            if !written.map_err(failed)? {
                return Err(Error::Refused(Reason::Changed));
            }
            if undo {
                after_undo(&record, &machine.read(&record.target).map_err(failed)?)
            } else {
                State::Applied
            }
        } else {
            State::Unclear
        };
        self.conclude(&record, outcome.state)?;
        Ok(outcome)
    }

    /// What undoing a session would touch, newest first, without the changes in `keep`.
    pub fn to_undo(&self, session: SessionId, keep: &[ChangeId]) -> impl Iterator<Item = &Record> {
        let changes = self.contents.changes.iter().rev();
        changes.filter(move |c| {
            c.session == session && !keep.contains(&c.change) && self.can_be_undone(c)
        })
    }

    /// What undo would take now, newest first: nothing that is open, and of several changes of one target
    /// only the last. Whether the PC still holds the value is for the caller to look at.
    pub fn in_effect(&self) -> impl Iterator<Item = &Record> {
        let changes = self.contents.changes.iter().rev();
        changes.filter(|c| !is_open(c) && self.can_be_undone(c) && !self.changed_later(c))
    }

    fn can_be_undone(&self, record: &Record) -> bool {
        record.new != Value::Done
            && is_live(record)
            && !self.contents.broken.contains(&record.change)
    }

    fn changed_later(&self, record: &Record) -> bool {
        let mut changes = self.contents.changes.iter();
        changes.any(|c| c.change > record.change && c.target == record.target && is_live(c))
    }

    pub fn undo(
        &mut self,
        session: SessionId,
        keep: &[ChangeId],
        machine: &mut impl Machine,
    ) -> Undone {
        let changes: Vec<Record> = self.to_undo(session, keep).cloned().collect();
        let mut done = Vec::new();
        for record in changes {
            match self.undo_one(&record, machine) {
                Ok(true) => done.push(record.change),
                Ok(false) => {}
                Err(why) => {
                    let stopped = Some((record.change, why));
                    return Undone { done, stopped };
                }
            }
        }
        let stopped = None;
        Undone { done, stopped }
    }

    /// `false` when it turns out that the change never happened.
    fn undo_one(&mut self, record: &Record, machine: &mut impl Machine) -> Result<bool, Stopped> {
        let target = &record.target;
        let mut present = machine.read(target).map_err(Stopped::Fault)?;
        let changed_later = self.changed_later(record);
        if record.state == State::Prepared {
            let state = verdict(record, &present).unwrap_or(State::Unclear);
            self.record(record, state).map_err(Stopped::Store)?;
            if state == State::NotApplied {
                return Ok(false);
            }
        }
        if changed_later || (present != record.new && present != record.old) {
            return Err(Stopped::Present(present));
        }
        // The user has just agreed to this undo, so one that was cut earlier simply goes on.
        if record.state != State::UndoPrepared {
            self.record(record, State::UndoPrepared)
                .map_err(Stopped::Store)?;
        }
        if present == record.new {
            machine
                .replace(target, &record.new, &record.old)
                .map_err(Stopped::Fault)?;
            present = machine.read(target).map_err(Stopped::Fault)?;
        }
        let state = after_undo(record, &present);
        self.record(record, state)
            .map_err(|_| Stopped::NotRecorded(state))?;
        if state == State::Undone {
            Ok(true)
        } else {
            Err(Stopped::Present(present))
        }
    }

    /// A change by id, unless its records are broken.
    fn whole(&self, id: ChangeId) -> Option<Record> {
        let mut changes = self.contents.changes.iter();
        changes
            .find(|c| c.change == id && !self.contents.broken.contains(&id))
            .cloned()
    }
}

fn is_open(record: &Record) -> bool {
    matches!(record.state, State::Prepared | State::UndoPrepared)
}

/// The change may still be in effect.
fn is_live(record: &Record) -> bool {
    !matches!(record.state, State::NotApplied | State::Undone)
}

fn remember(changes: &mut Vec<Record>, record: Record) {
    match changes.iter_mut().find(|c| c.change == record.change) {
        Some(earlier) => *earlier = record,
        None => changes.push(record),
    }
}

/// What became of an open change, or `None` when a cut change and a later choice of somebody look the
/// same: an adapter that is down, and our own value after an undo had begun.
fn verdict(record: &Record, present: &Value) -> Option<State> {
    if record.state == State::UndoPrepared {
        return (*present != record.new).then(|| after_undo(record, present));
    }
    if record.new == Value::Done {
        return (*present != Value::AdapterDown).then_some(State::Unclear);
    }
    Some(if *present == record.new {
        State::Applied
    } else if *present == record.old {
        State::NotApplied
    } else {
        State::Unclear
    })
}

fn after_undo(record: &Record, present: &Value) -> State {
    if *present == record.old {
        State::Undone
    } else {
        State::Unclear
    }
}

/// What became of a change a moment after the write. `finished` means it came back without an error.
fn after_write(
    record: &Record,
    finished: bool,
    machine: &mut impl Machine,
) -> Result<State, Fault> {
    if finished && record.new == Value::Done {
        return Ok(State::Applied);
    }
    let present = machine.read(&record.target)?;
    if let Some(state) = verdict(record, &present) {
        return Ok(state);
    }
    // The restart of the adapter failed just now, in this very call, so nobody else took it down.
    Ok(if machine.replace(&record.target, &present, &record.new)? {
        State::Applied
    } else {
        State::Unclear
    })
}
