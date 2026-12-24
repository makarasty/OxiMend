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
        EntryId, Failure, Fault, InEffect, Language, Offer, Plan, ProtectedProbe, Reason, Refusal,
        Reply, Request, Target, UndoStop, Value, target_pages,
    },
    journal::{ChangeId, Error, Journal, Outcome, Record, SessionId, State, Stopped},
    policy::{self, Tokens},
    probe::{self, Answer},
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION, Storage::FileSystem::FILE_SHARE_READ,
};

use super::{JournalFile, Pc, Side, System, User, hosts, text, tool::WaitAtEnd};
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
        // Half of the random number is enough to tell one run from another.
        let run = u64::try_from(random()? >> 64).map_err(io::Error::other)?;
        let desk = Self {
            journal,
            tokens: Tokens::new(run),
            user,
            files,
            _wait: WaitAtEnd,
            side: PhantomData,
        };
        let contents = desk.journal.contents();
        if let Some(line) = contents.lost {
            front.reply(&Reply::RecordLost { line })?;
        }
        let session = |change| {
            let mut changes = contents.changes.iter();
            changes
                .find(|c| c.change == change)
                .map_or(SessionId(change.0), |c| c.session)
        };
        for outcome in &found {
            front.reply(&desk.told(session(outcome.change), outcome))?;
        }
        for waiting in desk.journal.waiting_for_check() {
            if !found.iter().any(|outcome| outcome.change == waiting.change) {
                // After the restart only the check is missing.
                let state = if desk.journal.waits_for_restart(waiting) {
                    State::NeedsRestart
                } else {
                    State::Applied
                };
                front.reply(&Reply::Result {
                    session: waiting.session,
                    change: waiting.change,
                    state,
                    fault: None,
                })?;
            }
        }
        desk.tidy();
        Ok(desk)
    }

    /// This change of the hosts file, if the journal still waits for its end.
    fn open_in_hosts(&self, change: ChangeId) -> Option<&Record> {
        self.journal.contents().changes.iter().find(|c| {
            c.change == change && is_open(c.state) && matches!(c.target, Target::HostsLine { .. })
        })
    }

    /// Ends the time of the copy of the hosts file once its own change is no longer open. A file that is
    /// not whole then has lost a record, or the user has left it like that, and the copy may be all that
    /// is left: it stays under another name. This is decided anew each time, so what fails now is done
    /// at the next request or the next start.
    fn tidy(&self) {
        let Some(owner) = hosts::owner(&self.files) else {
            return;
        };
        if self.open_in_hosts(owner).is_some() {
            return;
        }
        let _ = match hosts::cut(&self.files) {
            Ok(None) => hosts::forget(&self.files),
            Ok(Some(_)) => hosts::set_aside(&self.files),
            // Nobody knows yet whether it is whole.
            Err(_) => Ok(()),
        };
    }

    /// The open change whose write to the hosts file was cut.
    fn cut_change(&self) -> Option<&Record> {
        let cut = hosts::cut(&self.files).ok().flatten()?;
        self.open_in_hosts(cut.change)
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
                Request::Changes => self.changes(front),
            }?;
            self.tidy();
        }
        front.reply(&Reply::Finished)
    }

    /// A value that somebody has changed since is not ours any more. One that cannot be read may be.
    fn changes(&self, front: &impl Front) -> io::Result<()> {
        // Far below what fits into a message.
        const MOST: usize = 1000;
        let still_there = |record: &&Record| {
            let present = S::read_for_undo(&record.target, &self.files, record.change);
            present.map_or(true, |present| present == record.new)
        };
        let changes = self.journal.in_effect().filter(still_there).take(MOST);
        let changes = changes.map(|record| InEffect {
            session: record.session,
            change: record.change,
            entry: record.entry.clone(),
            target: record.target.clone(),
        });
        front.reply(&Reply::Changes {
            changes: changes.collect(),
        })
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
            // A session is named after its first change, so this is also the number of the next change.
            let next = ChangeId(self.journal.next_session().0);
            let mut pc = Pc::<S>::change(&agreed, &self.files, next);
            let applied = self.journal.apply(session, &self.user, change, &mut pc);
            self.tidy();
            match applied {
                Ok(outcome) => {
                    front.reply(&self.told(session, &outcome))?;
                    // The next step may rest on this one, and with a fault it is not known to be done.
                    let done = matches!(outcome.state, State::Applied | State::NeedsRestart);
                    if !done || outcome.fault.is_some() {
                        break;
                    }
                }
                Err(error) => return front.reply(&self.failed(error, step)),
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
        let cut = match &record.target {
            Target::HostsLine { .. } => hosts::cut(&self.files).ok().flatten(),
            _ => None,
        };
        // Nothing can be said about a line before the file is whole again.
        if let Some(cut) = &cut
            && cut.change != change
            && let Some(owner) = self.open_in_hosts(cut.change)
        {
            return front.reply(&ask_about_cut(owner));
        }
        let cut = cut.filter(|cut| cut.change == change);
        let settled = if finish {
            if S::is_busy() {
                return front.reply(&still_running(0));
            }
            // No question when there is nothing to write.
            let undo = record.state == State::UndoPrepared;
            let mut pc = Pc::<S>::look(&self.files);
            if undo {
                pc = pc.for_undo(change);
            }
            let seen = match self.journal.review(change, &mut pc) {
                Ok(seen) => seen,
                Err(error) => return front.reply(&self.failed(error, 0)),
            };
            if seen.question.is_none() && cut.is_none() {
                return front.reply(&self.told(record.session, &seen));
            }
            let whole = cut.is_some().then(|| text::whole_hosts(front.language()));
            let rest = text::finish(front.language(), &record);
            let list: Vec<String> = whole.into_iter().chain(rest).collect();
            let Some(agreed) = front.agreed(&list)? else {
                return declined(front);
            };
            if let Some(cut) = cut {
                match hosts::put_back(&agreed, &cut, &self.files) {
                    Ok(true) => {}
                    Ok(false) => return front.reply(&Error::Refused(Reason::Changed).reply(0)),
                    Err(fault) => {
                        return front.reply(&self.open_with(change, record.target, fault));
                    }
                }
            }
            let mut pc = Pc::<S>::change(&agreed, &self.files, change);
            if undo {
                pc = pc.for_undo(change);
            }
            self.journal.settle(change, true, &mut pc)
        } else {
            let mut pc = Pc::<S>::look(&self.files);
            self.journal.settle(change, false, &mut pc)
        };
        front.reply(&match settled {
            Ok(outcome) => self.told(record.session, &outcome),
            Err(error) => self.failed(error, 0),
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
            Ok(true) => S::read_for_undo(&first.target, &self.files, change),
            Ok(false) => Err(Fault::AccessDenied),
            Err(fault) => Err(fault),
        };
        match present {
            Err(fault) => return front.reply(&self.undo_stopped(change, Stopped::Fault(fault))),
            Ok(present)
                if first.state != State::Prepared
                    && present != first.new
                    && present != first.old =>
            {
                return front.reply(&self.undo_stopped(change, Stopped::Present(present)));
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
            let mut pc = Pc::<S>::change(&agreed, &self.files, change).for_undo(change);
            let undone = self.journal.undo(session, &others, &mut pc);
            self.tidy();
            others.push(change);
            if let Some((change, why)) = undone.stopped {
                return front.reply(&self.undo_stopped(change, why));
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

impl<S: Side> Desk<S> {
    fn told(&self, session: SessionId, outcome: &Outcome) -> Reply {
        let (change, target, state) = (outcome.change, &outcome.target, outcome.state);
        match (&outcome.question, outcome.fault) {
            (Some(present), _) => Reply::Question {
                change,
                target: target.clone(),
                present: present.clone(),
            },
            (None, Some(fault)) if is_open(state) => {
                // Another open change of the file waits too, and is told as what it is.
                if fault == hosts::DAMAGED
                    && let Some(owner) = self.cut_change()
                    && owner.change == change
                {
                    return ask_about_cut(owner);
                }
                Reply::Failed(Failure::Open {
                    change,
                    target: target.clone(),
                    fault,
                })
            }
            (None, fault) => Reply::Result {
                session,
                change,
                state,
                fault,
            },
        }
    }

    fn failed(&self, error: Error, step: u32) -> Reply {
        match error {
            Error::Open {
                change,
                target,
                fault,
            } => self.open_with(change, target, fault),
            other => other.reply(step),
        }
    }

    /// When a cut write is in the way, the question is about the change that made it.
    fn open_with(&self, change: ChangeId, target: Target, fault: Fault) -> Reply {
        match self.cut_change() {
            Some(owner) if fault == hosts::DAMAGED => ask_about_cut(owner),
            _ => Reply::Failed(Failure::Open {
                change,
                target,
                fault,
            }),
        }
    }

    fn undo_stopped(&self, change: ChangeId, why: Stopped) -> Reply {
        let why = match why {
            Stopped::Fault(fault) => {
                if fault == hosts::DAMAGED
                    && let Some(owner) = self.cut_change()
                {
                    return ask_about_cut(owner);
                }
                UndoStop::Fault(fault)
            }
            Stopped::Present(present) => UndoStop::Present(present),
            Stopped::Store(_) => UndoStop::JournalWrite,
            Stopped::NotRecorded(state) => UndoStop::NotRecorded(state),
        };
        Reply::UndoStopped { change, why }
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

fn is_open(state: State) -> bool {
    matches!(state, State::Prepared | State::UndoPrepared)
}

/// The old file can be put back, and only the user can say whether it should be.
fn ask_about_cut(cut: &Record) -> Reply {
    Reply::Question {
        change: cut.change,
        target: cut.target.clone(),
        present: Value::Extended,
    }
}

fn still_running(step: u32) -> Reply {
    let reason = Reason::StillRunning;
    Reply::Refused(Refusal { step, reason })
}

#[cfg(test)]
mod tests;
