//! What was changed on this PC, and how to put it back.
//!
//! Every step is on disk before the next one starts, so whatever stops the program, the next start can
//! compare the PC with the last record and say what happened. The caller holds the exclusive lock.

mod record;

use std::io;

use serde::Deserialize;

pub use record::{ChangeId, Record, SCHEMA, SessionId, State};

use crate::{
    contract::{EntryId, Fault, Reason, Scope, Target, Value, Verdict},
    machine::Machine,
    policy::Change,
};

/// The journal file.
pub trait Store {
    fn read(&mut self) -> io::Result<Vec<u8>>;
    /// Cuts the file to its first `length` bytes.
    fn truncate(&mut self, length: usize) -> io::Result<()>;
    /// Writes at the end and returns only once the bytes are on the disk.
    fn append(&mut self, line: &[u8]) -> io::Result<()>;
}

#[derive(Debug)]
pub enum Error {
    /// The journal could not be written. It accepts nothing more until it is opened again.
    Store(io::Error),
    /// A whole line that makes no sense, counted from 0. Nothing is guessed from such a file.
    Damaged {
        line: usize,
    },
    /// A newer version of the app wrote this line.
    Newer {
        line: usize,
    },
    Refused(Reason),
    /// Windows failed half-way. The change stays open, and the next recovery tries again.
    Machine(Fault),
    /// No change with this id is waiting for a verdict.
    NotWaiting,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Store(error)
    }
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        Self::Machine(fault)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub change: ChangeId,
    pub state: State,
    /// What Windows said when something went wrong.
    pub fault: Option<Fault>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Undone {
    pub done: Vec<ChangeId>,
    /// The change undo stopped at, and what its target holds now. The user decides.
    pub stopped: Option<(ChangeId, Value)>,
}

#[derive(Debug)]
pub struct Journal<S> {
    store: S,
    side: Scope,
    /// The last record of every change, oldest first.
    changes: Vec<Record>,
    write_failed: bool,
}

impl<S: Store> Journal<S> {
    /// Call `recover` next.
    pub fn open(mut store: S, side: Scope) -> Result<Self, Error> {
        let bytes = store.read()?;
        let whole = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1);
        let mut changes: Vec<Record> = Vec::new();
        for (number, line) in bytes[..whole].split_inclusive(|&b| b == b'\n').enumerate() {
            let record = parse(line, number)?;
            let fits = record.target.scope() == side
                && match changes.iter().find(|c| c.change == record.change) {
                    Some(earlier) => {
                        let state = record.state;
                        Record {
                            state,
                            ..earlier.clone()
                        } == record
                    }
                    None => changes
                        .last()
                        .is_none_or(|last| last.change < record.change),
                };
            if !fits {
                return Err(Error::Damaged { line: number });
            }
            remember(&mut changes, record);
        }
        // Left in place, a torn line would swallow the start of the next record.
        if whole < bytes.len() {
            store.truncate(whole)?;
        }
        Ok(Self {
            store,
            side,
            changes,
            write_failed: false,
        })
    }

    /// The last record of every change, oldest first.
    pub fn changes(&self) -> &[Record] {
        &self.changes
    }

    /// Changes whose probe has not run since, or which waited for a restart.
    pub fn waiting_for_check(&self) -> impl Iterator<Item = &Record> {
        self.changes
            .iter()
            .filter(|c| matches!(c.state, State::Applied | State::NeedsRestart))
    }

    /// The session for a plan about to be applied.
    pub fn next_session(&self) -> SessionId {
        SessionId(self.next_id())
    }

    fn next_id(&self) -> u64 {
        self.changes.last().map_or(0, |last| last.change.0 + 1)
    }

    fn append(&mut self, record: Record) -> Result<(), Error> {
        if self.write_failed {
            return Err(io::Error::other("an earlier journal write failed").into());
        }
        let mut line = serde_json::to_vec(&record).map_err(io::Error::from)?;
        line.push(b'\n');
        if let Err(error) = self.store.append(&line) {
            // Part of the line may be there. Another record behind it would be unreadable.
            self.write_failed = true;
            return Err(error.into());
        }
        remember(&mut self.changes, record);
        Ok(())
    }

    fn record(&mut self, change: &Record, state: State) -> Result<State, Error> {
        self.append(Record {
            state,
            ..change.clone()
        })?;
        Ok(state)
    }

    pub fn apply(
        &mut self,
        session: SessionId,
        user_sid: &str,
        change: &Change,
        machine: &mut impl Machine,
    ) -> Result<Outcome, Error> {
        if change.target().scope() != self.side {
            return Err(Error::Refused(Reason::WrongScope));
        }
        self.settle_target(change.target(), machine)?;
        change.still_true(machine).map_err(Error::Refused)?;
        let record = Record {
            schema: SCHEMA,
            change: ChangeId(self.next_id()),
            session,
            user_sid: user_sid.into(),
            entry: EntryId(change.entry().id.into()),
            target: change.target().clone(),
            old: change.old().clone(),
            new: change.new_value().clone(),
            state: State::Prepared,
        };
        self.append(record.clone())?;
        let fault = machine.write(&record.target, &record.new).err();
        let mut state = after_apply(&record, fault.is_none(), machine)?;
        if state == State::Applied && change.entry().needs_restart {
            state = State::NeedsRestart;
        }
        self.record(&record, state)?;
        Ok(Outcome {
            change: record.change,
            state,
            fault,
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
            .changes
            .iter()
            .find(|c| c.change == change && rank(c.state).is_some())
            .cloned()
            .ok_or(Error::NotWaiting)?;
        if rank(record.state) < rank(state) {
            self.record(&record, state)?;
        }
        Ok(())
    }

    /// Settles every change that was cut short. One that Windows still refuses stays open.
    pub fn recover(&mut self, machine: &mut impl Machine) -> Result<Vec<Outcome>, Error> {
        let open: Vec<Record> = self
            .changes
            .iter()
            .filter(|c| is_open(c))
            .cloned()
            .collect();
        let mut report = Vec::new();
        for record in open {
            let (state, fault) = match self.settle(&record, machine) {
                Ok(state) => (state, None),
                Err(Error::Machine(fault)) => (record.state, Some(fault)),
                Err(error) => return Err(error),
            };
            report.push(Outcome {
                change: record.change,
                state,
                fault,
            });
        }
        Ok(report)
    }

    /// Nothing new touches a target while an older change of it is open: the new value would be taken
    /// for the outcome of the old change.
    fn settle_target(&mut self, target: &Target, machine: &mut impl Machine) -> Result<(), Error> {
        let open = self
            .changes
            .iter()
            .find(|c| is_open(c) && c.target == *target)
            .cloned();
        if let Some(record) = open {
            self.settle(&record, machine)?;
        }
        Ok(())
    }

    fn settle(&mut self, record: &Record, machine: &mut impl Machine) -> Result<State, Error> {
        let state = if record.state == State::UndoPrepared {
            finish_undo(record, machine)?
        } else {
            after_apply(record, false, machine)?
        };
        self.record(record, state)
    }

    /// What undoing a session would touch, newest first, without the changes in `keep`.
    pub fn to_undo(&self, session: SessionId, keep: &[ChangeId]) -> impl Iterator<Item = &Record> {
        self.changes.iter().rev().filter(move |c| {
            c.session == session && c.new != Value::Done && is_live(c) && !keep.contains(&c.change)
        })
    }

    pub fn undo(
        &mut self,
        session: SessionId,
        keep: &[ChangeId],
        machine: &mut impl Machine,
    ) -> Result<Undone, Error> {
        let mut undone = Undone {
            done: Vec::new(),
            stopped: None,
        };
        let ids: Vec<ChangeId> = self.to_undo(session, keep).map(|c| c.change).collect();
        for id in ids {
            let Some(target) = self.live(id).map(|c| c.target.clone()) else {
                continue;
            };
            self.settle_target(&target, machine)?;
            // Settling may have shown that there is nothing left to undo.
            let Some(record) = self.live(id) else {
                continue;
            };
            let present = machine.read(&target)?;
            let changed_later = self
                .changes
                .iter()
                .any(|c| c.change > id && c.target == target && is_live(c));
            if changed_later || (present != record.new && present != record.old) {
                undone.stopped = Some((id, present));
                break;
            }
            self.record(&record, State::UndoPrepared)?;
            let state = finish_undo(&record, machine)?;
            self.record(&record, state)?;
            if state != State::Undone {
                undone.stopped = Some((id, machine.read(&target)?));
                break;
            }
            undone.done.push(id);
        }
        Ok(undone)
    }

    fn live(&self, id: ChangeId) -> Option<Record> {
        self.changes
            .iter()
            .find(|c| c.change == id && is_live(c))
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

fn parse(line: &[u8], number: usize) -> Result<Record, Error> {
    #[derive(Deserialize)]
    struct Version {
        schema: u32,
    }
    let damaged = |_| Error::Damaged { line: number };
    let version: Version = serde_json::from_slice(line).map_err(damaged)?;
    match version.schema {
        SCHEMA => serde_json::from_slice(line).map_err(damaged),
        0 => Err(Error::Damaged { line: number }),
        _ => Err(Error::Newer { line: number }),
    }
}

/// What became of a prepared change. `finished` means the write came back without an error.
fn after_apply(
    record: &Record,
    finished: bool,
    machine: &mut impl Machine,
) -> Result<State, Fault> {
    if record.new == Value::Done {
        if finished {
            return Ok(State::Applied);
        }
        // An adapter that is down was left so by a restart cut in the middle: `prepared` was written
        // while it was up.
        if machine.read(&record.target)? == Value::AdapterDown {
            machine.write(&record.target, &Value::Done)?;
            return Ok(State::Applied);
        }
        return Ok(State::Unclear);
    }
    let present = machine.read(&record.target)?;
    Ok(if present == record.new {
        State::Applied
    } else if present == record.old {
        State::NotApplied
    } else {
        State::Unclear
    })
}

/// Puts the old value back if the target still holds ours.
fn finish_undo(record: &Record, machine: &mut impl Machine) -> Result<State, Fault> {
    let mut present = machine.read(&record.target)?;
    if present == record.new {
        machine.write(&record.target, &record.old)?;
        present = machine.read(&record.target)?;
    }
    Ok(if present == record.old {
        State::Undone
    } else {
        State::Unclear
    })
}
