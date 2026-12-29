//! What the window shows: from the events of the repair and the clicks of the person to texts and marks. It
//! knows neither threads nor Windows, so the tests can bring it into any state.

mod question;

use std::{collections::VecDeque, mem};

use mend_core::{
    catalogue::{Risk, TargetRule},
    contract::{EntryId, InEffect, Scope, Target, Value},
    journal::{ChangeId, SessionId, State},
    probe::{
        Answer,
        network::{AdapterKind, Address, AddressKind, Gateway, Https, Link, Lookup, SITES},
        passport::{Disk, Gpu, Memory, PowerPlan},
    },
    repair::{Cause, Certainty, Fact, Finding, Helped, Reach},
};
use mend_win::repair::{End, Event, Offer, Open, Planned, Say, Trouble, Wait};

use question::Talk;

use crate::{
    ui::{self, Mark, Mood},
    words::{SERVICES, Words, about, card_model, clean, plain},
};

/// One answer about the computer itself.
pub enum Computer {
    Memory(Answer<Memory>),
    Disks(Answer<Vec<Disk>>),
    Cores(Answer<u32>),
    Gpus(Answer<Vec<Gpu>>),
    Power(Answer<PowerPlan>),
}

/// Everything on the screen.
#[derive(Clone, Default, PartialEq)]
pub struct View {
    pub facts: [ui::Fact; 5],
    pub stops: [ui::Stop; 4],
    pub status: ui::Status,
    pub sheet: Option<Sheet>,
    pub changed: bool,
    pub question: ui::Question,
    /// In the field.
    pub typed: slint::SharedString,
    pub talk: ui::Talk,
    /// The quiet row above a conversation.
    pub top: [ui::Short; 6],
    pub lines: Vec<ui::Line>,
    pub answer: ui::Answer,
    pub steps: Vec<slint::SharedString>,
    /// In the field of the conversation.
    pub more: slint::SharedString,
    /// The line about the model.
    pub model: slint::SharedString,
}

#[derive(Clone, Default, PartialEq)]
pub struct Sheet {
    pub about: bool,
    pub tag: String,
    pub undo: bool,
    pub title: String,
    pub lead: String,
    pub swaps: Vec<ui::Swap>,
    pub notes: Vec<ui::Note>,
    pub items: Vec<ui::Item>,
    pub caution: String,
    pub quiet: bool,
    pub yes: String,
    pub no: String,
}

/// What the run is at.
enum Now {
    Looking,
    /// The person has said something, and the run has not told yet what comes of it.
    Working,
    Waiting(Wait),
    Progress(u32, u32),
    Told(State),
    Offer(Box<Offer>),
    Unfinished(ChangeId, Target, Open),
    NoHelp {
        offer: u32,
        /// Each side numbers its changes from 0, so a number alone may mean a change of the other one.
        scope: Scope,
        changes: Vec<ChangeId>,
    },
    Ended(End),
}

impl Now {
    fn asks(&self) -> bool {
        matches!(
            self,
            Self::Offer(_) | Self::Unfinished(..) | Self::NoHelp { .. }
        )
    }
}

/// Something to read before the page goes on. It stays until the person has seen it.
struct Notice {
    title: String,
    text: String,
    help: Option<Help>,
}

enum Help {
    Look,
    /// The same after a restart that a change of these entries has waited for.
    Check(Vec<EntryId>),
    /// The undo stopped at this change. The rest of its session can go on without it.
    Skip(Scope, ChangeId),
}

#[derive(Clone, Copy, PartialEq)]
enum Opened {
    /// The offer or the question.
    Decision,
    Findings,
    Changes,
    About,
    Model,
}

/// What a button of the page does.
enum Act {
    Open(Opened),
    Say(Say),
    Seen,
    /// These two are about a question that was left.
    GoOn,
    PutAway,
}

/// What the person has agreed to last, so that a trouble can say what it is about.
#[derive(Default)]
struct Deed {
    changes: Vec<InEffect>,
    /// The change being made.
    step: Option<usize>,
    /// How many of them were made, from the first on.
    made: usize,
    /// It finishes an earlier change.
    settles: bool,
}

/// The answers that the marks on the way are made of. `None` until they come.
#[derive(Default)]
struct Way {
    link: Option<Answer<Vec<Link>>>,
    addresses: Option<Answer<Vec<Address>>>,
    gateways: Option<Answer<Vec<Gateway>>>,
    names: Option<Answer<Lookup>>,
    site: Option<Answer<Https>>,
    /// The look is over. The next fact belongs to another one.
    over: bool,
}

pub struct Page {
    words: Words,
    computer: [ui::Fact; 5],
    /// The same in a word or two. Empty until the probe has answered.
    brief: [String; 5],
    way: Way,
    reach: Option<Reach>,
    /// The internet was broken since it last worked at the end of a run.
    broken: bool,
    findings: Vec<Finding>,
    now: Now,
    notices: VecDeque<Notice>,
    /// What this repair has brought so far.
    earlier: String,
    /// A change was made, and what it has brought is not known yet.
    changed: bool,
    /// The person has asked to see this change, so it opens by itself.
    picked: bool,
    in_effect: Vec<(Scope, InEffect)>,
    deed: Deed,
    /// What stays, as the person has said at the last undo.
    kept: Vec<ChangeId>,
    opened: Option<Opened>,
    talk: Talk,
}

impl Page {
    pub fn new(words: Words) -> Self {
        Self {
            words,
            computer: Default::default(),
            brief: Default::default(),
            way: Way::default(),
            reach: None,
            broken: false,
            findings: Vec::new(),
            now: Now::Looking,
            notices: VecDeque::new(),
            earlier: String::new(),
            changed: false,
            picked: false,
            in_effect: Vec::new(),
            deed: Deed::default(),
            kept: Vec::new(),
            opened: None,
            talk: Talk::default(),
        }
    }

    pub fn learn(&mut self, computer: Computer) {
        let words = self.words;
        // What the row says in other words than the tile. The rest is short anyway.
        let mut brief = None;
        let mut space = |place: usize, total, free| {
            let percent = percent(total, free).to_string();
            brief = Some(words.say("top.used", &[&words.get(TOP[place]), &percent]));
            taken(words, total, free)
        };
        let (place, fact) = match computer {
            Computer::Memory(answer) => (
                0,
                answer.data().map(|m| space(0, m.total_bytes, m.free_bytes)),
            ),
            Computer::Disks(answer) => (1, {
                let disk = answer
                    .data()
                    .and_then(|all| all.iter().find(|disk| disk.system));
                let bytes = disk.and_then(|disk| disk.space.data());
                bytes.map(|bytes| space(1, bytes.total_bytes, bytes.free_bytes))
            }),
            Computer::Cores(answer) => (
                2,
                answer
                    .data()
                    .map(|&count| fact(words.cores(count), String::new())),
            ),
            Computer::Gpus(Answer::Empty) => (3, {
                let none = words.get("pc.none");
                brief = Some(format!("{}: {none}", words.get(TOP[3])));
                Some(fact(none, String::new()))
            }),
            Computer::Gpus(answer) => (3, answer.data().and_then(|all| graphics(words, all))),
            Computer::Power(answer) => (4, {
                brief = answer.data().map(|plan| words.power(plan, ".brief"));
                let plan = answer.data();
                plan.map(|plan| fact(words.power(plan, ""), words.get("pc.power")))
            }),
        };
        self.brief[place] = match (place, &fact) {
            (_, None) => words.around("top.unread", &words.get(TOP[place])),
            (3, Some(fact)) => brief.unwrap_or_else(|| card_model(&fact.value)),
            (_, Some(fact)) => brief.unwrap_or_else(|| fact.value.as_str().into()),
        };
        // A refused or late answer never reads as "nothing there".
        self.computer[place] =
            fact.unwrap_or_else(|| self::fact(words.get("pc.unread"), String::new()));
    }

    pub fn hear(&mut self, event: Event) {
        match event {
            Event::Fact(fact) => {
                // A router from the last look would make a cable that was pulled since look good.
                if self.way.over {
                    self.way = Way::default();
                }
                self.way.take(fact);
                // What was known before the look that begins here says nothing about it.
                self.reach = None;
                if !self.now.asks() && !matches!(self.now, Now::Working) {
                    self.now = Now::Looking;
                }
            }
            Event::Found { reach, findings } => {
                self.way.over = true;
                self.broken |= reach == Reach::Broken;
                self.reach = Some(reach);
                self.findings = findings;
            }
            Event::Offer(offer) => {
                let picked = self.picked && self.opened.is_none();
                self.ask(Now::Offer(Box::new(offer)));
                if picked {
                    self.opened = Some(Opened::Decision);
                }
            }
            Event::Waiting(wait) => self.now = Now::Waiting(wait),
            Event::Progress { step, of } => {
                self.deed.step = usize::try_from(step).ok();
                self.deed.settles = false;
                self.now = Now::Progress(step + 1, of);
            }
            Event::Change {
                scope,
                change,
                state,
                fault,
                ..
            } => {
                // One from an earlier run comes before the first step. Those of this one come after the last
                // step, in the order of the steps, and the first that fails ends them.
                if matches!(state, State::Applied | State::NeedsRestart) && self.deed.step.is_some()
                {
                    self.deed.made += 1;
                }
                let subject = self.subject(scope, change);
                self.became(state, fault.map(|fault| self.words.fault(fault)), &subject);
            }
            Event::Checked { fix, helped } => {
                self.changed = false;
                self.earlier = self.words.helped(helped, fix.entry);
            }
            Event::InEffect { scope, changes } => {
                self.in_effect.retain(|(side, _)| *side != scope);
                self.in_effect
                    .extend(changes.into_iter().map(|change| (scope, change)));
            }
            Event::DidHelp { entry, helped } => {
                self.earlier = match entry {
                    None if helped == Helped::Back => self.words.get("helped.earlier"),
                    entry => self
                        .words
                        .helped(helped, &entry.map_or_default(|entry| entry.0)),
                };
            }
            Event::DidNotHelp {
                scope,
                changes,
                undo: Some(offer),
                ..
            } => self.ask(Now::NoHelp {
                offer,
                scope,
                changes,
            }),
            Event::DidNotHelp { undo: None, .. } => {
                let (title, text) = (
                    self.words.get("no_help.title"),
                    self.words.get("no_help.final"),
                );
                self.notify(title, text, None);
            }
            Event::Unfinished {
                change,
                target,
                why,
                ..
            } => self.ask(Now::Unfinished(change, target, why)),
            Event::Trouble { scope, trouble } => self.trouble(scope, &trouble),
            Event::Ended(end) => {
                self.changed = false;
                self.way.over = true;
                self.now = Now::Ended(end);
            }
        }
        if !matches!(self.now, Now::Working) {
            self.picked = false;
        }
        if self.opened == Some(Opened::Decision) && !self.now.asks() {
            self.opened = None;
        }
        self.bring();
        self.look_again();
    }

    /// A new question. It waits on the page: put into an open sheet, it would get the click that was meant for
    /// what stood there.
    fn ask(&mut self, question: Now) {
        if self.opened == Some(Opened::Decision) {
            self.opened = None;
        }
        self.now = question;
    }

    /// The setting of a change. Empty when nobody here knows it.
    fn subject(&self, scope: Scope, change: ChangeId) -> String {
        let mut known = self.in_effect.iter();
        let known = known.find(|(side, one)| *side == scope && one.change == change);
        known.map_or_else(|| self.at_work(), |(_, one)| self.words.subject(one))
    }

    /// Those of the last deed that were made.
    fn made(&self) -> &[InEffect] {
        let (changes, made) = (&self.deed.changes, self.deed.made);
        changes.get(..made).unwrap_or(changes)
    }

    /// The setting of the change being made.
    fn at_work(&self) -> String {
        let change = self.deed.step.and_then(|step| self.deed.changes.get(step));
        change.map_or_else(String::new, |one| self.words.subject(one))
    }

    fn became(&mut self, state: State, fault: Option<String>, subject: &str) {
        let text = self.words.state(state);
        match state {
            State::Applied | State::NeedsRestart => {
                self.changed = true;
                self.now = Now::Told(state);
            }
            State::Undone => {
                self.changed = false;
                if !self.earlier.contains(&text) {
                    self.earlier = format!("{} {text}", self.earlier).trim().into();
                }
                self.now = Now::Told(state);
            }
            // `Checked` has said it.
            State::Verified | State::NotVerified => {}
            State::Prepared | State::UndoPrepared => self.now = Now::Told(state),
            State::NotApplied | State::Unclear => {
                let text = [Some(text), fault]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" ");
                self.notify(self.words.get("state.title"), about(subject, &text), None);
                return;
            }
        }
        if let Some(fault) = fault {
            let text = format!("{} {fault}", self.words.state(state));
            self.notify(self.words.get("state.title"), about(subject, &text), None);
        }
    }

    fn trouble(&mut self, scope: Scope, trouble: &Trouble) {
        let help = match trouble {
            // `End::Restart` says it, and it follows at once.
            Trouble::RestartFirst => return,
            Trouble::MayBeUnfinished(_) => Some(Help::Look),
            Trouble::RestartDone(entries) => Some(Help::Check(entries.clone())),
            Trouble::UndoStopped { change, .. } => Some(Help::Skip(scope, *change)),
            _ => None,
        };
        let (title, text) = self.words.trouble(trouble);
        let (title, text) = match trouble {
            Trouble::JournalWrite => self.not_written((title, text)),
            Trouble::UndoDeclined if !self.deed.changes.is_empty() => {
                // An undo that the person has asked for has made nothing.
                let changes = match self.made() {
                    [] => &self.deed.changes,
                    made => made,
                };
                let made = self.words.made(changes);
                let still = self.words.around("trouble.undo_declined.still", &made);
                (title, format!("{still} {text}"))
            }
            Trouble::WorkerLost => (title, about(&self.at_work(), &text)),
            Trouble::UndoStopped { change, .. } | Trouble::NotRecorded { change, .. } => {
                (title, about(&self.subject(scope, *change), &text))
            }
            _ => (title, text),
        };
        self.notify(title, text, help);
    }

    /// The journal is written before each change and after it. What is true of the PC depends on how far it
    /// had come.
    fn not_written(&self, nothing: (String, String)) -> (String, String) {
        let words = self.words;
        let made = self.made();
        let text = if self.deed.settles {
            words.get("trouble.journal_unsure")
        } else if made.is_empty() {
            return nothing;
        } else {
            words.around("trouble.journal_stop", &words.made(made))
        };
        (words.get("trouble.journal_stop.title"), text)
    }

    fn notify(&mut self, title: String, text: String, help: Option<Help>) {
        if self.notices.iter().all(|one| one.text != text) {
            self.notices.push_back(Notice { title, text, help });
        }
    }

    /// The run takes new wishes only while it rests.
    fn rests(&self) -> bool {
        matches!(self.now, Now::Ended(_)) && !self.runs()
    }

    /// The notice on the screen. One that offers help waits until the run can take it.
    fn notice(&self) -> Option<(usize, &Notice)> {
        let mut notices = self.notices.iter().enumerate();
        notices.find(|(_, one)| one.help.is_none() || self.rests())
    }

    /// The undo that goes on without the change it has stopped at. `None` when nothing else is left.
    fn undo_rest(&self, scope: Scope, stopped: ChangeId) -> Option<Say> {
        let known = self
            .in_effect
            .iter()
            .find(|(side, one)| *side == scope && one.change == stopped);
        let session = known?.1.session;
        let mut keep = self.kept.clone();
        keep.push(stopped);
        let left = self
            .of_session(scope, session)
            .any(|change| !keep.contains(&change));
        left.then_some(Say::Undo {
            scope,
            session,
            keep,
        })
    }

    fn of_session(&self, scope: Scope, session: SessionId) -> impl Iterator<Item = ChangeId> {
        let same = move |(side, one): &&(Scope, InEffect)| *side == scope && one.session == session;
        self.in_effect
            .iter()
            .filter(same)
            .map(|(_, one)| one.change)
    }

    /// The two buttons of the page with their texts. None of them changes the computer by itself: that takes a
    /// sheet or the question of the worker. So a second click on a button that has just changed its meaning
    /// does no harm.
    fn buttons(&self) -> [Option<(&'static str, Act)>; 2] {
        if let Some(buttons) = self.left_buttons() {
            return buttons;
        }
        if let Some((_, notice)) = self.notice() {
            let help = match notice.help {
                Some(Help::Look | Help::Check(_)) => Some(("button.look", Act::Say(Say::Look))),
                Some(Help::Skip(scope, change)) => {
                    let rest = self.undo_rest(scope, change);
                    rest.map(|say| ("button.undo_rest", Act::Say(say)))
                }
                None => None,
            };
            return [help, Some(("button.ok", Act::Seen))];
        }
        let decide = Act::Open(Opened::Decision);
        let again = || Some(("button.again", Act::Say(Say::Again)));
        let more = |key| Some((key, Act::Open(Opened::Findings)));
        match self.now {
            Now::Offer(_) if self.reach == Some(Reach::Broken) => {
                [Some(("button.repair", decide)), None]
            }
            Now::Offer(_) => [Some(("button.fix", decide)), None],
            Now::Unfinished(..) | Now::NoHelp { .. } => [Some(("button.answer", decide)), None],
            Now::Ended(End::Restart) => [None, None],
            Now::Ended(End::Explained) if !self.findings.is_empty() => {
                [more("button.details"), again()]
            }
            Now::Ended(End::Works) if self.causes().next().is_some() => {
                [more("button.more"), again()]
            }
            // The text says to check again.
            Now::Ended(End::Unknown) if !self.findings.is_empty() => [again(), more("button.more")],
            Now::Ended(_) => [None, again()],
            _ => [None, None],
        }
    }

    pub fn first(&mut self) -> Option<Say> {
        let [first, _] = self.buttons();
        self.act(first?.1)
    }

    pub fn second(&mut self) -> Option<Say> {
        let [_, second] = self.buttons();
        self.act(second?.1)
    }

    fn act(&mut self, act: Act) -> Option<Say> {
        match act {
            Act::Open(what) => {
                self.opened = Some(what);
                None
            }
            Act::Seen => {
                self.seen();
                None
            }
            Act::Say(say) => {
                if matches!(say, Say::Look | Say::Undo { .. }) {
                    self.seen();
                }
                Some(self.begin(say))
            }
            Act::GoOn => {
                self.go_on();
                None
            }
            Act::PutAway => {
                self.put_away();
                None
            }
        }
    }

    fn seen(&mut self) {
        if let Some((place, _)) = self.notice() {
            self.notices.remove(place);
        }
    }

    /// The page changes with the click, not with the answer of the run.
    fn begin(&mut self, say: Say) -> Say {
        self.opened = None;
        self.talk.advised = false;
        // The run looks again, so what a conversation has found is old.
        self.talk.reach = None;
        if matches!(self.now, Now::Ended(End::Works)) {
            self.broken = false;
        }
        self.now = Now::Working;
        self.deed = Deed::default();
        match &say {
            Say::Again => {
                self.now = Now::Looking;
                self.way = Way::default();
                self.reach = None;
                self.earlier.clear();
            }
            Say::Pick(_) => self.picked = true,
            Say::Undo {
                scope,
                session,
                keep,
            } => {
                self.earlier.clear();
                self.kept.clone_from(keep);
                self.deed.changes = self.known(*scope, |one| {
                    one.session == *session && !keep.contains(&one.change)
                });
            }
            _ => {}
        }
        say
    }

    /// The first button of a sheet.
    pub fn yes(&mut self) -> Option<Say> {
        if self.opened == Some(Opened::Model) {
            self.model_yes();
            return None;
        }
        self.decide(true)
    }

    /// The second button of a sheet, the only one when there is nothing to decide.
    pub fn no(&mut self) -> Option<Say> {
        if self.opened == Some(Opened::Decision) {
            return self.decide(false);
        }
        self.close();
        None
    }

    fn decide(&mut self, yes: bool) -> Option<Say> {
        if self.opened != Some(Opened::Decision) {
            return None;
        }
        let say = match &self.now {
            Now::Offer(offer) => Say::Answer {
                offer: offer.number,
                yes,
            },
            Now::NoHelp { offer, .. } => Say::Answer { offer: *offer, yes },
            Now::Unfinished(change, ..) => Say::Settle {
                change: *change,
                finish: yes,
            },
            _ => return None,
        };
        let deed = match &self.now {
            Now::Offer(offer) if yes => Deed {
                changes: planned(offer),
                ..Deed::default()
            },
            Now::NoHelp { scope, changes, .. } if yes => Deed {
                changes: self.known(*scope, |one| changes.contains(&one.change)),
                ..Deed::default()
            },
            // The repair that has called the worker goes on after this.
            Now::Unfinished(..) => Deed {
                settles: yes,
                ..mem::take(&mut self.deed)
            },
            _ => Deed::default(),
        };
        let earlier = matches!(self.now, Now::Unfinished(..));
        let say = self.begin(say);
        self.deed = deed;
        if !earlier {
            self.kept.clear();
        }
        if !yes {
            self.now = Now::Looking;
        }
        Some(say)
    }

    /// The changes of this side that are in effect and fit.
    fn known(&self, scope: Scope, fits: impl Fn(&InEffect) -> bool) -> Vec<InEffect> {
        let all = self.in_effect.iter();
        all.filter(|(side, one)| *side == scope && fits(one))
            .map(|(_, one)| one.clone())
            .collect()
    }

    /// The button of one line in a sheet.
    pub fn pick(&mut self, line: usize) -> Option<Say> {
        if self.opened == Some(Opened::Model) {
            self.remove_model();
            return None;
        }
        if !self.rests() {
            return None;
        }
        let say = match self.opened? {
            Opened::Findings => Say::Pick(self.causes().nth(line)?.fix()?.clone()),
            Opened::Changes => {
                let (scope, one) = self.in_effect.get(line)?;
                let session = self.of_session(*scope, one.session);
                Say::Undo {
                    scope: *scope,
                    session: one.session,
                    keep: session.filter(|change| *change != one.change).collect(),
                }
            }
            Opened::Decision | Opened::About | Opened::Model => return None,
        };
        Some(self.begin(say))
    }

    pub fn changes(&mut self) {
        self.opened = Some(Opened::Changes);
    }

    pub fn about(&mut self) {
        self.opened = Some(Opened::About);
    }

    /// Without a decision. An offer stays on the page.
    pub fn close(&mut self) {
        self.opened = None;
    }

    pub fn view(&self) -> View {
        let (answer, steps) = self.answer_card();
        View {
            facts: self.computer.clone(),
            stops: self.way.stops(self.words, self.reach),
            status: self.status(),
            sheet: self.opened.map(|what| self.sheet(what)),
            changed: !self.in_effect.is_empty(),
            question: ui::Question {
                title: self.words.get("ask.title").into(),
                hint: self.words.get("ask.hint").into(),
                busy: self.is_busy(),
            },
            typed: self.talk.typed.as_str().into(),
            talk: self.talk_state(),
            top: self.top(),
            lines: self.talk.lines.clone(),
            answer,
            steps,
            more: self.talk.more.as_str().into(),
            model: self.model_line().into(),
        }
    }

    fn top(&self) -> [ui::Short; 6] {
        let words = self.words;
        let short = |mark, text: String, name: String| ui::Short {
            mark,
            text: text.into(),
            name: name.into(),
        };
        let internet = || words.get("top.internet");
        let first = match self.talk.reach.or(self.reach) {
            None => short(Mark::Waiting, format!("{}\u{2026}", internet()), internet()),
            Some(Reach::Works) => short(Mark::Good, internet(), words.get("end.works.title")),
            Some(Reach::Broken) => {
                let broken = words.get("top.broken");
                short(Mark::Bad, broken.clone(), broken)
            }
            Some(Reach::Unknown) => {
                let unread = words.get("top.net");
                short(Mark::Unknown, unread.clone(), unread)
            }
        };
        let rest = [0, 1, 2, 3, 4].map(|place| {
            let (name, text) = (words.get(TOP[place]), &self.brief[place]);
            if text.is_empty() {
                return short(Mark::Waiting, format!("{name}\u{2026}"), name);
            }
            // The first two name themselves, and so does whatever could not be read.
            let named = if text.starts_with(&name) {
                text.clone()
            } else {
                format!("{name}: {text}")
            };
            short(Mark::Good, text.clone(), named)
        });
        let [memory, disk, cores, card, power] = rest;
        [first, memory, disk, cores, card, power]
    }

    /// The findings that name a cause, not a check that could not be made.
    fn causes(&self) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(|one| !matches!(one.cause, Cause::Unread { .. }))
    }

    fn status(&self) -> ui::Status {
        let words = self.words;
        let both = |key: &str| (words.get(&format!("{key}.title")), words.get(key));
        let question = self.left_status();
        // Then nothing below is about the repair.
        let repair = question.is_none();
        let (mood, (title, text)) = if let Some(status) = question {
            status
        } else if let Some((_, notice)) = self.notice() {
            match &notice.help {
                // Nothing is wrong. Only the list of the app has to be finished.
                Some(Help::Check(entries)) if self.reach == Some(Reach::Works) => {
                    (Mood::Good, words.restarted_and_works(entries))
                }
                _ => (Mood::Act, (notice.title.clone(), notice.text.clone())),
            }
        } else {
            match &self.now {
                Now::Looking if self.changed => (Mood::Looking, both("now.again")),
                Now::Looking => (Mood::Looking, both("now.looking")),
                Now::Working => (Mood::Looking, both("now.working")),
                Now::Waiting(Wait::Elevation) => (Mood::Act, both("wait.elevation")),
                Now::Waiting(Wait::Worker) => (Mood::Act, both("wait.worker")),
                Now::Progress(step, of) => {
                    let text = words.say("now.progress", &[&step.to_string(), &of.to_string()]);
                    (Mood::Looking, (words.get("now.progress.title"), text))
                }
                Now::Told(state) => (
                    Mood::Looking,
                    (words.get("now.progress.title"), words.state(*state)),
                ),
                Now::Offer(offer) => (Mood::Act, words.finding(&offer.finding)),
                Now::Unfinished(_, target, _) => {
                    let (title, text) = both("unfinished");
                    (Mood::Act, (title, about(&words.setting(target), &text)))
                }
                Now::NoHelp { scope, changes, .. } => {
                    let made = words.made(&self.known(*scope, |one| changes.contains(&one.change)));
                    let text = words.around("no_help.named", &made);
                    (Mood::Act, (words.get("no_help.title"), text))
                }
                Now::Ended(End::Works) if self.broken => (
                    Mood::Good,
                    (words.get("end.works.title"), words.get("end.works.after")),
                ),
                Now::Ended(End::Works) => (Mood::Good, both("end.works")),
                // The first of the surest.
                Now::Ended(End::Explained) => {
                    let sure = self.causes().map(|one| one.certainty).max();
                    let first = self.causes().find(|one| Some(one.certainty) == sure);
                    let first = first.filter(|one| one.certainty > Certainty::Possible);
                    (
                        Mood::Act,
                        first.map_or_else(|| both("end.explained"), |one| words.finding(one)),
                    )
                }
                Now::Ended(End::Unknown) => (Mood::Act, both("end.unknown")),
                Now::Ended(End::Restart) => (Mood::Act, both("end.restart")),
                Now::Ended(End::Cancelled) => (Mood::Looking, both("end.cancelled")),
            }
        };
        let [first, second] = self
            .buttons()
            .map(|button| button.map_or_else(String::new, |(key, _)| words.get(key)));
        let hint = if repair && self.notice().is_none() && matches!(self.now, Now::Offer(_)) {
            words.get("button.repair.hint")
        } else {
            String::new()
        };
        ui::Status {
            mood,
            title: title.into(),
            text: text.into(),
            // A trouble needs the room.
            earlier: if repair && self.notice().is_none() {
                self.earlier.as_str().into()
            } else {
                "".into()
            },
            first: first.into(),
            second: second.into(),
            hint: hint.into(),
        }
    }

    fn sheet(&self, what: Opened) -> Sheet {
        let words = self.words;
        let close = words.get("button.close");
        match (what, &self.now) {
            (Opened::Decision, Now::Offer(offer)) => self.offer(offer),
            (Opened::Decision, Now::Unfinished(_, target, why)) => Sheet {
                title: words.get("unfinished.title"),
                lead: words.unfinished(why),
                items: Some(words.setting(target))
                    .filter(|setting| !setting.is_empty())
                    .map(|setting| item(setting, String::new(), None))
                    .into_iter()
                    .collect(),
                yes: words.finish(why),
                no: words.get("button.leave"),
                ..Sheet::default()
            },
            (Opened::Decision, Now::NoHelp { scope, changes, .. }) => Sheet {
                title: words.get("no_help.title"),
                lead: words.get("no_help"),
                items: self
                    .known(*scope, |one| changes.contains(&one.change))
                    .iter()
                    .map(|one| self.effect(one, "", None))
                    .collect(),
                yes: words.get("button.undo_back"),
                no: words.get("button.leave"),
                ..Sheet::default()
            },
            // It closes together with its question.
            (Opened::Decision, _) => Sheet::default(),
            (Opened::Findings, _) => Sheet {
                title: words.get("sheet.found.title"),
                items: self.found(),
                no: close,
                ..Sheet::default()
            },
            (Opened::Changes, _) => Sheet {
                title: words.get("sheet.changes.title"),
                lead: words.get(if self.rests() {
                    "sheet.changes"
                } else {
                    "sheet.changes.wait"
                }),
                items: self
                    .in_effect
                    .iter()
                    .map(|(scope, one)| {
                        let whose = match scope {
                            Scope::User => "sheet.changes.user",
                            Scope::System => "sheet.changes.system",
                        };
                        let undo = self.rests().then(|| words.get("button.undo"));
                        self.effect(one, &words.get(whose), undo)
                    })
                    .collect(),
                no: close,
                ..Sheet::default()
            },
            (Opened::Model, _) => self.model_sheet(),
            (Opened::About, _) => Sheet {
                about: true,
                title: words.get("sheet.about.title"),
                lead: words.say(
                    "sheet.about",
                    &[env!("CARGO_PKG_VERSION"), SITES[0], SITES[1]],
                ),
                no: close,
                ..Sheet::default()
            },
        }
    }

    /// A change that is in effect: what was done, and the setting, which tells two of a kind apart.
    fn effect(&self, one: &InEffect, text: &str, action: Option<String>) -> ui::Item {
        ui::Item {
            setting: self.words.setting(&one.target).into(),
            ..item(self.words.done(&one.entry.0), text.into(), action)
        }
    }

    fn found(&self) -> Vec<ui::Item> {
        let words = self.words;
        let mut items: Vec<_> = self
            .causes()
            .map(|one| {
                let (title, text) = words.finding(one);
                let text = [Some(text), words.why(&one.remedy)]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                let look = one
                    .fix()
                    .filter(|_| self.rests())
                    .map(|_| words.get("button.pick"));
                item(title, text.join(" "), look)
            })
            .collect();
        let unread: Vec<_> = self
            .findings
            .iter()
            .filter(|one| matches!(one.cause, Cause::Unread { .. }))
            .map(|one| words.finding(one))
            .collect();
        if let Some((title, _)) = unread.first() {
            let text: Vec<_> = unread.iter().map(|(_, text)| text.as_str()).collect();
            items.push(item(title.clone(), text.join(" "), None));
        }
        items
    }

    fn offer(&self, offer: &Offer) -> Sheet {
        let words = self.words;
        let entry = offer.entry;
        let undo = entry.can_be_undone();
        let note = |name: &str, text: String| ui::Note {
            name: words.get(name).into(),
            text: text.into(),
        };
        let time = words.get(match entry.risk {
            _ if entry.needs_restart => "note.time.restart",
            Risk::Low => "note.time.low",
            Risk::Medium | Risk::High => "note.time.medium",
        });
        let later = words.get(if undo {
            "note.undo.yes"
        } else {
            "note.undo.no"
        });
        let mut notes = vec![note("note.time", format!("{time} {later}"))];
        // It has no value to show, so nothing else on the sheet would name it.
        if entry.target == TargetRule::Adapter
            && let Some(adapter) = offer.finding.cause.adapter()
        {
            notes.insert(0, note("note.adapter", clean(adapter)));
        }
        if entry.scope == Scope::System {
            notes.push(note("note.rights", words.get("note.rights.system")));
        }
        let then = match entry.scope {
            _ if !undo => "note.then.final",
            _ if entry.id == SERVICES => "note.then.services",
            Scope::User => "note.then.user",
            Scope::System => "note.then.system",
        };
        notes.push(note("note.then", words.get(then)));
        Sheet {
            tag: words.get(if undo { "tag.undo" } else { "tag.final" }),
            undo,
            title: words.entry(entry, "title"),
            lead: words.entry(entry, "what"),
            swaps: offer
                .changes
                .iter()
                .filter_map(|change| self.swap(change, &offer.finding))
                .collect(),
            notes,
            caution: if self.talk.advised {
                format!("{} {}", words.get("model.wrong"), words.get("caution"))
            } else {
                words.get("caution")
            },
            yes: words.entry(entry, "apply"),
            no: words.get("button.no"),
            ..Sheet::default()
        }
    }

    /// One setting before and after. `None` for an action, which has no value.
    fn swap(&self, change: &Planned, finding: &Finding) -> Option<ui::Swap> {
        let words = self.words;
        let before = match (&change.target, &change.old) {
            (_, Some(Value::Line(line))) => clean(&String::from_utf8_lossy(&line.0)),
            (_, Some(Value::Servers(servers))) => clean(servers),
            (_, Some(Value::Proxy { server, .. })) => clean(server),
            (Target::Adapter { .. } | Target::DnsCache | Target::WinsockCatalog, _) => return None,
            (_, None) => words.get("swap.unread"),
            _ => match &finding.cause {
                Cause::ProxyScript { address } => clean(address),
                _ => words.get("swap.on"),
            },
        };
        let after = words.get(match &change.target {
            Target::HostsLine { .. } => "swap.skipped",
            Target::AdapterDns { .. } => "swap.network",
            Target::RegistryValue { name, .. } if name == "ProxyEnable" => "swap.off",
            _ => "swap.none",
        });
        let kept = match (&change.target, &finding.cause) {
            (Target::RegistryValue { name, .. }, Cause::Proxy { server, .. })
                if name == "ProxyEnable" =>
            {
                words.around("swap.kept", &clean(server))
            }
            _ => String::new(),
        };
        Some(ui::Swap {
            setting: words.setting(&named(&change.target, finding)).into(),
            before: before.into(),
            after: after.into(),
            kept: kept.into(),
        })
    }
}

/// The names of the facts in the quiet row, in the order of `Page::computer`.
const TOP: [&str; 5] = [
    "top.memory",
    "top.disk",
    "top.processor",
    "top.graphics",
    "top.power",
];

fn fact(value: String, detail: String) -> ui::Fact {
    ui::Fact {
        value: value.into(),
        detail: detail.into(),
        used: 0.0,
    }
}

/// The target of an offer with the name of its adapter in place of the GUID.
fn named(target: &Target, finding: &Finding) -> Target {
    let mut target = target.clone();
    if let Target::AdapterDns { adapter, .. } | Target::Adapter { adapter } = &mut target
        && let Some(name) = finding.cause.adapter()
    {
        name.clone_into(adapter);
    }
    target
}

/// The changes of an offer. Their numbers come only when they are made.
fn planned(offer: &Offer) -> Vec<InEffect> {
    let changes = offer.changes.iter().map(|change| InEffect {
        session: SessionId(u64::MAX),
        change: ChangeId(u64::MAX),
        entry: EntryId(offer.entry.id.into()),
        target: named(&change.target, &offer.finding),
    });
    changes.collect()
}

fn item(title: String, text: String, action: Option<String>) -> ui::Item {
    ui::Item {
        setting: slint::SharedString::default(),
        title: title.into(),
        text: text.into(),
        action: action.unwrap_or_default().into(),
    }
}

/// How much is taken. 0 and 100 are said only of what is empty and full, so 14 GB free on a drive of 4 TB are 99.
fn percent(total: u64, free: u64) -> u64 {
    let used = total.saturating_sub(free);
    let rounded = (used.saturating_mul(100) + total / 2) / total.max(1);
    rounded.clamp(u64::from(used > 0), if free > 0 { 99 } else { 100 })
}

/// The number and the bar both tell what is taken.
fn taken(words: Words, total: u64, free: u64) -> ui::Fact {
    let used = total.saturating_sub(free);
    let value = words.say(
        "pc.used",
        &[&words.gigabytes(used), &words.gigabytes(total)],
    );
    #[allow(clippy::cast_precision_loss, reason = "a bar of a few hundred pixels")]
    let share = used as f32 / total.max(1) as f32;
    ui::Fact {
        used: share,
        ..fact(value, String::new())
    }
}

fn graphics(words: Words, all: &[Gpu]) -> Option<ui::Fact> {
    // A real card before a virtual display.
    let main = all.iter().find(|gpu| gpu.pci.is_some()).or(all.first())?;
    let detail = if let Some(code) = main.problem {
        words.say("pc.driver.problem", &[&code.to_string()])
    } else if main.basic_driver {
        words.get("pc.driver.basic")
    } else if all.len() > 1 {
        words.say("pc.more", &[&(all.len() - 1).to_string()])
    } else if let Some(version) = &main.driver_version {
        words.say("pc.driver", &[version])
    } else {
        String::new()
    };
    Some(fact(plain(&main.name), detail))
}

impl Way {
    fn take(&mut self, fact: Fact) {
        match fact {
            Fact::Link(answer) => self.link = Some(answer),
            Fact::Addresses(answer) => self.addresses = Some(answer),
            Fact::Gateways(answer) => self.gateways = Some(answer),
            Fact::SystemDns(answer) => self.names = Some(answer),
            Fact::Https(answer) => self.site = Some(answer),
            // They explain a fault. They are no step of the way.
            Fact::OtherDns(_)
            | Fact::Direct(_)
            | Fact::Connectivity(_)
            | Fact::Proxy(_)
            | Fact::Dns(_)
            | Fact::Tunnels(_)
            | Fact::Hosts(_)
            | Fact::Management(_) => {}
        }
    }

    /// The four marks. `reach` is what the whole look has come to, and it has the last word: a step that
    /// kept silent was passed when the sites open.
    fn stops(&self, words: Words, reach: Option<Reach>) -> [ui::Stop; 4] {
        let mut broken = false;
        [self.link(), self.router(), self.names(), self.site(reach)].map(|step| {
            let (mark, key) = match step {
                None => return ui::Stop::default(),
                Some((Mark::Good, key)) => (Mark::Good, key),
                Some(_) if reach == Some(Reach::Works) => (Mark::Good, "way.passed"),
                // One break is enough. What lies behind it says nothing.
                Some(_) if broken => (Mark::Waiting, "way.after"),
                Some(other) => other,
            };
            broken |= mark == Mark::Bad;
            ui::Stop {
                result: words.get(key).into(),
                mark,
            }
        })
    }

    fn link(&self) -> Option<(Mark, &'static str)> {
        let up = |link: &Link| {
            link.up
                && !matches!(
                    link.kind,
                    AdapterKind::Tunnel | AdapterKind::Virtual | AdapterKind::Other
                )
        };
        // On a virtual machine the only adapter is a virtual one.
        let routed = self
            .gateways
            .as_ref()
            .is_some_and(|all| all.data().is_some_and(|all| !all.is_empty()));
        Some(match self.link.as_ref()? {
            Answer::Data(all) | Answer::Partial(all) if routed || all.iter().any(up) => {
                (Mark::Good, "way.link.good")
            }
            Answer::Data(_) | Answer::Empty => {
                // The answer about the router may still tell that there is a way.
                self.gateways.as_ref()?;
                (Mark::Bad, "way.link.bad")
            }
            _ => UNKNOWN,
        })
    }

    fn router(&self) -> Option<(Mark, &'static str)> {
        Some(match self.gateways.as_ref()? {
            Answer::Data(all) | Answer::Partial(all)
                if all.iter().any(|one| one.answers == Some(true)) =>
            {
                (Mark::Good, "way.router.good")
            }
            Answer::Data(all) if all.iter().all(|one| one.answers == Some(false)) => {
                (Mark::Bad, "way.router.silent")
            }
            Answer::Empty => {
                let links = self.link.as_ref()?.data();
                let dialled = |link: &Link| {
                    link.up
                        && matches!(
                            link.kind,
                            AdapterKind::DialUp | AdapterKind::Ppp | AdapterKind::Cellular
                        )
                };
                // Such a line needs no router.
                if links.is_some_and(|all| all.iter().any(dialled)) {
                    return Some(UNKNOWN);
                }
                let usable =
                    |one: &Address| matches!(one.kind, AddressKind::Private | AddressKind::Public);
                // A list that could not be read, or not all of it, does not say that there is no address.
                let no_address = match self.addresses.as_ref()? {
                    Answer::Data(all) => !all.iter().any(usable),
                    answer => *answer == Answer::Empty,
                };
                (
                    Mark::Bad,
                    if no_address {
                        "way.router.no_address"
                    } else {
                        "way.router.none"
                    },
                )
            }
            _ => UNKNOWN,
        })
    }

    fn names(&self) -> Option<(Mark, &'static str)> {
        Some(match self.names.as_ref()? {
            Answer::Data(Lookup::Resolved(all)) if !all.is_empty() => {
                (Mark::Good, "way.names.good")
            }
            Answer::Data(_) | Answer::Timeout => (Mark::Bad, "way.names.bad"),
            _ => UNKNOWN,
        })
    }

    fn site(&self, reach: Option<Reach>) -> Option<(Mark, &'static str)> {
        let (good, bad) = ((Mark::Good, "way.sites.good"), (Mark::Bad, "way.sites.bad"));
        Some(match (self.site.as_ref()?, reach) {
            (_, Some(Reach::Works)) => good,
            // These come from a proxy as often as from the site. The whole look tells.
            (Answer::Data(Https::Answered(407 | 502..=504)), None) => return None,
            (Answer::Data(Https::Answered(407 | 502..=504)), Some(Reach::Unknown)) => UNKNOWN,
            (Answer::Data(Https::Answered(status)), _) if !matches!(status, 407 | 502..=504) => {
                good
            }
            (Answer::Data(_) | Answer::Timeout, _) => bad,
            _ => UNKNOWN,
        })
    }
}

const UNKNOWN: (Mark, &str) = (Mark::Unknown, "way.unknown");
