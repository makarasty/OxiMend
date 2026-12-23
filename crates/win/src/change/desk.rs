//! Answers the requests of the contract: in the worker for the system, in the app for the user's own
//! settings.

use std::{
    fs::{self, OpenOptions},
    io,
    marker::PhantomData,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

use mend_core::{
    catalogue,
    contract::{
        EntryId, Failure, Fault, Language, Offer, Plan, ProtectedProbe, Reason, Refusal, Reply,
        Request, UndoStop, target_pages,
    },
    journal::{ChangeId, Error, Journal, Outcome, Record, SessionId, State, Stopped},
    policy::{self, Tokens},
    probe::{self, Answer},
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION, Storage::FileSystem::FILE_SHARE_READ,
};

use super::{JournalFile, Pc, Side, System, User, text};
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
        let mut desk =
            Desk::<System>::open(session.folder.journal()?, start.user.clone(), session)?;
        Ok(move |request, session: &Session<'_>| desk.handle(request, session))
    })
}

pub struct Desk<S> {
    journal: Journal<JournalFile>,
    tokens: Tokens,
    user: String,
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
        Self::open(file, current_user()?, front).map(Some)
    }
}

impl<S: Side> Desk<S> {
    /// Opens the journal, finds out what became of changes that were cut short, and tells: a lost
    /// record first, then each such change, then those that still wait for their probe.
    fn open(file: JournalFile, user: String, front: &impl Front) -> io::Result<Self> {
        let opened = (|| {
            let boot = S::boot().map_err(|fault| io::Error::other(format!("{fault:?}")))?;
            let mut journal = Journal::open(file, S::SCOPE, boot)?;
            let found = journal.recover(&mut Pc::<S>::look())?;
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
                })?;
            }
        }
        // Half of the random number is enough to tell one run from another.
        let run = u64::try_from(random()? >> 64).map_err(io::Error::other)?;
        let tokens = Tokens::new(run);
        Ok(Self {
            journal,
            tokens,
            user,
            side: PhantomData,
        })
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
        let list = match S::list(&entry.target) {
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
        let changes = match policy::check(plan, S::SCOPE, &self.tokens, &mut Pc::<S>::look()) {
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
            front.reply(&Reply::Progress { step, of })?;
            let mut pc = Pc::<S>::change(&agreed);
            match self.journal.apply(session, &self.user, change, &mut pc) {
                Ok(outcome) => {
                    front.reply(&told(session, &outcome))?;
                    // The next step may rest on this one.
                    if !matches!(outcome.state, State::Applied | State::NeedsRestart) {
                        break;
                    }
                }
                Err(error) => return front.reply(&error.reply(step)),
            }
        }
        Ok(())
    }

    fn settle(&mut self, change: ChangeId, finish: bool, front: &impl Front) -> io::Result<()> {
        let mut open = self.journal.contents().changes.iter().filter(|c| {
            c.change == change && matches!(c.state, State::Prepared | State::UndoPrepared)
        });
        let record = open.next().cloned();
        let settled = match &record {
            Some(record) if finish => {
                let what = text::finish(front.language(), record);
                let Some(agreed) = front.agreed(&[what])? else {
                    return declined(front);
                };
                let mut pc = Pc::<S>::change(&agreed);
                self.journal.settle(change, true, &mut pc)
            }
            _ => self.journal.settle(change, false, &mut Pc::<S>::look()),
        };
        let session = record.map_or(SessionId(change.0), |record| record.session);
        front.reply(&match settled {
            Ok(outcome) => told(session, &outcome),
            Err(error) => error.reply(0),
        })
    }

    fn undo(
        &mut self,
        session: SessionId,
        keep: Vec<ChangeId>,
        front: &impl Front,
    ) -> io::Result<()> {
        let records: Vec<Record> = self.journal.to_undo(session, &keep).cloned().collect();
        if records.is_empty() {
            return Ok(());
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
            let mut pc = Pc::<S>::change(&agreed);
            let undone = self.journal.undo(session, &others, &mut pc);
            others.push(change);
            if let Some((change, why)) = undone.stopped {
                let why = match why {
                    Stopped::Present(present) => UndoStop::Present(present),
                    Stopped::Fault(fault) => UndoStop::Fault(fault),
                    Stopped::Store(_) => UndoStop::JournalWrite,
                };
                return front.reply(&Reply::UndoStopped { change, why });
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
        _ => Reply::Result {
            session,
            change,
            state,
        },
    }
}

fn is_open(state: State) -> bool {
    matches!(state, State::Prepared | State::UndoPrepared)
}

fn open(change: ChangeId, fault: Fault) -> Reply {
    Reply::Failed(Failure::Open { change, fault })
}
