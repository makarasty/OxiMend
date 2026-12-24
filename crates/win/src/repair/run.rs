//! The thread of the repair: looks, offers, changes, checks. It waits for the person and for the worker,
//! so nobody else has to.

use std::{
    cell::RefCell,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, PoisonError,
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

use mend_core::{
    catalogue::{Entry, Risk},
    contract::{
        self, Bytes, EntryId, Failure, Fault, PROTOCOL, Plan, Precondition, Reason, Refusal, Reply,
        Request, Scope, Step, Target, UndoStop, Value, Verdict,
    },
    journal::{ChangeId, SessionId, State},
    machine::Machine,
    probe::network::parse_hosts,
    repair::{Cause, Certainty, Facts, Finding, Fix, Helped, Reach, diagnose, judge, next, reach},
};
use windows_sys::Win32::Foundation::ERROR_CANCELLED;

use super::{
    End, Event, Message, Offer, Open, Planned, Say, Setup, Shared, Trouble, Wait,
    facts::{self, LIMITS},
};
use crate::{
    change::{Desk, Pc, Side, System, User, Window},
    worker::{client::Link, host::Start, message, message::Welcome, pipe},
};

/// The person wants no more of this, or the window is gone.
pub struct Stopped;

type Wanted<T> = Result<T, Stopped>;

/// Changes nothing. Its answer says that the worker is there, behind what the worker has to tell.
const KNOCK: Request = Request::Checked {
    change: ChangeId(u64::MAX),
    verdict: Verdict::Verified,
};

pub struct Guide {
    setup: Setup,
    tell: Box<dyn Fn(Event) + Send>,
    messages: Sender<Message>,
    inbox: Receiver<Message>,
    shared: Arc<Shared>,
    closed: bool,
    user: Option<Desk<User>>,
    worker: Option<Link>,
    looks: u32,
    offers: u32,
    /// Offered before, whatever became of it.
    tried: Vec<Fix>,
    /// Whose journal takes no changes for now.
    blocked: Vec<Scope>,
    /// Changes whose probe has not run since.
    waiting: Vec<(Scope, ChangeId)>,
    /// Changes of the system that the worker could not close.
    open: Vec<ChangeId>,
    /// The worker was asked to write, and nobody knows what became of it.
    in_doubt: bool,
}

/// What one request has brought.
#[derive(Default)]
struct Heard {
    session: Option<SessionId>,
    /// Those that are in effect now.
    changes: Vec<ChangeId>,
    offers: Vec<contract::Offer>,
    restart: bool,
    /// The PC is not as it was when the facts were read.
    moved: bool,
}

impl Guide {
    pub fn new(
        setup: Setup,
        tell: Box<dyn Fn(Event) + Send>,
        messages: Sender<Message>,
        inbox: Receiver<Message>,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            setup,
            tell,
            messages,
            inbox,
            shared,
            closed: false,
            user: None,
            worker: None,
            looks: 0,
            offers: 0,
            tried: Vec::new(),
            blocked: Vec::new(),
            waiting: Vec::new(),
            open: Vec::new(),
            in_doubt: false,
        }
    }

    pub fn run(mut self) {
        if self.note().exists() {
            self.in_doubt = true;
            self.trouble(Scope::System, Trouble::MayBeUnfinished);
        }
        let mut say = Say::Again;
        loop {
            let end = self.serve(say).unwrap_or(End::Cancelled);
            if self.closed {
                return;
            }
            self.shared.cancelled.store(false, Ordering::SeqCst);
            self.tell(Event::Ended(end));
            let Some(next) = self.rest() else {
                return;
            };
            say = next;
        }
    }

    fn rest(&self) -> Option<Say> {
        loop {
            match self.inbox.recv() {
                Ok(Message::Say(
                    say @ (Say::Pick(_) | Say::Undo { .. } | Say::Look | Say::Again),
                )) => return Some(say),
                // There is nothing to cancel.
                Ok(Message::Wake) => self.shared.cancelled.store(false, Ordering::SeqCst),
                Ok(Message::Say(_) | Message::Fact(..)) => {}
                Ok(Message::Close) | Err(_) => return None,
            }
        }
    }

    fn serve(&mut self, say: Say) -> Wanted<End> {
        let mut wish = None;
        match say {
            Say::Again => {
                self.tried.clear();
                self.blocked.clear();
                self.open_user()?;
            }
            Say::Pick(fix) => wish = Some(fix),
            Say::Undo {
                scope,
                session,
                keep,
            } => self.undo(scope, session, keep)?,
            Say::Look => {
                self.call_worker()?;
            }
            Say::Answer { .. } | Say::Settle { .. } => {}
        }
        self.repair(wish)
    }

    fn repair(&mut self, mut wish: Option<Fix>) -> Wanted<End> {
        let mut facts = self.look()?;
        loop {
            self.still_wanted()?;
            self.judge_earlier(&facts)?;
            let (now, findings) = (reach(&facts), diagnose(&facts));
            let chosen = match wish.take() {
                Some(fix) => findings.iter().find(|one| one.fix() == Some(&fix)),
                None => next(now, &findings, &self.not_now(&findings)),
            };
            let Some((finding, fix)) = chosen.and_then(|one| Some((one, one.fix()?))) else {
                return Ok(match now {
                    Reach::Works => End::Works,
                    Reach::Broken => End::Explained,
                    Reach::Unknown => End::Unknown,
                });
            };
            self.tried.push(fix.clone());
            let Some(offer) = self.prepare(finding) else {
                continue;
            };
            let behind = self.behind(&offer);
            if !self.agreed(&offer)? {
                continue;
            }
            let heard = self.make(&offer, behind.as_ref())?;
            if heard.restart {
                return Ok(End::Restart);
            }
            let scope = offer.entry.scope;
            let Some(session) = heard.session.filter(|_| !heard.changes.is_empty()) else {
                if heard.moved {
                    // Offered again, as it is now.
                    self.tried.retain(|tried| tried != fix);
                }
                // A result without a change in effect: somebody else's value is there.
                let unclear = heard.session.is_some();
                if heard.moved || unclear || (scope == Scope::System && self.in_doubt) {
                    facts = self.look()?;
                }
                continue;
            };
            facts = self.check(finding, offer.entry)?;
            let helped = judge(finding, &facts);
            let fix = fix.clone();
            self.tell(Event::Checked { fix, helped });
            let verdict = match helped {
                Helped::Back | Helped::Fixed => Verdict::Verified,
                Helped::NoHelp => Verdict::NotVerified,
                Helped::Unknown => return Ok(End::Unknown),
            };
            for change in heard.changes {
                self.report(scope, change, verdict)?;
            }
            if helped == Helped::NoHelp && offer.entry.can_be_undone() {
                self.undo(scope, session, Vec::new())?;
                facts = self.look()?;
            }
        }
    }

    /// What is not offered by itself: what was offered before, and what no journal would take.
    fn not_now(&self, findings: &[Finding]) -> Vec<Fix> {
        let blocked = findings.iter().filter_map(Finding::fix).filter(|fix| {
            fix.entry()
                .is_none_or(|entry| self.blocked.contains(&entry.scope))
        });
        self.tried.iter().chain(blocked).cloned().collect()
    }

    /// Reads all facts anew. The person may stop it at any moment; the reads then end unheard.
    fn look(&mut self) -> Wanted<Facts> {
        self.still_wanted()?;
        // The DNS servers set by hand are asked after their settings were read.
        let until = Instant::now() + LIMITS.time * 3;
        self.looks += 1;
        let (number, messages) = (self.looks, self.messages.clone());
        let mut left = facts::start(move |fact| {
            let _ = messages.send(Message::Fact(number, fact));
        });
        let mut facts = Facts::unread();
        while left > 0 {
            match self.hear(until)? {
                Some(Message::Fact(look, fact)) if look == number => {
                    self.tell(Event::Fact(fact.clone()));
                    facts.take(fact);
                    left -= 1;
                }
                Some(_) => {}
                // What is missing stays unread.
                None => break,
            }
        }
        self.tell(Event::Found {
            reach: reach(&facts),
            findings: diagnose(&facts),
        });
        Ok(facts)
    }

    /// Looks until the change has shown what it does. An adapter needs time to get an address.
    fn check(&mut self, finding: &Finding, entry: &Entry) -> Wanted<Facts> {
        const PAUSE: Duration = Duration::from_secs(1);
        let patience = Duration::from_secs(if entry.risk == Risk::Low { 5 } else { 40 });
        let until = Instant::now() + patience;
        loop {
            let facts = self.look()?;
            let another = diagnose(&facts)
                .iter()
                .any(|one| one.certainty == Certainty::Sure && one.fix() != finding.fix());
            match judge(finding, &facts) {
                Helped::Back => return Ok(facts),
                // The other one explains why there is still no internet.
                Helped::Fixed if another => return Ok(facts),
                _ if Instant::now() >= until => return Ok(facts),
                _ => {}
            }
            let pause = Instant::now() + PAUSE;
            while self.hear(pause)?.is_some() {}
        }
    }

    /// The next message, or none when the time is up.
    fn hear(&mut self, until: Instant) -> Wanted<Option<Message>> {
        self.still_wanted()?;
        let left = until.saturating_duration_since(Instant::now());
        match self.inbox.recv_timeout(left) {
            Ok(message) => self.unless_stop(message).map(Some),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Stopped),
        }
    }

    fn still_wanted(&self) -> Wanted<()> {
        if self.shared.is_cancelled() {
            return Err(Stopped);
        }
        Ok(())
    }

    fn unless_stop(&mut self, message: Message) -> Wanted<Message> {
        match message {
            Message::Wake => Err(Stopped),
            Message::Close => {
                self.closed = true;
                Err(Stopped)
            }
            other => Ok(other),
        }
    }

    /// Waits for the answer that `pick` takes, however long the person thinks.
    fn answer<T>(&mut self, pick: impl Fn(&Say) -> Option<T>) -> Wanted<T> {
        loop {
            self.still_wanted()?;
            let message = self.inbox.recv().map_err(|_| Stopped)?;
            if let Message::Say(say) = self.unless_stop(message)?
                && let Some(answer) = pick(&say)
            {
                return Ok(answer);
            }
        }
    }

    /// The offer with the present values, or none when the change cannot be made.
    fn prepare(&mut self, finding: &Finding) -> Option<Offer> {
        let fix = finding.fix()?;
        let entry = fix.entry()?;
        let files = self.folder();
        let mut changes = Vec::new();
        for target in &fix.targets {
            match plan(entry, target, finding, &files) {
                Ok(planned) => changes.push(planned),
                // Such as an address family that is automatic already.
                Err(Reason::AlreadySet) => {}
                Err(reason) => {
                    self.trouble(entry.scope, Trouble::Refused(reason));
                    return None;
                }
            }
        }
        if changes.is_empty() {
            self.trouble(entry.scope, Trouble::Refused(Reason::AlreadySet));
            return None;
        }
        self.offers += 1;
        Some(Offer {
            number: self.offers,
            finding: finding.clone(),
            entry,
            changes,
        })
    }

    fn agreed(&mut self, offer: &Offer) -> Wanted<bool> {
        let number = offer.number;
        self.tell(Event::Offer(offer.clone()));
        self.answer(|say| match say {
            Say::Answer { offer, yes } if *offer == number => Some(*yes),
            _ => None,
        })
    }

    /// The server behind the switch of the user's proxy. The person has agreed to switch off this one.
    fn behind(&self, offer: &Offer) -> Option<Value> {
        let Target::RegistryValue { hive, key, .. } = &offer.changes.first()?.target else {
            return None;
        };
        let server = Target::RegistryValue {
            hive: *hive,
            key: key.clone(),
            name: "ProxyServer".into(),
        };
        User::read(&server, &self.folder()).ok()
    }

    fn make(&mut self, offer: &Offer, behind: Option<&Value>) -> Wanted<Heard> {
        let scope = offer.entry.scope;
        if scope == Scope::System && !self.call_worker()? {
            return Ok(Heard::default());
        }
        let steps = match self.steps(offer)? {
            Ok(steps) => steps,
            Err(reason) => {
                let moved = reason == Reason::Changed;
                self.trouble(scope, Trouble::Refused(reason));
                return Ok(Heard {
                    moved,
                    ..Heard::default()
                });
            }
        };
        let files = self.folder();
        let as_offered = offer.changes.iter().all(|change| {
            scope == Scope::System || User::read(&change.target, &files).ok() == change.old
        });
        if !as_offered || self.behind(offer).as_ref() != behind {
            self.trouble(scope, Trouble::Refused(Reason::Changed));
            return Ok(Heard {
                moved: true,
                ..Heard::default()
            });
        }
        let plan = Plan { steps };
        self.converse(scope, Request::Apply { plan })
    }

    /// The plan. For things that exist only on this PC the worker hands out tokens.
    fn steps(&mut self, offer: &Offer) -> Wanted<Result<Vec<Step>, Reason>> {
        let entry = EntryId(offer.entry.id.into());
        let fixed = offer.entry.target.fixed().is_some();
        let listed = if fixed {
            Vec::new()
        } else {
            let entry = entry.clone();
            let request = Request::Targets { entry };
            self.converse(Scope::System, request)?.offers
        };
        let step = |change: &Planned| {
            let (token, present) = if fixed {
                (None, change.old.as_ref().unwrap_or(&Value::Unknown))
            } else {
                let found = listed.iter().find(|one| one.target == change.target);
                let found = found.ok_or(Reason::StaleToken)?;
                if change.old.as_ref().is_some_and(|old| *old != found.present) {
                    return Err(Reason::Changed);
                }
                (Some(found.token), &found.present)
            };
            Ok(Step {
                entry: entry.clone(),
                token,
                value: offer.entry.new_value(present)?,
            })
        };
        Ok(offer.changes.iter().map(step).collect())
    }

    fn undo(&mut self, scope: Scope, session: SessionId, keep: Vec<ChangeId>) -> Wanted<()> {
        let ready = match scope {
            Scope::User => {
                self.open_user()?;
                self.user.is_some()
            }
            Scope::System => self.call_worker()?,
        };
        if ready {
            self.converse(scope, Request::Undo { session, keep })?;
        }
        Ok(())
    }

    /// Tells the journals what the present facts say about changes that nobody has checked.
    fn judge_earlier(&mut self, facts: &Facts) -> Wanted<()> {
        let verdict = match reach(facts) {
            Reach::Works => Verdict::Verified,
            Reach::Broken => Verdict::NotVerified,
            Reach::Unknown => return Ok(()),
        };
        for (scope, change) in self.waiting.clone() {
            self.report(scope, change, verdict)?;
        }
        Ok(())
    }

    fn report(&mut self, scope: Scope, change: ChangeId, verdict: Verdict) -> Wanted<()> {
        let there = match scope {
            Scope::User => self.user.is_some(),
            // Not worth another prompt. The worker asks again when it is there.
            Scope::System => self.worker.is_some(),
        };
        if there {
            let heard = self.converse(scope, Request::Checked { change, verdict })?;
            if !heard.restart && (scope == Scope::User || self.worker.is_some()) {
                self.waiting.retain(|one| *one != (scope, change));
                self.keep_note();
            }
        }
        Ok(())
    }

    /// One request and everything that follows from its answers, questions to the person included.
    fn converse(&mut self, scope: Scope, request: Request) -> Wanted<Heard> {
        let writes = matches!(
            request,
            Request::Apply { .. } | Request::Undo { .. } | Request::Settle { .. }
        );
        let system = scope == Scope::System;
        if system && writes {
            self.in_doubt = true;
            self.keep_note();
            self.tell(Event::Waiting(Wait::Worker));
        }
        let (replies, there) = match scope {
            Scope::User => self.ask_user(request),
            Scope::System => self.ask_worker(&request),
        };
        if system && writes && there {
            self.in_doubt = false;
        }
        let heard = self.take_in(scope, replies);
        if system && !there {
            self.trouble(scope, Trouble::WorkerLost);
        }
        heard
    }

    fn ask_user(&mut self, request: Request) -> (Vec<Reply>, bool) {
        let Some(mut desk) = self.user.take() else {
            return (Vec::new(), false);
        };
        let replies = RefCell::new(Vec::new());
        let done = desk.handle(
            request,
            &Window {
                language: self.setup.language,
                // The person has said yes to exactly this, or has asked for the undo. See `make`.
                consent: &|_, _, _| Ok(true),
                reply: &|reply| {
                    match reply {
                        Reply::Progress { step, of } => self.progress(*step, *of),
                        Reply::Finished => {}
                        other => replies.borrow_mut().push(other.clone()),
                    }
                    Ok(())
                },
                stop: &|| self.shared.is_cancelled(),
            },
        );
        self.user = done.is_ok().then_some(desk);
        (replies.into_inner(), self.user.is_some())
    }

    /// `false` when the worker is gone. What it had said before counts.
    fn ask_worker(&mut self, request: &Request) -> (Vec<Reply>, bool) {
        const LIMIT: Duration = Duration::from_secs(10);
        let mut replies = Vec::new();
        let Some(mut link) = self.worker.take() else {
            return (replies, false);
        };
        let shared = Arc::clone(&self.shared);
        let at_work = |now| {
            *shared
                .at_work
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = now;
        };
        let mut talk = || -> io::Result<()> {
            let number = link.send(request, LIMIT)?;
            at_work(Some((link.canceller(), number)));
            shared.pass_on();
            loop {
                // The person may think about the question of the worker as long as they like. A worker
                // that ends breaks the pipe.
                match link.receive(Duration::MAX)? {
                    Reply::Finished => return Ok(()),
                    Reply::Progress { step, of } => self.progress(step, of),
                    other => replies.push(other),
                }
            }
        };
        let there = talk().is_ok();
        at_work(None);
        self.worker = there.then_some(link);
        (replies, there)
    }

    /// Reads replies, tells the window, and lets the person settle what was cut short.
    fn take_in(&mut self, scope: Scope, replies: Vec<Reply>) -> Wanted<Heard> {
        let mut heard = Heard::default();
        let mut open = Vec::new();
        for reply in replies {
            match reply {
                Reply::Question { change, present } => open.push((change, Open::Asks(present))),
                Reply::Failed(Failure::Open { change, fault }) => {
                    open.push((change, Open::Fault(fault)));
                }
                other => self.read(scope, other, &mut heard),
            }
        }
        if scope == Scope::System {
            for (change, _) in &open {
                if !self.open.contains(change) {
                    self.open.push(*change);
                }
            }
            self.keep_note();
        }
        for (change, why) in open {
            self.tell(Event::Unfinished { scope, change, why });
            let finish = self.answer(|say| match say {
                Say::Settle { change: of, finish } if *of == change => Some(*finish),
                _ => None,
            })?;
            self.converse(scope, Request::Settle { change, finish })?;
            heard.moved = true;
        }
        Ok(heard)
    }

    fn read(&mut self, scope: Scope, reply: Reply, heard: &mut Heard) {
        let trouble = match reply {
            Reply::Result {
                session,
                change,
                state,
                fault,
            } => {
                self.became(scope, change, state, heard);
                heard.session = Some(session);
                return self.tell(Event::Change {
                    scope,
                    session,
                    change,
                    state,
                    fault,
                });
            }
            Reply::Targets { offers, .. } => return heard.offers.extend(offers),
            Reply::Refused(Refusal { reason, .. }) => {
                heard.moved |= reason == Reason::Changed;
                if reason == Reason::StillRunning {
                    self.block(scope);
                }
                Trouble::Refused(reason)
            }
            Reply::Declined => Trouble::Declined,
            Reply::RecordLost { line } => Trouble::RecordLost { line },
            Reply::UndoStopped { change, why } => {
                if matches!(why, UndoStop::JournalWrite | UndoStop::NotRecorded(_)) {
                    self.close_journal(scope);
                }
                Trouble::UndoStopped { change, why }
            }
            Reply::Failed(failure) => match failure {
                Failure::JournalDamaged { line } => {
                    self.block(scope);
                    Trouble::JournalDamaged { line }
                }
                Failure::JournalNewer { line } => {
                    self.block(scope);
                    Trouble::JournalNewer { line }
                }
                Failure::JournalWrite => {
                    self.close_journal(scope);
                    Trouble::JournalWrite
                }
                Failure::NotRecorded { change, state } => {
                    self.close_journal(scope);
                    self.in_doubt |= scope == Scope::System;
                    heard.moved = true;
                    Trouble::NotRecorded { change, state }
                }
                Failure::RestartFirst => {
                    heard.restart = true;
                    Trouble::RestartFirst
                }
                // The answer to `KNOCK`, or to a verdict for a change that somebody has undone.
                Failure::NotWaiting | Failure::Open { .. } => return,
            },
            Reply::Hello { .. }
            | Reply::Busy
            | Reply::Probe { .. }
            | Reply::Question { .. }
            | Reply::Progress { .. }
            | Reply::Finished => return,
        };
        self.trouble(scope, trouble);
    }

    fn became(&mut self, scope: Scope, change: ChangeId, state: State, heard: &mut Heard) {
        if scope == Scope::System {
            self.open.retain(|open| *open != change);
        }
        self.waiting.retain(|one| *one != (scope, change));
        if matches!(state, State::Applied | State::NeedsRestart) {
            self.waiting.push((scope, change));
            heard.changes.push(change);
            heard.restart |= state == State::NeedsRestart;
        }
    }

    fn block(&mut self, scope: Scope) {
        if !self.blocked.contains(&scope) {
            self.blocked.push(scope);
        }
    }

    /// A journal that failed to write takes nothing more until it is opened again.
    fn close_journal(&mut self, scope: Scope) {
        self.block(scope);
        match scope {
            Scope::User => self.user = None,
            Scope::System => self.worker = None,
        }
    }

    /// The journal of the user's own settings. What it tells about earlier changes is settled first.
    fn open_user(&mut self) -> Wanted<()> {
        if self.user.is_some() {
            return Ok(());
        }
        let replies = RefCell::new(Vec::new());
        let front = Window {
            language: self.setup.language,
            consent: &|_, _, _| Ok(false),
            reply: &|reply| {
                replies.borrow_mut().push(reply.clone());
                Ok(())
            },
            stop: &|| false,
        };
        let desk = Desk::for_user(&self.setup.base, &front);
        let mut replies = replies.into_inner();
        match desk {
            Ok(Some(desk)) => self.user = Some(desk),
            Ok(None) => {
                self.block(Scope::User);
                self.trouble(Scope::User, Trouble::Busy);
            }
            Err(_) if replies.is_empty() => {
                replies.push(Reply::Failed(Failure::JournalWrite));
            }
            Err(_) => {}
        }
        self.take_in(Scope::User, replies)?;
        Ok(())
    }

    /// Makes sure that the worker is there, and settles what it tells about earlier changes. `false`
    /// when there is none; the window knows why.
    fn call_worker(&mut self) -> Wanted<bool> {
        // It leaves when it had nothing to do for some minutes.
        if self.worker.is_some() && self.ask_worker(&KNOCK).1 {
            return Ok(true);
        }
        self.still_wanted()?;
        self.tell(Event::Waiting(Wait::Elevation));
        match self.hire() {
            Ok(link) => self.worker = Some(link),
            Err(trouble) => {
                if trouble != Trouble::ElevationDeclined {
                    self.block(Scope::System);
                }
                self.trouble(Scope::System, trouble);
                return Ok(false);
            }
        }
        self.converse(Scope::System, KNOCK)?;
        if self.worker.is_some() {
            self.in_doubt = false;
            self.keep_note();
        }
        Ok(self.worker.is_some())
    }

    fn hire(&self) -> Result<Link, Trouble> {
        const LIMIT: Duration = Duration::from_secs(30);
        let failed = |error: io::Error| match error.raw_os_error() {
            Some(code) if code.cast_unsigned() == ERROR_CANCELLED => Trouble::ElevationDeclined,
            code => Trouble::NoWorker(code),
        };
        let start = Start::new().map_err(failed)?;
        let process = (self.setup.launch)(&start).map_err(failed)?;
        let stop = Arc::new(pipe::Event::new().map_err(failed)?);
        let mut link = Link::open(&start, &process, LIMIT, stop).map_err(failed)?;
        let welcome = link.hello(self.setup.language, LIMIT).map_err(failed)?;
        Err(match welcome {
            Welcome::Contract(Reply::Hello { protocol: PROTOCOL }) => return Ok(link),
            Welcome::Contract(Reply::Hello { .. }) => Trouble::OtherVersion,
            Welcome::Contract(Reply::Busy) => Trouble::Busy,
            Welcome::Contract(Reply::Failed(_)) => Trouble::JournalWrite,
            Welcome::Contract(_) => Trouble::NoWorker(None),
            Welcome::Trouble(message::Trouble::FolderHeld {}) => Trouble::FolderHeld,
        })
    }

    fn folder(&self) -> PathBuf {
        self.setup.base.join("OxiMend")
    }

    fn note(&self) -> PathBuf {
        self.folder().join("system-open")
    }

    /// Leaves word for the next start while a change of the system may be unfinished. Without the file
    /// that start only learns of it later, from the worker.
    fn keep_note(&self) {
        let needed = self.in_doubt
            || !self.open.is_empty()
            || self
                .waiting
                .iter()
                .any(|(scope, _)| *scope == Scope::System);
        let _ = if needed {
            fs::create_dir_all(self.folder()).and_then(|()| File::create(self.note()).map(drop))
        } else {
            fs::remove_file(self.note())
        };
    }

    fn progress(&self, step: u32, of: u32) {
        self.tell(Event::Progress { step, of });
    }

    fn trouble(&self, scope: Scope, trouble: Trouble) {
        self.tell(Event::Trouble { scope, trouble });
    }

    fn tell(&self, event: Event) {
        (self.tell)(event);
    }
}

/// What the change does to one target, read by the app itself.
fn plan(
    entry: &Entry,
    target: &Target,
    finding: &Finding,
    files: &Path,
) -> Result<Planned, Reason> {
    let old = match entry.scope {
        Scope::User => present::<User>(entry, target, files)?,
        Scope::System => present::<System>(entry, target, files)?,
    };
    if let Some(Value::Line(Bytes(line))) = &old
        && !is_line_of(finding, target, line)
    {
        return Err(Reason::Changed);
    }
    let new = old.as_ref().map(|old| entry.new_value(old)).transpose()?;
    Ok(Planned {
        target: target.clone(),
        old,
        new,
    })
}

/// None when only an administrator may read it.
fn present<S: Side>(entry: &Entry, target: &Target, files: &Path) -> Result<Option<Value>, Reason> {
    let mut pc = Pc::<S>::look(files);
    for &condition in entry.preconditions {
        // The app may never write to the hosts file. The worker knows whether somebody may.
        if condition != Precondition::HostsIsWritable && pc.holds(condition, target) == Ok(false) {
            return Err(Reason::NotMet(condition));
        }
    }
    match pc.read(target) {
        Ok(value) => Ok(Some(value)),
        Err(Fault::AccessDenied) if S::SCOPE == Scope::System => Ok(None),
        Err(fault) => Err(Reason::Unreadable(fault)),
    }
}

/// Whether the hosts file still has at this place what the finding speaks of.
fn is_line_of(finding: &Finding, target: &Target, text: &[u8]) -> bool {
    let (Cause::HostsLines { lines, .. }, Target::HostsLine { line }) = (&finding.cause, target)
    else {
        return false;
    };
    let now = parse_hosts(text, false, 1);
    let now = now.data().and_then(|hosts| hosts.entries.first());
    lines.iter().any(|then| {
        then.line == *line
            && now.is_some_and(|now| now.address == then.address && now.names == then.names)
    })
}

#[cfg(test)]
mod tests {
    use std::{env, process, sync::mpsc::channel};

    use mend_core::contract::Language;

    use super::*;

    /// A guide without a window, a worker or a journal, in a folder of its own.
    fn guide(name: &str) -> (Guide, Receiver<Event>, Sender<Message>) {
        let (tell, events) = channel();
        let (messages, inbox) = channel();
        let setup = Setup {
            base: env::temp_dir().join(format!("oximend-{name}-{}", process::id())),
            language: Language::En,
            launch: Box::new(|_| Err(io::ErrorKind::NotFound.into())),
        };
        let tell = Box::new(move |event| drop(tell.send(event)));
        let shared = Arc::new(Shared::default());
        let guide = Guide::new(setup, tell, messages.clone(), inbox, shared);
        (guide, events, messages)
    }

    /// What the window is told about each reply that is not a plain success, and whether the journal
    /// behind it takes more changes in this run.
    #[test]
    fn every_reply_reaches_the_window() {
        let refused = |reason| Reply::Refused(Refusal { step: 0, reason });
        let unmet = Reason::NotMet(Precondition::HostsIsWritable);
        let change = ChangeId(3);
        let state = State::Applied;
        let stopped = |why| Reply::UndoStopped { change, why };
        let cases = [
            (
                refused(Reason::StillRunning),
                Trouble::Refused(Reason::StillRunning),
                true,
            ),
            (refused(unmet.clone()), Trouble::Refused(unmet), false),
            (
                refused(Reason::Changed),
                Trouble::Refused(Reason::Changed),
                false,
            ),
            (Reply::Declined, Trouble::Declined, false),
            (
                Reply::RecordLost { line: 4 },
                Trouble::RecordLost { line: 4 },
                false,
            ),
            (
                Reply::Failed(Failure::NotRecorded { change, state }),
                Trouble::NotRecorded { change, state },
                true,
            ),
            (
                Reply::Failed(Failure::JournalWrite),
                Trouble::JournalWrite,
                true,
            ),
            (
                Reply::Failed(Failure::JournalDamaged { line: 1 }),
                Trouble::JournalDamaged { line: 1 },
                true,
            ),
            (
                Reply::Failed(Failure::JournalNewer { line: 1 }),
                Trouble::JournalNewer { line: 1 },
                true,
            ),
            (
                Reply::Failed(Failure::RestartFirst),
                Trouble::RestartFirst,
                false,
            ),
            (
                stopped(UndoStop::Present(Value::Absent)),
                Trouble::UndoStopped {
                    change,
                    why: UndoStop::Present(Value::Absent),
                },
                false,
            ),
            (
                stopped(UndoStop::NotRecorded(State::Undone)),
                Trouble::UndoStopped {
                    change,
                    why: UndoStop::NotRecorded(State::Undone),
                },
                true,
            ),
        ];
        for (reply, expected, blocked) in cases {
            let (mut guide, events, _messages) = guide("replies");
            let what = format!("{reply:?}");
            assert!(guide.take_in(Scope::System, vec![reply]).is_ok());
            let told = events.try_recv();
            assert!(
                matches!(&told, Ok(Event::Trouble { trouble, .. }) if *trouble == expected),
                "{what}: {told:?}"
            );
            assert_eq!(guide.blocked.contains(&Scope::System), blocked, "{what}");
            // A change that no journal knows of has to be looked at by the next start.
            let unknown = matches!(expected, Trouble::NotRecorded { .. });
            assert_eq!(guide.note().exists(), unknown, "{what}");
            let _ = fs::remove_dir_all(&guide.setup.base);
        }
    }

    /// A hosts file of which only a part was written waits for the person, and so does the note.
    #[test]
    fn a_cut_hosts_file_waits_for_the_person() {
        let (mut guide, events, messages) = guide("cut");
        let change = ChangeId(7);
        let say = |say| messages.send(Message::Say(say)).unwrap();
        // About another change, so it is no answer.
        say(Say::Settle {
            change: ChangeId(6),
            finish: true,
        });
        messages.send(Message::Wake).unwrap();
        let present = Value::Extended;
        let asked = guide.take_in(Scope::System, vec![Reply::Question { change, present }]);
        assert!(asked.is_err(), "the person has gone away");
        assert!(guide.note().exists());
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Unfinished {
                change: ChangeId(7),
                why: Open::Asks(Value::Extended),
                ..
            })
        ));
        let _ = fs::remove_dir_all(&guide.setup.base);
    }
}
