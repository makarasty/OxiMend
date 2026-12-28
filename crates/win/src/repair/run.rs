//! The thread of the repair: looks, offers, changes, checks. It waits for the person and for the worker,
//! so nobody else has to.

use std::{
    cell::RefCell,
    fs, io, mem,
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
        self, Bytes, EntryId, Failure, Fault, InEffect, PROTOCOL, Plan, Precondition, Reason,
        Refusal, Reply, Request, Scope, Step, Target, UndoStop, Value, Verdict,
    },
    journal::{ChangeId, SessionId, State},
    machine::Machine,
    probe::network::parse_hosts,
    repair::{
        Cause, Certainty, Facts, Finding, Fix, Helped, Reach, diagnose, judge, judge_earlier, next,
        reach, remains,
    },
};
use windows_sys::Win32::Foundation::ERROR_CANCELLED;

use super::{
    End, Event, Message, Offer, Open, Planned, Say, Setup, Shared, Trouble, Wait,
    facts::{self, LIMITS},
};
use crate::{
    change::{Desk, Pc, Side, System, User, Window, alias, boot_now},
    probe::network,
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

/// Starts every read, sends each fact with this number and returns how many will come.
type Read = dyn Fn(Sender<Message>, u32) -> usize + Send;

/// All facts, and when the last of them came in.
struct Seen {
    facts: Facts,
    at: Instant,
}

/// A change whose probe has not run since.
#[derive(Clone)]
struct Waiting {
    scope: Scope,
    session: SessionId,
    change: ChangeId,
    /// What it was made for. Missing for one from an earlier run.
    finding: Option<Finding>,
    /// Looked at in this round.
    judged: bool,
    /// Sent to the journal. Nobody knows whether it got there.
    told: Option<Verdict>,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "four facts that do not depend on each other"
)]
pub struct Guide {
    setup: Setup,
    read: Box<Read>,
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
    waiting: Vec<Waiting>,
    /// Changes that were cut short and that nobody has settled yet.
    open: Vec<(Scope, ChangeId, Target, Open)>,
    /// The worker was asked to write, and nobody knows what became of it.
    in_doubt: bool,
    /// The entries that the note for the next start names.
    noted: Vec<EntryId>,
    /// The same for changes that this worker has made and that wait for their check or a restart.
    fresh: Vec<EntryId>,
    /// A change waits for a restart of Windows.
    restart: bool,
    /// What the person is asked for now is an undo. A no then leaves a change in effect.
    undoing: bool,
    /// See `Event::InEffect`.
    in_effect: Vec<(Scope, Vec<InEffect>)>,
    /// Sides whose list a cancel has kept from coming.
    unlisted: Vec<Scope>,
}

/// What one request has brought.
#[derive(Default)]
struct Heard {
    session: Option<SessionId>,
    /// Those that are in effect now.
    changes: Vec<ChangeId>,
    offers: Vec<contract::Offer>,
    /// The PC is not as it was when the facts were read.
    moved: bool,
    /// The journal knows of nothing to settle.
    settled: bool,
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
            read: Box::new(|messages, number| {
                facts::start(move |fact| {
                    let _ = messages.send(Message::Fact(number, fact));
                })
            }),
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
            noted: Vec::new(),
            fresh: Vec::new(),
            restart: false,
            undoing: false,
            in_effect: Vec::new(),
            unlisted: Vec::new(),
        }
    }

    pub fn run(mut self) {
        self.remember();
        let mut say = Say::Again;
        loop {
            let end = self.serve(say).unwrap_or(End::Cancelled);
            if self.closed {
                return;
            }
            self.shared.cancelled.store(false, Ordering::SeqCst);
            for scope in mem::take(&mut self.unlisted) {
                self.list(scope);
            }
            self.tell(Event::Ended(end));
            let Some(next) = self.rest() else {
                return;
            };
            say = next;
        }
    }

    /// What an earlier run has left word of.
    fn remember(&mut self) {
        let changes = match fs::read(self.list_file()) {
            Ok(json) => serde_json::from_slice(&json).ok(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => None,
        };
        // Only the worker can tell what an unreadable list has held.
        self.in_doubt = changes.is_none();
        self.told_in_effect(Scope::System, changes.unwrap_or_default());
        let told = match fs::read_to_string(self.note()) {
            Ok(note) => {
                let mut lines = note.lines();
                let boot = lines.next().unwrap_or_default().to_owned();
                self.noted = lines.map(|id| EntryId(id.into())).collect();
                Some(meaning(&boot, boot_now(), self.noted.clone()))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => Some(Trouble::MayBeUnfinished(Vec::new())),
        };
        let told = told.or_else(|| {
            self.in_doubt
                .then(|| Trouble::MayBeUnfinished(self.noted.clone()))
        });
        if let Some(trouble) = told {
            self.restart = trouble == Trouble::RestartFirst;
            self.in_doubt |= !self.restart;
            self.trouble(Scope::System, trouble);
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
        for one in &mut self.waiting {
            one.judged = false;
        }
        // A cancel may have come between a question and its answer. A worker that is gone asks anew.
        self.settle_open(Scope::User)?;
        if self.worker.is_some() {
            self.settle_open(Scope::System)?;
        }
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
        if self.restart {
            return Ok(End::Restart);
        }
        self.repair(wish)
    }

    fn repair(&mut self, mut wish: Option<Fix>) -> Wanted<End> {
        let mut seen = self.look()?;
        loop {
            self.still_wanted()?;
            while self.judge_earlier(&seen.facts)? {
                seen = self.look()?;
            }
            let (now, findings) = (reach(&seen.facts), diagnose(&seen.facts));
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
            let Some(entry) = fix.entry() else {
                return Ok(End::Explained);
            };
            self.tried.push(fix.clone());
            let (offer, behind) = match self.prepare(finding, fix, entry) {
                Ok(prepared) => prepared,
                Err(reason) => {
                    let moved = reason == Reason::Changed;
                    self.trouble(entry.scope, Trouble::Refused(reason));
                    if moved {
                        self.offer_again(fix);
                        seen = self.look()?;
                    }
                    continue;
                }
            };
            if !self.agreed(&offer)? {
                seen = self.look()?;
                continue;
            }
            // The person may have thought for long, and Windows' own prompt may have stood for long too.
            let look_first = !entry.can_be_undone();
            if !self.still_needed(&mut seen, now, finding, look_first)? {
                self.offer_again(fix);
                continue;
            }
            if !self.ready(entry.scope)? {
                seen = self.look()?;
                continue;
            }
            if self.restart {
                return Ok(End::Restart);
            }
            if !self.still_needed(&mut seen, now, finding, false)? {
                self.offer_again(fix);
                continue;
            }
            let heard = self.make(&offer, behind.as_ref())?;
            for one in &mut self.waiting {
                if one.scope == entry.scope && heard.changes.contains(&one.change) {
                    one.finding = Some(finding.clone());
                }
            }
            if self.restart {
                return Ok(End::Restart);
            }
            let Some(session) = heard.session.filter(|_| !heard.changes.is_empty()) else {
                if heard.moved {
                    self.offer_again(fix);
                }
                seen = self.look()?;
                continue;
            };
            seen = self.check(finding, entry)?;
            let helped = judge(finding, &seen.facts);
            let fix = fix.clone();
            self.tell(Event::Checked { fix, helped });
            let verdict = match helped {
                Helped::Back | Helped::Fixed => Verdict::Verified,
                Helped::NoHelp => Verdict::NotVerified,
                Helped::Unknown => return Ok(End::Unknown),
            };
            self.report(entry.scope, &heard.changes, verdict)?;
            if helped == Helped::NoHelp && entry.can_be_undone() {
                self.undo(entry.scope, session, Vec::new())?;
                seen = self.look()?;
            }
        }
    }

    /// Whether the change still makes sense. Facts that are older than a few seconds are read again.
    fn still_needed(
        &mut self,
        seen: &mut Seen,
        was: Reach,
        finding: &Finding,
        look_first: bool,
    ) -> Wanted<bool> {
        const FRESH: Duration = Duration::from_secs(5);
        if !look_first && seen.at.elapsed() < FRESH {
            return Ok(true);
        }
        *seen = self.look()?;
        Ok(remains(finding, was, &seen.facts))
    }

    /// The person has not decided about it as it is now.
    fn offer_again(&mut self, fix: &Fix) {
        self.tried.retain(|tried| tried != fix);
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
    fn look(&mut self) -> Wanted<Seen> {
        self.still_wanted()?;
        // The DNS servers set by hand are asked after their settings were read.
        let until = Instant::now() + LIMITS.time * 3;
        self.looks += 1;
        let number = self.looks;
        let mut left = (self.read)(self.messages.clone(), number);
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
        let at = Instant::now();
        Ok(Seen { facts, at })
    }

    /// Looks until the change has shown what it does. An adapter needs time to get an address.
    fn check(&mut self, finding: &Finding, entry: &Entry) -> Wanted<Seen> {
        const PAUSE: Duration = Duration::from_secs(1);
        let patience = Duration::from_secs(if entry.risk == Risk::Low { 5 } else { 40 });
        let until = Instant::now() + patience;
        loop {
            let seen = self.look()?;
            let another = diagnose(&seen.facts)
                .iter()
                .any(|one| one.certainty == Certainty::Sure && one.fix() != finding.fix());
            match judge(finding, &seen.facts) {
                Helped::Back => return Ok(seen),
                // The other one explains why there is still no internet.
                Helped::Fixed if another => return Ok(seen),
                _ if Instant::now() >= until => return Ok(seen),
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

    /// The offer with the present values and what is behind them, or why the change cannot be made.
    fn prepare(
        &mut self,
        finding: &Finding,
        fix: &Fix,
        entry: &'static Entry,
    ) -> Result<(Offer, Option<Value>), Reason> {
        let files = self.folder();
        let mut changes = Vec::new();
        for target in &fix.targets {
            match plan(entry, target, finding, &files) {
                Ok(planned) => changes.push(planned),
                // Such as an address family that is automatic already.
                Err(Reason::AlreadySet) => {}
                Err(reason) => return Err(reason),
            }
        }
        if changes.is_empty() {
            return Err(Reason::AlreadySet);
        }
        self.offers += 1;
        let offer = Offer {
            number: self.offers,
            finding: finding.clone(),
            entry,
            changes,
        };
        let behind = self.behind(&offer);
        // Last, so that everything read above belongs to the setting that the finding names.
        if !is_named(&finding.cause) {
            return Err(Reason::Changed);
        }
        Ok((offer, behind))
    }

    fn agreed(&mut self, offer: &Offer) -> Wanted<bool> {
        self.tell(Event::Offer(offer.clone()));
        self.answered(offer.number)
    }

    fn answered(&mut self, number: u32) -> Wanted<bool> {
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
        if self.ready_to_undo(scope)? {
            self.converse(scope, Request::Undo { session, keep })?;
        }
        Ok(())
    }

    fn ready_to_undo(&mut self, scope: Scope) -> Wanted<bool> {
        self.undoing = true;
        let ready = self.ready(scope);
        self.undoing = false;
        ready
    }

    /// Whether changes can be made on this side now. When not, the window has heard why.
    fn ready(&mut self, scope: Scope) -> Wanted<bool> {
        match scope {
            Scope::User => {
                self.open_user()?;
                Ok(self.user.is_some())
            }
            Scope::System => self.call_worker(),
        }
    }

    /// Tells the journals what the present facts say about changes that nobody has checked. Those that did
    /// not help are not filed without a word. `true` after an undo: the facts are old then, also for the rest.
    fn judge_earlier(&mut self, facts: &Facts) -> Wanted<bool> {
        while let Some(first) = self.waiting.iter().find(|one| !one.judged).cloned() {
            let (scope, session) = (first.scope, first.session);
            let mut changes = Vec::new();
            for one in &mut self.waiting {
                if one.scope == scope && one.session == session {
                    one.judged = true;
                    changes.push(one.change);
                }
            }
            let known = self.listed(scope).find(|one| one.change == first.change);
            let made = first.finding.as_ref().and_then(Finding::fix);
            let entry = known
                .map(|one| one.entry.clone())
                .or_else(|| made.map(|fix| EntryId(fix.entry.into())));
            let helped = if let Some(finding) = &first.finding {
                judge(finding, facts)
            } else {
                judge_earlier(entry.as_ref().map(|entry| entry.0.as_str()), facts)
            };
            let verdict = match (first.told, helped) {
                (Some(told), _) => told,
                (None, Helped::Back | Helped::Fixed) => Verdict::Verified,
                (None, Helped::NoHelp) => Verdict::NotVerified,
                (None, Helped::Unknown) => continue,
            };
            if verdict == Verdict::Verified && first.told.is_none() {
                self.tell(Event::DidHelp { entry, helped });
            }
            let undo =
                verdict == Verdict::NotVerified && self.undo_wanted(scope, session, &changes)?;
            self.report(scope, &changes, verdict)?;
            if undo {
                if self.ready_to_undo(scope)? {
                    // The person may have thought for long, and the worker may be another one.
                    self.list(scope);
                    self.still_wanted()?;
                    // They were asked about these changes only. The others were checked before.
                    let others = self.listed(scope).filter(|one| one.session == session);
                    let keep = others
                        .map(|one| one.change)
                        .filter(|change| !changes.contains(change))
                        .collect();
                    self.converse(scope, Request::Undo { session, keep })?;
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// What the last list of this side holds.
    fn listed(&self, scope: Scope) -> impl Iterator<Item = &InEffect> {
        let sides = self
            .in_effect
            .iter()
            .filter(move |(side, _)| *side == scope);
        sides.flat_map(|(_, list)| list)
    }

    fn undo_wanted(
        &mut self,
        scope: Scope,
        session: SessionId,
        changes: &[ChangeId],
    ) -> Wanted<bool> {
        let possible = self.listed(scope).any(|one| changes.contains(&one.change));
        self.offers += u32::from(possible);
        let number = self.offers;
        self.tell(Event::DidNotHelp {
            scope,
            session,
            changes: changes.to_vec(),
            undo: possible.then_some(number),
        });
        if !possible {
            return Ok(false);
        }
        self.answered(number)
    }

    /// The verdict on the changes of one session. They stay together: all wait on when one does.
    fn report(&mut self, scope: Scope, changes: &[ChangeId], verdict: Verdict) -> Wanted<()> {
        let is_one = |one: &Waiting| one.scope == scope && changes.contains(&one.change);
        for &change in changes {
            let there = match scope {
                Scope::User => self.user.is_some(),
                // Not worth another prompt. The worker asks again when it is there.
                Scope::System => self.worker.is_some(),
            };
            if !there {
                return Ok(());
            }
            for one in self.waiting.iter_mut().filter(|one| is_one(one)) {
                one.told = Some(verdict);
            }
            self.converse(scope, Request::Checked { change, verdict })?;
        }
        // A cancelled request ends like one that was done. The same verdict twice does no harm.
        let heard = !self.shared.is_cancelled();
        if heard && !self.restart && (scope == Scope::User || self.worker.is_some()) {
            self.waiting.retain(|one| !is_one(one));
            self.forget();
            self.keep_note();
        }
        Ok(())
    }

    /// One request and everything that follows from its answers, questions to the person included.
    fn converse(&mut self, scope: Scope, request: Request) -> Wanted<Heard> {
        let writes = matches!(
            request,
            Request::Apply { .. } | Request::Undo { .. } | Request::Settle { .. }
        );
        let undo = matches!(request, Request::Undo { .. });
        let system = scope == Scope::System;
        // Before a new worker answers the knock, it has looked at all that was cut short.
        let doubt = self.in_doubt && request != KNOCK;
        if system && writes {
            self.name(&request);
            self.in_doubt = true;
            self.keep_note();
            self.tell(Event::Waiting(Wait::Worker));
        }
        let (replies, there) = match scope {
            Scope::User => self.ask_user(request),
            Scope::System => self.ask_worker(&request),
        };
        if system && there {
            self.in_doubt = doubt;
        } else if system && self.in_doubt {
            self.doubt();
        }
        self.undoing = undo;
        let heard = self.take_in(scope, replies);
        self.undoing = false;
        if system && !there {
            self.trouble(scope, Trouble::WorkerLost);
        }
        if writes && there {
            self.list(scope);
        }
        heard
    }

    /// Nobody knows what became of the last request, so its names stay until a new worker has looked.
    fn doubt(&mut self) {
        self.in_doubt = true;
        self.noted.append(&mut self.fresh);
    }

    /// Drops the names of what is known by now. A change that went well says nothing about an earlier one in
    /// doubt.
    fn forget(&mut self) {
        if !self.system_waits() {
            self.fresh.clear();
        }
        if !self.needs_note() {
            self.noted.clear();
        }
    }

    /// Remembers for the note what this request of the worker is about.
    fn name(&mut self, request: &Request) {
        self.forget();
        let entries: Vec<EntryId> = match request {
            Request::Apply { plan } => plan.steps.iter().map(|step| step.entry.clone()).collect(),
            Request::Undo { session, keep } => self
                .listed(Scope::System)
                .filter(|one| one.session == *session && !keep.contains(&one.change))
                .map(|one| one.entry.clone())
                .collect(),
            // Named when it was made.
            _ => Vec::new(),
        };
        for entry in entries {
            if !self.noted.contains(&entry) && !self.fresh.contains(&entry) {
                self.fresh.push(entry);
            }
        }
    }

    /// Asks what is in effect now and tells the window.
    fn list(&mut self, scope: Scope) {
        let (replies, there) = match scope {
            Scope::User => self.ask_user(Request::Changes),
            Scope::System => self.ask_worker(&Request::Changes),
        };
        let mut lists = replies.into_iter();
        let list = lists.find_map(|reply| match reply {
            Reply::Changes { changes } => Some(changes),
            _ => None,
        });
        match list {
            Some(changes) => {
                if scope == Scope::System && self.keep_list(&changes).is_err() {
                    self.trouble(scope, Trouble::ListNotSaved);
                }
                self.told_in_effect(scope, changes);
            }
            // Cancelled. The changes are there all the same.
            None if there => self.unlisted.push(scope),
            None => {}
        }
    }

    fn told_in_effect(&mut self, scope: Scope, changes: Vec<InEffect>) {
        self.in_effect.retain(|(side, _)| *side != scope);
        self.in_effect.push((scope, changes.clone()));
        let changes = changes.into_iter().map(|one| InEffect {
            target: named(one.target),
            ..one
        });
        self.tell(Event::InEffect {
            scope,
            changes: changes.collect(),
        });
    }

    /// For the next start of the app, which cannot read the journal of the worker.
    fn keep_list(&self, changes: &[InEffect]) -> io::Result<()> {
        let file = self.list_file();
        if changes.is_empty() {
            return match fs::remove_file(file) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                done => done,
            };
        }
        fs::create_dir_all(self.folder())?;
        fs::write(file, serde_json::to_vec(changes)?)
    }

    fn list_file(&self) -> PathBuf {
        self.folder().join("system-changes")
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
                Reply::Question {
                    change,
                    target,
                    present,
                } => open.push((change, target, Open::Asks(present))),
                Reply::Failed(Failure::Open {
                    change,
                    target,
                    fault,
                }) => open.push((change, target, Open::Fault(fault))),
                other => self.read(scope, other, &mut heard),
            }
        }
        for (change, target, why) in &open {
            self.close(scope, *change);
            let one = (scope, *change, target.clone(), why.clone());
            self.open.push(one);
        }
        if scope == Scope::System {
            self.forget();
            self.keep_note();
        }
        for (change, target, why) in open {
            self.settle(scope, change, target, why)?;
            heard.moved = true;
        }
        Ok(heard)
    }

    /// Asks again about what nobody has settled.
    fn settle_open(&mut self, scope: Scope) -> Wanted<()> {
        for (side, change, target, why) in self.open.clone() {
            // One answer may have settled several.
            if side == scope && self.open.iter().any(|one| (one.0, one.1) == (side, change)) {
                self.settle(scope, change, target, why)?;
            }
        }
        Ok(())
    }

    fn settle(&mut self, scope: Scope, change: ChangeId, target: Target, why: Open) -> Wanted<()> {
        self.tell(Event::Unfinished {
            scope,
            change,
            target: named(target),
            why,
        });
        let finish = self.answer(|say| match say {
            Say::Settle { change: of, finish } if *of == change => Some(*finish),
            _ => None,
        })?;
        if self
            .converse(scope, Request::Settle { change, finish })?
            .settled
        {
            self.close(scope, change);
            self.keep_note();
        }
        Ok(())
    }

    fn close(&mut self, scope: Scope, change: ChangeId) {
        self.open.retain(|one| (one.0, one.1) != (scope, change));
    }

    fn read(&mut self, scope: Scope, reply: Reply, heard: &mut Heard) {
        let trouble = match reply {
            Reply::Result {
                session,
                change,
                state,
                fault,
            } => {
                self.became(scope, session, change, state, heard);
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
            Reply::Declined if self.undoing => Trouble::UndoDeclined,
            Reply::Declined => Trouble::Declined,
            Reply::RecordLost { line } => Trouble::RecordLost { line },
            Reply::UndoStopped { change, why } => {
                if matches!(why, UndoStop::JournalWrite | UndoStop::NotRecorded(_)) {
                    self.close_journal(scope);
                }
                // After a fault the journal may say that the undo has begun.
                if scope == Scope::System
                    && matches!(why, UndoStop::NotRecorded(_) | UndoStop::Fault(_))
                {
                    self.doubt();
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
                    if scope == Scope::System {
                        self.doubt();
                    }
                    self.restart |= state == State::NeedsRestart;
                    heard.moved = true;
                    Trouble::NotRecorded { change, state }
                }
                Failure::RestartFirst => {
                    self.restart = true;
                    self.keep_note();
                    Trouble::RestartFirst
                }
                // The answer to `KNOCK`, or about a change that is closed or undone.
                Failure::NotWaiting => return heard.settled = true,
                Failure::Open { .. } => return,
            },
            Reply::Hello { .. }
            | Reply::Busy
            | Reply::Probe { .. }
            | Reply::Question { .. }
            | Reply::Changes { .. }
            | Reply::Progress { .. }
            | Reply::Finished => return,
        };
        self.trouble(scope, trouble);
    }

    fn became(
        &mut self,
        scope: Scope,
        session: SessionId,
        change: ChangeId,
        state: State,
        heard: &mut Heard,
    ) {
        self.close(scope, change);
        self.waiting
            .retain(|one| (one.scope, one.change) != (scope, change));
        if matches!(state, State::Applied | State::NeedsRestart) {
            self.waiting.push(Waiting {
                scope,
                session,
                change,
                finding: None,
                judged: false,
                told: None,
            });
            heard.changes.push(change);
            self.restart |= state == State::NeedsRestart;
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
            Ok(Some(desk)) => {
                self.user = Some(desk);
                self.blocked.retain(|scope| *scope != Scope::User);
            }
            Ok(None) => {
                self.block(Scope::User);
                self.trouble(Scope::User, Trouble::Busy);
            }
            Err(_) if replies.is_empty() => {
                replies.push(Reply::Failed(Failure::JournalWrite));
            }
            Err(_) => {}
        }
        self.list(Scope::User);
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
            Ok(link) => {
                self.worker = Some(link);
                // It tells anew what is open.
                self.open.retain(|(scope, ..)| *scope != Scope::System);
            }
            Err(trouble) => {
                let trouble = match trouble {
                    Trouble::ElevationDeclined if self.undoing => Trouble::UndoDeclined,
                    Trouble::ElevationDeclined => trouble,
                    _ => {
                        self.block(Scope::System);
                        trouble
                    }
                };
                self.trouble(Scope::System, trouble);
                return Ok(false);
            }
        }
        self.converse(Scope::System, KNOCK)?;
        if self.worker.is_some() {
            self.list(Scope::System);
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

    /// A change of the system may be unfinished, or waits for a check or a restart.
    fn needs_note(&self) -> bool {
        self.in_doubt || self.system_waits()
    }

    fn system_waits(&self) -> bool {
        let is_system = |scope: &Scope| *scope == Scope::System;
        self.restart
            || self.open.iter().any(|(scope, ..)| is_system(scope))
            || self.waiting.iter().any(|one| is_system(&one.scope))
    }

    /// Leaves word for the next start: the name of this start of Windows if a change waits for its end, then
    /// the entries, each on a line. Without the file that start only learns of it later, from the worker.
    fn keep_note(&self) {
        let boot = if self.restart { boot_now() } else { Ok(None) };
        let mut note = boot.ok().flatten().unwrap_or_default();
        for entry in self.noted.iter().chain(&self.fresh) {
            note.push('\n');
            note.push_str(&entry.0);
        }
        let _ = if self.needs_note() {
            fs::create_dir_all(self.folder()).and_then(|()| fs::write(self.note(), note))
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

/// What the note of an earlier run says, when this start of Windows is called `now`. The name goes with a
/// restart and only the worker gives a new one, so right after the restart there is none.
fn meaning(boot: &str, now: Result<Option<String>, u32>, entries: Vec<EntryId>) -> Trouble {
    match now {
        _ if boot.is_empty() => Trouble::MayBeUnfinished(entries),
        Ok(Some(now)) if now == boot => Trouble::RestartFirst,
        Ok(_) => Trouble::RestartDone(entries),
        // Nobody knows whether it is still the same one.
        Err(_) => Trouble::MayBeUnfinished(entries),
    }
}

/// See `Event::InEffect`.
fn named(mut target: Target) -> Target {
    if let Target::Adapter { adapter } | Target::AdapterDns { adapter, .. } = &mut target
        && let Ok(name) = alias(adapter)
    {
        *adapter = name;
    }
    target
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

/// Whether Windows still has the setting that the finding names. Another program may have put its own in its
/// place since the look, and one that works.
fn is_named(cause: &Cause) -> bool {
    match cause {
        Cause::Proxy { server, .. } => {
            network::read_user_proxy().is_ok_and(|user| user.server.as_ref() == Some(server))
        }
        Cause::ProxyScript { address } => {
            network::read_user_proxy().is_ok_and(|user| user.script.as_ref() == Some(address))
        }
        Cause::ServiceProxy { server } => network::read_service_proxy()
            .data()
            .is_some_and(|services| services.server == *server),
        Cause::DnsServers { adapter, servers } => {
            network::dns_servers(adapter).as_ref() == Some(servers)
        }
        _ => true,
    }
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
mod tests;
