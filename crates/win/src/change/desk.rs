//! Answers the requests of the contract: in the worker for the system, in the app for the user's own
//! settings.

use std::{
    fs::{self, OpenOptions},
    io,
    marker::PhantomData,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use mend_core::{
    catalogue,
    contract::{
        EntryId, Failure, Fault, Language, Offer, Plan, ProtectedProbe, Reason, Refusal, Reply,
        Request, Target, UndoStop, Value, target_pages,
    },
    journal::{ChangeId, Error, Journal, Outcome, Record, SessionId, State, Stopped},
    policy::{self, Tokens},
    probe::{self, Answer},
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION, Storage::FileSystem::FILE_SHARE_READ,
};

use super::{JournalFile, Pc, Side, System, User, hosts, io_fault, text, tool::WaitAtEnd};
use crate::probe::drive::drives;
use crate::worker::{
    account::current_user,
    host::{self, Agreed, Consent, Limits, Session, Start},
    random, refused,
};

/// Whoever asked, and the user behind them.
pub trait Front {
    fn reply(&self, reply: &Reply) -> io::Result<()>;
    fn agreed(&self, changes: &[String]) -> io::Result<Option<Agreed<'_>>>;
    /// The request was cancelled or the app is gone. Start nothing new.
    fn stopped(&self) -> bool;
    fn language(&self) -> Language;
}

impl Front for Session<'_> {
    fn reply(&self, reply: &Reply) -> io::Result<()> {
        Session::reply(self, reply)
    }

    fn agreed(&self, changes: &[String]) -> io::Result<Option<Agreed<'_>>> {
        Session::agreed(self, changes)
    }

    fn stopped(&self) -> bool {
        self.app_gone() || self.cancelled()
    }

    fn language(&self) -> Language {
        Session::language(self)
    }
}

/// The app in front of its own desk.
pub struct Window<'a> {
    pub language: Language,
    /// Shows the changes and returns the user's answer, like the dialog of the worker.
    pub consent: &'a Consent<'a>,
    pub reply: &'a dyn Fn(&Reply) -> io::Result<()>,
    pub stop: &'a dyn Fn() -> bool,
}

impl Front for Window<'_> {
    fn reply(&self, reply: &Reply) -> io::Result<()> {
        (self.reply)(reply)
    }

    fn agreed(&self, changes: &[String]) -> io::Result<Option<Agreed<'_>>> {
        Agreed::ask(self.consent, self.language, changes, self.stop)
    }

    fn stopped(&self) -> bool {
        (self.stop)()
    }

    fn language(&self) -> Language {
        self.language
    }
}

/// The worker: serves one app until it is gone or idle.
pub fn serve(start: &Start, base: &Path, limits: Limits, consent: &Consent<'_>) -> io::Result<()> {
    host::run(start, base, limits, consent, |session| {
        let folder = &session.folder;
        let (file, user) = (folder.journal()?, start.user.clone());
        let mut desk = Desk::<System>::open(file, user, folder.backups(), session)?;
        Ok(move |request, session: &Session<'_>| desk.handle(request, session))
    })
}

pub struct Desk<S> {
    journal: Journal<JournalFile>,
    tokens: Tokens,
    user: String,
    /// See `Side`.
    files: PathBuf,
    _wait: WaitAtEnd,
    side: PhantomData<S>,
}

impl Desk<User> {
    /// For the app. `base` is the user's `LocalAppData` folder. `None` when another window of the app
    /// has the journal open.
    pub fn for_user(base: &Path, front: &impl Front) -> io::Result<Option<Self>> {
        let folder = base.join("OxiMend");
        fs::create_dir_all(&folder)?;
        let open = |name| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(FILE_SHARE_READ)
                .open(folder.join(name))
        };
        let journal = match open("journal") {
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed()) => {
                return Ok(None);
            }
            other => other?,
        };
        let file = JournalFile::new(journal, open("damaged")?);
        Self::open(file, current_user()?, folder, front).map(Some)
    }
}

impl<S: Side> Desk<S> {
    /// Opens the journal, finds out what became of changes that were cut short, and tells: a lost
    /// record first, then each such change, then those that still wait for their probe.
    fn open(
        file: JournalFile,
        user: String,
        files: PathBuf,
        front: &impl Front,
    ) -> io::Result<Self> {
        let opened = (|| {
            let boot = S::boot().map_err(|fault| io::Error::other(format!("{fault:?}")))?;
            let mut journal = Journal::open(file, S::SCOPE, boot)?;
            let found = journal.recover(&mut Pc::<S>::look(&files))?;
            Ok((journal, found))
        })();
        let (journal, found) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                front.reply(&Reply::Failed(Failure::JournalWrite))?;
                return Err(error);
            }
        };
        if let Some(line) = journal.contents().lost {
            front.reply(&Reply::RecordLost { line })?;
        }
        let session = |change| {
            let mut changes = journal.contents().changes.iter();
            changes
                .find(|c| c.change == change)
                .map_or(SessionId(change.0), |c| c.session)
        };
        for outcome in &found {
            front.reply(&told(session(outcome.change), outcome))?;
        }
        for waiting in journal.waiting_for_check() {
            if !found.iter().any(|outcome| outcome.change == waiting.change) {
                front.reply(&Reply::Result {
                    session: waiting.session,
                    change: waiting.change,
                    state: waiting.state,
                    fault: None,
                })?;
            }
        }
        // Half of the random number is enough to tell one run from another.
        let run = u64::try_from(random()? >> 64).map_err(io::Error::other)?;
        let tokens = Tokens::new(run);
        let desk = Self {
            journal,
            tokens,
            user,
            files,
            _wait: WaitAtEnd,
            side: PhantomData,
        };
        desk.tidy(true);
        Ok(desk)
    }

    /// Removes the copy of the hosts file once no record waits for it. When a record was lost, the copy
    /// may be all that is left of a cut write, so it stays under another name.
    fn tidy(&self, start: bool) {
        let contents = self.journal.contents();
        let waits = |c: &Record| is_open(c.state) && matches!(c.target, Target::HostsLine { .. });
        if contents.changes.iter().any(waits) {
            return;
        }
        // Left behind it would make a later edit look like damage, but the next request tries again.
        let _ = if start && (contents.lost.is_some() || contents.problem.is_some()) {
            hosts::set_aside(&self.files)
        } else {
            hosts::forget(&self.files)
        };
    }

    /// An error ends the connection: the other side broke the rules or is gone.
    pub fn handle(&mut self, request: Request, front: &impl Front) -> io::Result<()> {
        // It may have been cancelled while it waited.
        if !front.stopped() {
            match request {
                Request::Hello { .. } | Request::Cancel { .. } => {
                    return Err(refused("not a request"));
                }
                Request::Probe { probe } => front.reply(&Reply::Probe {
                    probe,
                    answer: run_probe(probe),
                }),
                Request::Targets { entry } => self.targets(&entry, front),
                Request::Apply { plan } => self.apply(&plan, front),
                Request::Checked { change, verdict } => {
                    match self.journal.checked(change, verdict) {
                        Ok(()) => Ok(()),
                        Err(error) => front.reply(&error.reply(0)),
                    }
                }
                Request::Settle { change, finish } => self.settle(change, finish, front),
                Request::Undo { session, keep } => self.undo(session, keep, front),
            }?;
            self.tidy(false);
        }
        front.reply(&Reply::Finished)
    }

    fn targets(&mut self, id: &EntryId, front: &impl Front) -> io::Result<()> {
        let refuse = |reason| front.reply(&Reply::Refused(Refusal { step: 0, reason }));
        let Some(entry) = catalogue::find(&id.0) else {
            return refuse(Reason::UnknownEntry);
        };
        if entry.scope != S::SCOPE {
            return refuse(Reason::WrongScope);
        }
        // Also when the new list fails: the old one is out of date.
        self.tokens.hand_out(entry, Vec::new());
        let list = match S::list(&entry.target, &self.files) {
            Ok(list) => list,
            Err(fault) => return refuse(Reason::Unreadable(fault)),
        };
        let (targets, present): (Vec<_>, Vec<_>) = list.into_iter().unzip();
        let offers = self
            .tokens
            .hand_out(entry, targets)
            .into_iter()
            .zip(present);
        let offers = offers.map(|((token, target), present)| Offer {
            token,
            target,
            present,
        });
        target_pages(offers.collect())
            .iter()
            .try_for_each(|page| front.reply(page))
    }

    fn apply(&mut self, plan: &Plan, front: &impl Front) -> io::Result<()> {
        // No question for a change that cannot be recorded.
        if let Some(problem) = self.journal.contents().problem {
            return front.reply(&Error::Journal(problem).reply(0));
        }
        if S::is_busy() {
            return front.reply(&still_running(0));
        }
        let mut pc = Pc::<S>::look(&self.files);
        let changes = match policy::check(plan, S::SCOPE, &self.tokens, &mut pc) {
            Ok(changes) => changes,
            Err(refusal) => return front.reply(&Reply::Refused(refusal)),
        };
        let list: Vec<String> = changes
            .iter()
            .map(|change| text::apply(front.language(), change))
            .collect();
        let Some(agreed) = front.agreed(&list)? else {
            return declined(front);
        };
        let session = self.journal.next_session();
        let of = u32::try_from(changes.len()).unwrap_or(u32::MAX);
        for (step, change) in (0..).zip(&changes) {
            if front.stopped() {
                break;
            }
            if S::is_busy() {
                return front.reply(&still_running(step));
            }
            front.reply(&Reply::Progress { step, of })?;
            let mut pc = Pc::<S>::change(&agreed, &self.files);
            let applied = self.journal.apply(session, &self.user, change, &mut pc);
            self.tidy(false);
            match applied {
                Ok(outcome) => {
                    front.reply(&told(session, &outcome))?;
                    // The next step may rest on this one.
                    if !matches!(outcome.state, State::Applied | State::NeedsRestart) {
                        break;
                    }
                }
                Err(error) => return front.reply(&failed(error, step)),
            }
        }
        Ok(())
    }

    fn settle(&mut self, change: ChangeId, finish: bool, front: &impl Front) -> io::Result<()> {
        let mut changes = self.journal.contents().changes.iter();
        let Some(record) = changes
            .find(|c| c.change == change && is_open(c.state))
            .cloned()
        else {
            return front.reply(&Error::NotWaiting.reply(0));
        };
        let damaged = match &record.target {
            Target::HostsLine { .. } => hosts::cut(&self.files),
            _ => Ok(None),
        };
        let settled = if finish {
            if S::is_busy() {
                return front.reply(&still_running(0));
            }
            // A file that cannot be read is told by the review.
            let damaged = damaged.ok().flatten();
            // No question when there is nothing to write.
            let undo = record.state == State::UndoPrepared;
            let mut pc = Pc::<S>::look(&self.files);
            if undo {
                pc = pc.for_undo();
            }
            let seen = match self.journal.review(change, &mut pc) {
                Ok(seen) => seen,
                Err(error) => return front.reply(&failed(error, 0)),
            };
            if seen.question.is_none() && damaged.is_none() {
                return front.reply(&told(record.session, &seen));
            }
            let whole = damaged
                .is_some()
                .then(|| text::whole_hosts(front.language()));
            let rest = text::finish(front.language(), &record);
            let list: Vec<String> = whole.into_iter().chain(rest).collect();
            let Some(agreed) = front.agreed(&list)? else {
                return declined(front);
            };
            if let Some(damaged) = damaged {
                match hosts::put_back(&agreed, &damaged, &self.files) {
                    Ok(true) => {}
                    Ok(false) => return front.reply(&Error::Refused(Reason::Changed).reply(0)),
                    Err(fault) => return front.reply(&open(change, fault)),
                }
            }
            let mut pc = Pc::<S>::change(&agreed, &self.files);
            if undo {
                pc = pc.for_undo();
            }
            self.journal.settle(change, true, &mut pc)
        } else {
            // Kept also when the file cannot be read now: nobody knows whether it is whole.
            if damaged != Ok(None)
                && let Err(error) = hosts::set_aside(&self.files)
            {
                return front.reply(&open(change, io_fault(&error)));
            }
            let mut pc = Pc::<S>::look(&self.files);
            self.journal.settle(change, false, &mut pc)
        };
        front.reply(&match settled {
            Ok(outcome) => told(record.session, &outcome),
            Err(error) => failed(error, 0),
        })
    }

    fn undo(
        &mut self,
        session: SessionId,
        keep: Vec<ChangeId>,
        front: &impl Front,
    ) -> io::Result<()> {
        let records: Vec<Record> = self.journal.to_undo(session, &keep).cloned().collect();
        let Some(first) = records.first() else {
            return Ok(());
        };
        if S::is_busy() {
            return front.reply(&still_running(0));
        }
        // No question for an undo that cannot even begin. A cut change is looked at by the journal.
        let change = first.change;
        let writable = match first.target {
            Target::HostsLine { .. } => hosts::is_writable(0),
            _ => Ok(true),
        };
        let present = match writable {
            Ok(true) => S::read_for_undo(&first.target, &self.files),
            Ok(false) => Err(Fault::AccessDenied),
            Err(fault) => Err(fault),
        };
        match present {
            Err(fault) => return front.reply(&undo_stopped(change, Stopped::Fault(fault))),
            Ok(present)
                if first.state != State::Prepared
                    && present != first.new
                    && present != first.old =>
            {
                return front.reply(&undo_stopped(change, Stopped::Present(present)));
            }
            Ok(_) => {}
        }
        let list: Vec<String> = records
            .iter()
            .map(|record| text::undo(front.language(), record))
            .collect();
        let Some(agreed) = front.agreed(&list)? else {
            return declined(front);
        };
        // One at a time, so that a cancel or the end of the app counts between two of them.
        let mut others = keep;
        others.extend(records.iter().map(|record| record.change));
        for record in &records {
            if front.stopped() {
                break;
            }
            let change = record.change;
            others.retain(|&other| other != change);
            let mut pc = Pc::<S>::change(&agreed, &self.files).for_undo();
            let undone = self.journal.undo(session, &others, &mut pc);
            self.tidy(false);
            others.push(change);
            if let Some((change, why)) = undone.stopped {
                return front.reply(&undo_stopped(change, why));
            }
            // One that turns out never to have happened needs no undo, and is told as such.
            let state = if undone.done.is_empty() {
                State::NotApplied
            } else {
                State::Undone
            };
            front.reply(&Reply::Result {
                session,
                change,
                state,
                fault: None,
            })?;
        }
        Ok(())
    }
}

fn run_probe(probe: ProtectedProbe) -> Answer<serde_json::Value> {
    let limits = probe::Limits {
        time: Duration::from_secs(10),
        items: 32,
    };
    let answer = match probe {
        ProtectedProbe::DriveHealth => serde_json::to_value(drives(limits)),
    };
    // The data inside becomes plain JSON, the status around it stays.
    answer
        .and_then(serde_json::from_value)
        .unwrap_or_else(|error| Answer::Failed(error.to_string()))
}

fn declined(front: &impl Front) -> io::Result<()> {
    if front.stopped() {
        return Ok(());
    }
    front.reply(&Reply::Declined)
}

fn told(session: SessionId, outcome: &Outcome) -> Reply {
    let (change, state) = (outcome.change, outcome.state);
    match (&outcome.question, outcome.fault) {
        (Some(present), _) => Reply::Question {
            change,
            present: present.clone(),
        },
        (None, Some(fault)) if is_open(state) => open(change, fault),
        (None, fault) => Reply::Result {
            session,
            change,
            state,
            fault,
        },
    }
}

fn is_open(state: State) -> bool {
    matches!(state, State::Prepared | State::UndoPrepared)
}

fn failed(error: Error, step: u32) -> Reply {
    match error {
        Error::Open { change, fault } => open(change, fault),
        other => other.reply(step),
    }
}

/// A hosts file with a part of a write in it is a question: the old one can be put back.
fn open(change: ChangeId, fault: Fault) -> Reply {
    if fault == hosts::DAMAGED {
        let present = Value::Extended;
        return Reply::Question { change, present };
    }
    Reply::Failed(Failure::Open { change, fault })
}

fn undo_stopped(change: ChangeId, why: Stopped) -> Reply {
    let why = match why {
        Stopped::Fault(hosts::DAMAGED) => return open(change, hosts::DAMAGED),
        Stopped::Present(present) => UndoStop::Present(present),
        Stopped::Fault(fault) => UndoStop::Fault(fault),
        Stopped::Store(_) => UndoStop::JournalWrite,
        Stopped::NotRecorded(state) => UndoStop::NotRecorded(state),
    };
    Reply::UndoStopped { change, why }
}

fn still_running(step: u32) -> Reply {
    let reason = Reason::StillRunning;
    Reply::Refused(Refusal { step, reason })
}

#[cfg(test)]
mod tests;
