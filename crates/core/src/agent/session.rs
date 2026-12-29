//! One complaint from the first word to its end. It is written to a file after each step, so neither a dead
//! engine nor a dead app loses it.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    look::{Check, Guide, Looked, Notice, Remedy, Seen, is_read},
    offer::{
        CHANGE, CHECK, MOST_REASON, NOT_ENOUGH, NotEnough, Offer, STEPS, Said, Step, named_changes,
        proposed,
    },
    prompt::{Request, Told, ToldCheck, request},
    route::{Playbook, route},
    short,
};
use crate::guard::{self, Guard, HandOver, Refused};

/// Of the file. A file of another version is not read: a session lives for minutes.
const VERSION: u32 = 1;
const MOST_LIMITS: usize = 5;
const MOST_WORDS: usize = 1000;
const MOST_LIMIT: usize = 200;
const MOST_PASTED: usize = 1500;

/// Text of the person, or of the model about it. It goes to the engine and into the file of the session.
/// Whatever prints a session for a log prints only the length (SPEC "Privacy").
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Words(String);

impl Words {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Words({} characters)", self.0.chars().count())
    }
}

/// Why the engine gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum EngineFault {
    TooLittleMemory,
    /// It did not start, or was not ready in time.
    NotStarted,
    Died,
    /// No answer in time.
    Silent,
    /// Something answered that is not an answer of the chat endpoint.
    Garbled,
    /// An HTTP status, such as 400 for a text that does not fit.
    Refused(u16),
    /// It is busy with another question.
    Busy,
    /// The person or the app stopped it. The session waits as it is.
    Stopped,
}

impl EngineFault {
    /// Whether the same question may go better a second time.
    fn passes(self) -> bool {
        matches!(self, Self::Died | Self::Silent | Self::Garbled | Self::Busy)
    }
}

/// What to do now.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Look(Check),
    Ask(Request),
    Ended(Ended),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Nothing is known that a change belongs to, so none can be proposed.
    Probing,
    /// A check has given a reason for a change.
    Choosing,
    /// A check has to be made.
    Looking,
    Over,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ended {
    pub how: End,
    /// Failing hardware is told before anything else, whatever the end is.
    pub hardware: Vec<Notice>,
    /// The sentence of the model. Shown as text and never as a step.
    pub reason: Option<Words>,
    /// The person has to know that the model had no part in it.
    pub without_model: Option<EngineFault>,
    /// Every check that was made, with its status.
    pub tried: Vec<(Check, String)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum End {
    /// The remedy of the notice is a catalogue entry. A proposal and no plan: whoever carries it out reads
    /// the facts again first, since the person may have thought for an hour.
    Change(Notice),
    /// The notice is missing when the steps answer the complaint itself.
    Steps(Guide, Option<Notice>),
    HandOver(Why),
}

/// Why the person has to go on without the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    ComplaintUnclear,
    NothingFound,
    /// Not one check could be read, which says nothing about the PC.
    NothingRead,
    /// The words alone say too little for code, and there is no model.
    NoModel,
    TooManySteps,
    BadArgumentsTwice,
    SameErrorTwice,
    ThreeFailures,
}

impl From<HandOver> for Why {
    fn from(why: HandOver) -> Self {
        match why {
            HandOver::TooManySteps => Self::TooManySteps,
            HandOver::BadArgumentsTwice => Self::BadArgumentsTwice,
            HandOver::SameErrorTwice => Self::SameErrorTwice,
            HandOver::ThreeFailures => Self::ThreeFailures,
        }
    }
}

/// What the guard was told, so that it can be told again after a restart of the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum Guarded {
    /// The arguments may be anything the model wrote, the words of the person included.
    Call(String, Words),
    Worked(String),
    BadArguments(String),
    Failed(String, String),
    PcChanged,
    NewCycle,
}

impl Guarded {
    fn tell(&self, guard: &mut Guard) -> Result<(), Refused> {
        let (tool, ended) = match self {
            Self::Call(tool, what) => return guard.call(tool, &json!(what)),
            Self::PcChanged => {
                guard.pc_changed();
                return Ok(());
            }
            Self::NewCycle => {
                guard.new_cycle(CHECK);
                return Ok(());
            }
            Self::Worked(tool) => (tool, guard::Ended::Worked),
            Self::BadArguments(tool) => (tool, guard::Ended::BadArguments),
            Self::Failed(tool, error) => (tool, guard::Ended::Failed(error)),
        };
        guard.ended(tool, ended).map_err(Refused::HandOver)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    version: u32,
    complaint: Words,
    limits: Vec<Words>,
    pasted: Option<Words>,
    /// The checks of this one are made without the model.
    playbook: Option<Playbook>,
    /// The playbook of the best guess, for the time when there is no model.
    guess: Option<Playbook>,
    seen: Vec<Seen>,
    /// The check to make now, and whether the model has chosen it.
    due: Option<(Check, bool)>,
    declined: Vec<Remedy>,
    /// Changes that were made. The trouble stayed, so none of them is proposed again.
    applied: Vec<Remedy>,
    /// The last sentence of the model.
    reason: Option<Words>,
    /// Why its last answer was not taken.
    refused: Option<String>,
    engine_failures: u8,
    /// Set for good once the engine cannot help.
    no_engine: Option<EngineFault>,
    ended: Option<Ended>,
    guarded: Vec<Guarded>,
    #[serde(skip)]
    guard: Guard,
}

/// Steps and errors. Neither the words of the person nor the texts of the event log.
impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seen = self.seen.iter().map(|seen| (seen.check, &seen.status));
        f.debug_struct("Session")
            .field("phase", &self.phase())
            .field("seen", &seen.collect::<Vec<_>>())
            .field("steps", &self.guarded)
            .field("no_engine", &self.no_engine)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Starts with a playbook when the words are clear, else with the model.
    pub fn new(complaint: &str) -> Self {
        let mut session = Self::for_the_model(complaint);
        session.take_route();
        session.advance();
        session
    }

    /// Leaves every choice to the model. For measuring one (DECISIONS D12).
    pub fn for_the_model(complaint: &str) -> Self {
        Self {
            version: VERSION,
            complaint: Words(short(complaint, MOST_WORDS)),
            limits: Vec::new(),
            pasted: None,
            playbook: None,
            guess: None,
            seen: Vec::new(),
            due: None,
            declined: Vec::new(),
            applied: Vec::new(),
            reason: None,
            refused: None,
            engine_failures: 0,
            no_engine: None,
            ended: None,
            guarded: Vec::new(),
            guard: Guard::default(),
        }
    }

    /// For the file. It holds the words of the person, so it is deleted with the session.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// `None` for a file of another version, a damaged one, and one that names a change which the
    /// catalogue does not have.
    pub fn from_json(json: &[u8]) -> Option<Self> {
        let mut session: Self = serde_json::from_slice(json).ok()?;
        if session.version != VERSION || !session.is_in_catalogue() {
            return None;
        }
        for told in &session.guarded {
            // What it says was acted on when it was told the first time.
            let _ = told.tell(&mut session.guard);
        }
        Some(session)
    }

    fn is_in_catalogue(&self) -> bool {
        let fits = |notice: &Notice| {
            !matches!(notice.remedy, Remedy::Change { .. }) || proposed(notice).is_some()
        };
        let ended = self.ended.as_ref().is_none_or(|ended| {
            let how = match &ended.how {
                End::Change(notice) => proposed(notice).is_some(),
                End::Steps(_, notice) => notice.iter().all(fits),
                End::HandOver(_) => true,
            };
            how && ended.hardware.iter().all(fits)
        });
        ended && self.notices().all(fits)
    }

    pub fn next(&self) -> Next {
        match (&self.ended, self.due) {
            (Some(ended), _) => Next::Ended(ended.clone()),
            (None, Some((check, _))) => Next::Look(check),
            (None, None) => Next::Ask(self.request()),
        }
    }

    /// For the window, which asks whether to go on with a session that was left.
    pub fn complaint(&self) -> &Words {
        &self.complaint
    }

    /// What the checks have brought so far, in the order in which they were made.
    pub fn seen(&self) -> &[Seen] {
        &self.seen
    }

    pub fn phase(&self) -> Phase {
        if self.ended.is_some() {
            Phase::Over
        } else if self.due.is_some() {
            Phase::Looking
        } else if self.offer().changes.is_empty() {
            Phase::Probing
        } else {
            Phase::Choosing
        }
    }

    /// Depends on the checks made and what code has noticed in them, never on a text.
    pub fn offer(&self) -> Offer {
        let made: Vec<Check> = self.seen.iter().map(|seen| seen.check).collect();
        let mut changes = named_changes(self.notices());
        changes.retain(|(_, notice)| self.is_open(notice));
        Offer::new(&made, changes)
    }

    /// "Only the sound, leave the second disk." `false` when there are five already: the person has to
    /// hear that this one does not count.
    pub fn limit(&mut self, words: &str) -> bool {
        let room = self.limits.len() < MOST_LIMITS;
        if room {
            self.limits.push(Words(short(words, MOST_LIMIT)));
        }
        room
    }

    /// Something that is known already, such as the facts the window has read at its start.
    pub fn know(&mut self, looked: &Looked) {
        self.note(looked.read());
        if self.due == Some((looked.check(), false)) {
            self.due = None;
        }
        self.advance();
    }

    fn note(&mut self, new: Seen) {
        self.seen.retain(|seen| seen.check != new.check);
        self.seen.push(new);
    }

    /// The answer to `Next::Look`. `false` when that is not the check that was asked for.
    pub fn looked(&mut self, looked: &Looked) -> bool {
        let Some((check, chosen)) = self.due.filter(|(due, _)| *due == looked.check()) else {
            return false;
        };
        self.due = None;
        let seen = looked.read();
        let status = seen.status.clone();
        self.note(seen);
        if chosen {
            let told = if is_read(&status) {
                Guarded::Worked(CHECK.into())
            } else {
                Guarded::Failed(CHECK.into(), format!("{}: {status}", check.id()))
            };
            if let Err(Refused::HandOver(why)) = self.tell(told) {
                self.end(End::HandOver(why.into()));
            }
        }
        self.advance();
        true
    }

    /// The answer to `Next::Ask`.
    pub fn answered(&mut self, answer: Result<&str, EngineFault>) {
        if !matches!(self.phase(), Phase::Probing | Phase::Choosing) {
            return;
        }
        match answer {
            Err(EngineFault::Stopped) => {}
            Err(fault) => {
                self.engine_failures += 1;
                if self.engine_failures > 1 || !fault.passes() {
                    self.no_engine = Some(fault);
                }
            }
            Ok(text) => {
                self.engine_failures = 0;
                self.take(text);
            }
        }
        self.advance();
    }

    /// The person has told more.
    pub fn more(&mut self, words: &str) {
        let words = short(words, MOST_WORDS / 2);
        let before = short(self.complaint.as_str(), MOST_WORDS / 2);
        self.complaint = Words(format!("{before} {words}"));
        self.take_route();
        // With every check made, code would end as it did before and the model would never read the words.
        self.playbook = self
            .playbook
            .filter(|&playbook| self.open_check(playbook).is_some());
        self.again();
    }

    /// An answer that the person has copied from somewhere. The model reads it as data; code cannot, so its
    /// playbook ends here.
    pub fn paste(&mut self, text: &str) {
        self.pasted = Some(Words(short(text, MOST_PASTED)));
        self.playbook = None;
        self.again();
    }

    /// The person does not want the proposed change. It is not proposed again.
    pub fn declined(&mut self) {
        if let Some(End::Change(notice)) = self.ended.take().map(|ended| ended.how) {
            self.declined.push(notice.remedy);
        }
        self.again();
    }

    /// Something on the PC was changed and the trouble is still there. What was known is old now, and the
    /// check that had found the cause comes first. A proposed change counts as made.
    pub fn pc_changed(&mut self) {
        let _ = self.tell(Guarded::PcChanged);
        self.seen.clear();
        if let Some(End::Change(notice)) = self.ended.take().map(|ended| ended.how) {
            self.due = Some((notice.check, false));
            self.applied.push(notice.remedy);
        }
        self.again();
    }

    /// The person has spoken: a new cycle for the guard, and a new chance for the engine.
    fn again(&mut self) {
        let _ = self.tell(Guarded::NewCycle);
        self.ended = None;
        self.refused = None;
        self.engine_failures = 0;
        self.no_engine = None;
        self.advance();
    }

    fn take_route(&mut self) {
        let route = route(self.complaint.as_str());
        self.guess = route.map(|route| route.playbook);
        self.playbook = self.guess.filter(|_| route.is_some_and(|route| route.sure));
    }

    fn tell(&mut self, told: Guarded) -> Result<(), Refused> {
        let answer = told.tell(&mut self.guard);
        self.guarded.push(told);
        answer
    }

    fn notices(&self) -> impl Iterator<Item = &Notice> {
        self.seen.iter().flat_map(|seen| &seen.notices)
    }

    /// Whether its change was neither declined nor made already.
    fn is_open(&self, notice: &Notice) -> bool {
        let mut closed = self.declined.iter().chain(&self.applied);
        !closed.any(|remedy| remedy.is_same_change(&notice.remedy))
    }

    /// The changes in `list` by the names the offer has or had for them. One that no notice proposes any more
    /// is left out when its name means another adapter by now.
    fn names(&self, list: &[Remedy]) -> Vec<String> {
        let named = named_changes(self.notices());
        let name = |remedy: &Remedy| {
            let found = named
                .iter()
                .find(|(_, notice)| remedy.is_same_change(&notice.remedy));
            match (found, remedy) {
                (Some((name, _)), _) => Some(name.clone()),
                (None, Remedy::Change { entry, .. }) => {
                    let free = named.iter().all(|(name, _)| name != entry);
                    free.then(|| entry.clone())
                }
                _ => None,
            }
        };
        list.iter().filter_map(name).collect()
    }

    /// Checks an answer of the model and takes the step.
    fn take(&mut self, text: &str) {
        let said: Option<Said> = serde_json::from_str(text.trim()).ok();
        let known = |said: &&Said| [CHECK, CHANGE, STEPS, NOT_ENOUGH].contains(&said.tool.as_str());
        let tool = said.as_ref().filter(known).map_or("unknown", |s| &s.tool);
        let tool = tool.to_owned();
        let what = said.as_ref().map_or(text, |said| &said.what);
        let what = Words(short(what, MOST_LIMIT));
        match self.tell(Guarded::Call(tool.clone(), what)) {
            Ok(()) => {}
            Err(Refused::Repeat) => {
                self.refused = Some("the same as before, choose something else".into());
                return;
            }
            Err(Refused::HandOver(why)) => return self.end(End::HandOver(why.into())),
        }
        let step = said.as_ref().and_then(|said| self.offer().accept(said));
        let Some(step) = step else {
            self.refused = Some("not a tool and value of OFFER in one JSON object".into());
            if let Err(Refused::HandOver(why)) = self.tell(Guarded::BadArguments(tool)) {
                self.end(End::HandOver(why.into()));
            }
            return;
        };
        self.refused = None;
        self.reason = said.map(|said| Words(short(&said.reason, MOST_REASON)));
        let end = match step {
            // The guard hears how it went once the check is made.
            Step::Check(check) => {
                self.due = Some((check, true));
                return;
            }
            Step::Change(notice) => End::Change(notice),
            Step::Steps(guide) => {
                let notice = self
                    .notices()
                    .find(|notice| notice.remedy == Remedy::Steps(guide));
                End::Steps(guide, notice.cloned())
            }
            Step::NotEnough(NotEnough::ComplaintUnclear) => End::HandOver(Why::ComplaintUnclear),
            Step::NotEnough(NotEnough::NothingFound) => End::HandOver(self.nothing()),
        };
        let _ = self.tell(Guarded::Worked(tool));
        self.end(end);
    }

    /// Everything that needs neither the model nor the PC.
    fn advance(&mut self) {
        while self.ended.is_none() && self.due.is_none() {
            if let Some(playbook) = self.playbook {
                if let Some(check) = self.open_check(playbook) {
                    self.due = Some((check, false));
                } else if let Some(end) = self.by_code() {
                    self.reason = None;
                    self.end(end);
                } else {
                    // The model may see more in the facts.
                    self.playbook = None;
                }
            } else if self.no_engine.is_none() {
                return;
            } else if let Some(guess) = self.guess.filter(|&guess| self.open_check(guess).is_some())
            {
                self.playbook = Some(guess);
            } else {
                // The model gave it for a check, and not for this end.
                self.reason = None;
                let end = self.by_code();
                self.end(end.unwrap_or_else(|| End::HandOver(self.nothing())));
            }
        }
    }

    fn open_check(&self, playbook: Playbook) -> Option<Check> {
        let made = |check: Check| self.seen.iter().any(|seen| seen.check == check);
        let mut checks = playbook.checks().iter().copied();
        checks.find(|&check| !made(check))
    }

    /// Whether a check has to do with the complaint: its playbook has it, or the model has asked for it.
    /// The window also tells facts that nobody asked for, and full memory is no answer to "no internet".
    fn belongs(&self, check: Check) -> bool {
        let chosen = |told: &Guarded| matches!(told, Guarded::Call(tool, what) if tool == CHECK && what.as_str() == check.id());
        self.guess
            .is_none_or(|guess| guess.checks().contains(&check))
            || self.guarded.iter().any(chosen)
    }

    /// What code alone concludes: failing hardware, then a change that the guided repair would offer by
    /// itself, then steps. A setting that may be there on purpose is left to the model and the person.
    fn by_code(&self) -> Option<End> {
        let rank = |notice: &Notice| match &notice.remedy {
            Remedy::Steps(_) if notice.hardware && notice.sure => Some(0),
            Remedy::Change {
                ask_first: false, ..
            } => proposed(notice).map(|_| 1),
            Remedy::Steps(_) if notice.sure => Some(2),
            Remedy::Steps(_) => Some(3),
            _ => None,
        };
        let (_, notice) = self
            .notices()
            .filter(|notice| self.is_open(notice))
            .filter(|notice| (notice.hardware && notice.sure) || self.belongs(notice.check))
            .filter_map(|notice| Some((rank(notice)?, notice)))
            .min_by_key(|(rank, _)| *rank)?;
        Some(match notice.remedy {
            Remedy::Steps(guide) => End::Steps(guide, Some(notice.clone())),
            _ => End::Change(notice.clone()),
        })
    }

    fn nothing(&self) -> Why {
        if self.seen.is_empty() {
            Why::NoModel
        } else if self.seen.iter().any(|seen| is_read(&seen.status)) {
            Why::NothingFound
        } else {
            Why::NothingRead
        }
    }

    fn end(&mut self, how: End) {
        let hardware = self.notices().filter(|notice| notice.hardware).cloned();
        let tried = self.seen.iter();
        self.ended = Some(Ended {
            hardware: hardware.collect(),
            reason: self.reason.take(),
            without_model: self.no_engine,
            tried: tried.map(|s| (s.check, s.status.clone())).collect(),
            how,
        });
    }

    fn request(&self) -> Request {
        let told = Told {
            complaint: self.complaint.as_str(),
            constraints: self.limits.iter().map(Words::as_str).collect(),
            pasted: self.pasted.as_ref().map(Words::as_str),
            seen: self.seen.iter().map(ToldCheck::from).collect(),
            log: self.seen.iter().flat_map(|seen| &seen.log).collect(),
            declined: self.names(&self.declined),
            did_not_help: self.names(&self.applied),
            last_answer: self.refused.as_deref(),
        };
        request(told, &self.offer())
    }
}
