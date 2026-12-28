//! The question of the person on the page: the words in the field, what is being looked at, the answer. And the
//! model that may take part, with its download.
//!
//! The answer never changes anything. One that is a change goes to the repair, which looks and offers by itself.

use std::mem;

use mend_core::{
    agent::{
        look::{Check, Guide, Notice, Remedy},
        model::{Lack, Model},
        session::{End as Way, Ended, Why},
    },
    repair::{Finding, Fix},
};
use mend_win::{
    help::{Event, ModelState, Say as Ask},
    repair::{End, Say},
};

use super::{Act, Now, Opened, Page, Sheet, item};
use crate::{
    ui::{self, Mood},
    words::{clean, lower, megabytes, upper},
};

/// What the page knows about the question.
#[derive(Default)]
pub(super) struct Talk {
    pub typed: String,
    question: Question,
    /// The next words belong to the present question.
    more: bool,
    /// The steps of the last answer.
    tried: Option<Guide>,
    /// The entry that an answer has named, until the repair can be asked for it.
    wanted: Option<String>,
    /// The model has named the change on offer.
    pub advised: bool,
    model: ModelState,
    /// The last thing wanted of the model was to be gone, so that is what "Try again" means.
    removes: bool,
    /// For the thread of the questions.
    asks: Vec<Ask>,
    /// For the repair.
    says: Vec<Say>,
}

/// Longest question in characters.
pub const MOST: usize = 500;

#[derive(Default)]
enum Question {
    #[default]
    None,
    /// An app that died has left it.
    Left(String),
    /// With what the page says about it.
    Running(String),
    /// The person has stopped it. The next one waits until the thread says that it is over.
    Stopping,
    Answer(Box<Answer>),
}

struct Answer {
    ended: Ended,
    /// The person has done these steps, they did not help, and the check leads to them again.
    again: bool,
}

impl Answer {
    /// Failing hardware that the answer itself is not about.
    fn hardware(&self) -> impl Iterator<Item = &Notice> {
        let own = match &self.ended.how {
            Way::Steps(_, own) => own.as_ref(),
            _ => None,
        };
        let all = self.ended.hardware.iter();
        all.filter(move |one| Some(*one) != own)
    }
}

impl Page {
    /// The words in the field have changed.
    pub fn typed(&mut self, words: &str) {
        self.talk.typed = words.chars().take(MOST).collect();
    }

    /// Enter in the field, or its button.
    pub fn enter(&mut self) {
        let words = self.talk.typed.trim();
        if self.is_busy() || words.is_empty() {
            return;
        }
        let words = words.to_owned();
        self.run(if self.talk.more {
            Ask::More(words)
        } else {
            Ask::Ask(words)
        });
    }

    /// What the thread of the questions is to hear.
    pub fn take_asks(&mut self) -> Vec<Ask> {
        mem::take(&mut self.talk.asks)
    }

    /// What the repair is to hear although nobody has pressed a button.
    pub fn take_says(&mut self) -> Vec<Say> {
        mem::take(&mut self.talk.says)
    }

    pub fn answer(&mut self, event: Event) {
        match event {
            Event::Model(state) => {
                if matches!(state, ModelState::None) && self.opened == Some(Opened::Model) {
                    self.opened = None;
                }
                self.talk.model = state;
            }
            Event::Left(words) => {
                if matches!(self.talk.question, Question::None) {
                    self.talk.question = Question::Left(words.as_str().into());
                }
            }
            Event::Looking(check) => {
                let text = self.words.say("help.looking", &[&self.words.look(check)]);
                self.goes_on(text);
            }
            Event::Thinking => {
                let key = if matches!(self.talk.model, ModelState::Ready(_)) {
                    "help.thinking.model"
                } else {
                    "help.thinking"
                };
                self.goes_on(self.words.get(key));
            }
            Event::Ended(ended) => match self.talk.question {
                Question::Running(_) => self.ended(ended),
                // It was faster than the stop.
                Question::Stopping => self.put_away(),
                _ => {}
            },
            Event::Stopped => {
                if self.runs() {
                    self.talk.question = Question::None;
                    self.talk.more = false;
                }
            }
        }
    }

    fn goes_on(&mut self, text: String) {
        if let Question::Running(now) = &mut self.talk.question {
            *now = text;
        }
    }

    fn ended(&mut self, ended: Ended) {
        self.talk.more = false;
        if let Way::Change(notice) = &ended.how
            && ended.hardware.is_empty()
        {
            let (entry, advised) = (entry(notice), ended.reason.is_some());
            return self.seek(entry, advised);
        }
        let guide = match &ended.how {
            Way::Steps(guide, _) => Some(*guide),
            _ => None,
        };
        let again = guide.is_some() && guide == self.talk.tried;
        self.talk.tried = guide;
        self.talk.question = Question::Answer(Box::new(Answer { ended, again }));
        // The person waits for it. Into another open sheet it never comes.
        if self.opened.is_none() {
            self.opened = Some(Opened::Answer);
        }
    }

    pub(super) fn runs(&self) -> bool {
        matches!(
            self.talk.question,
            Question::Running(_) | Question::Stopping
        )
    }

    /// No question may begin: one runs, or something is being changed.
    fn is_busy(&self) -> bool {
        self.runs()
            || matches!(
                self.now,
                Now::Working | Now::Waiting(_) | Now::Progress(..) | Now::Told(_)
            )
    }

    fn run(&mut self, say: Ask) {
        if !matches!(say, Ask::DidNotHelp) {
            self.talk.tried = None;
        }
        // What the answer before has named must not come up in the middle of this one.
        if self.talk.wanted.take().is_some() {
            self.talk.advised = false;
        }
        self.opened = None;
        self.talk.question = Question::Running(self.words.get("help.begun"));
        self.talk.asks.push(say);
    }

    /// The question is over, and the page is about the internet again.
    pub(super) fn put_away(&mut self) {
        self.talk.question = Question::None;
        self.talk.more = false;
        self.talk.tried = None;
        if self.opened == Some(Opened::Answer) {
            self.opened = None;
        }
        self.talk.asks.push(Ask::Forget);
    }

    pub(super) fn has_answer(&self) -> bool {
        matches!(self.talk.question, Question::Answer(_))
    }

    /// Whether the place on top is about the question. One that was left waits behind whatever the repair asks.
    fn speaks(&self) -> bool {
        match self.talk.question {
            Question::None => false,
            Question::Left(_) => !self.is_busy() && !self.now.asks() && self.notice().is_none(),
            _ => true,
        }
    }

    pub(super) fn question_buttons(&self) -> Option<[Option<(&'static str, Act)>; 2]> {
        if !self.speaks() {
            return None;
        }
        Some(match self.talk.question {
            Question::Running(_) => [None, Some(("button.stop", Act::Stop))],
            Question::Left(_) => [
                Some(("button.go_on", Act::GoOn)),
                Some(("button.forget", Act::PutAway)),
            ],
            Question::Answer(_) => [
                Some(("button.answer.show", Act::Open(Opened::Answer))),
                Some(("button.close", Act::PutAway)),
            ],
            Question::None | Question::Stopping => [None, None],
        })
    }

    pub(super) fn stop(&mut self) {
        self.talk.question = Question::Stopping;
        self.talk.asks.push(Ask::Cancel);
    }

    pub(super) fn go_on(&mut self) {
        self.run(Ask::GoOn);
    }

    pub(super) fn question_status(&self) -> Option<(Mood, (String, String))> {
        if !self.speaks() {
            return None;
        }
        let words = self.words;
        let answer = match &self.talk.question {
            Question::None => return None,
            Question::Running(text) => {
                let title = words.get("help.looking.title");
                return Some((Mood::Asked, (title, text.clone())));
            }
            Question::Stopping => {
                let texts = (words.get("help.stopping.title"), words.get("help.stopping"));
                return Some((Mood::Asked, texts));
            }
            Question::Left(asked) => {
                let texts = (
                    words.get("help.left.title"),
                    words.say("help.left", &[asked]),
                );
                return Some((Mood::Asked, texts));
            }
            Question::Answer(answer) => answer,
        };
        if answer.hardware().next().is_some() {
            let texts = (words.get("hardware.title"), self.hardware(answer));
            return Some((Mood::Act, texts));
        }
        let texts = match &answer.ended.how {
            Way::Steps(guide, notice) => {
                (self.guide_title(*guide), self.lead(answer, notice.as_ref()))
            }
            Way::HandOver(why) => return Some((Mood::Asked, words.over(*why))),
            // Without failing hardware it has gone to the repair.
            Way::Change(notice) => (words.get("hardware.title"), words.notice(notice)),
        };
        Some((Mood::Act, texts))
    }

    fn hardware(&self, answer: &Answer) -> String {
        let all: Vec<_> = answer
            .hardware()
            .map(|one| self.words.notice(one))
            .collect();
        all.join(" ")
    }

    fn guide_title(&self, guide: Guide) -> String {
        self.words.get(&format!("guide.{}.title", guide.id()))
    }

    fn lead(&self, answer: &Answer, notice: Option<&Notice>) -> String {
        match notice {
            _ if answer.again => self.words.get("help.again"),
            Some(notice) => self.words.notice(notice),
            None => self.words.get("help.steps"),
        }
    }

    /// The field above the page.
    pub(super) fn field(&self) -> ui::Question {
        let (title, hint) = if self.talk.more {
            ("ask.more.title", "ask.more.hint")
        } else {
            ("ask.title", "ask.hint")
        };
        ui::Question {
            title: self.words.get(title).into(),
            hint: self.words.get(hint).into(),
            busy: self.is_busy(),
            more: self.talk.more,
        }
    }

    // The sheet of the answer.

    pub(super) fn answer_sheet(&self) -> Sheet {
        let Question::Answer(answer) = &self.talk.question else {
            // It closes together with its question.
            return Sheet::default();
        };
        let words = self.words;
        let ended = &answer.ended;
        let mut notes = Vec::new();
        let hardware = self.hardware(answer);
        let close = words.get("button.close");
        // The first of the failing hardware is the whole sheet when the answer itself is only a change.
        if !hardware.is_empty() && !matches!(ended.how, Way::Change(_)) {
            notes.push(self.note("note.hardware", hardware.clone()));
        }
        if let Some(reason) = &ended.reason {
            notes.push(self.note("note.said", clean(reason.as_str())));
        }
        let mut sheet = match &ended.how {
            Way::Steps(guide, notice) => {
                notes.extend(self.steps(*guide));
                Sheet {
                    title: self.guide_title(*guide),
                    lead: self.lead(answer, notice.as_ref()),
                    yes: words.get("button.helped"),
                    no: if answer.again {
                        close
                    } else {
                        words.get("button.did_not")
                    },
                    ..Sheet::default()
                }
            }
            Way::HandOver(why) => {
                notes.extend(self.looked(ended, *why));
                let (title, lead) = words.over(*why);
                Sheet {
                    title,
                    lead,
                    yes: words.get("button.tell"),
                    no: close,
                    ..Sheet::default()
                }
            }
            Way::Change(notice) => {
                if let Some(Remedy::Steps(guide)) = answer.hardware().map(|one| &one.remedy).next()
                {
                    notes.extend(self.steps(*guide));
                }
                let title = words.get(&format!("entry.{}.title", entry(notice)));
                let then = words.around("hardware.then", &lower(&title));
                notes.push(self.note("note.then", then));
                Sheet {
                    title: words.get("hardware.title"),
                    lead: hardware,
                    yes: words.get("button.fix"),
                    no: close,
                    ..Sheet::default()
                }
            }
        };
        sheet.notes = notes;
        if ended.reason.is_some() {
            sheet.caution = words.get("model.wrong");
        }
        sheet
    }

    fn note(&self, name: &str, text: String) -> ui::Note {
        ui::Note {
            name: self.words.get(name).into(),
            text: text.into(),
        }
    }

    fn steps(&self, guide: Guide) -> impl Iterator<Item = ui::Note> {
        let words = self.words;
        let steps = words.guide(guide).into_iter().zip(1..);
        steps.map(move |(text, step): (String, u32)| ui::Note {
            name: words.say("note.step", &[&step.to_string()]).into(),
            text: text.into(),
        })
    }

    /// What was looked at, what could not be read and why, and whether the model was there.
    fn looked(&self, ended: &Ended, why: Why) -> Vec<ui::Note> {
        let words = self.words;
        let mut notes = Vec::new();
        let (read, unread): (Vec<_>, Vec<_>) = ended
            .tried
            .iter()
            .partition(|(_, status)| matches!(&**status, "data" | "partial" | "empty"));
        let look = |(check, status): &(Check, String)| {
            let what = words.look(*check);
            if status == "partial" {
                words.around("look.part", &what)
            } else {
                what
            }
        };
        let read: Vec<_> = read.into_iter().map(look).collect();
        if !read.is_empty() {
            notes.push(self.note("note.looked", format!("{}.", upper(&read.join(", ")))));
        }
        let unread: Vec<_> = unread
            .into_iter()
            .map(|(check, status)| {
                let refused = words.get(&format!("answer.{status}"));
                format!("{}: {}", upper(&words.look(*check)), lower(&refused))
            })
            .collect();
        if !unread.is_empty() {
            notes.push(self.note("note.unread", unread.join(" ")));
        }
        match (&self.talk.model, ended.without_model) {
            (ModelState::Ready(_), Some(fault)) => {
                notes.push(self.note("note.model", words.absent(fault)));
            }
            (ModelState::Missing { lack: None, .. }, _) if why == Why::NoModel => {
                notes.push(self.note("note.model", words.get("over.model")));
            }
            _ => {}
        }
        notes
    }

    /// The first button of the answer.
    pub(super) fn agree(&mut self) {
        let Question::Answer(answer) = &self.talk.question else {
            return;
        };
        match &answer.ended.how {
            Way::Steps(..) => self.put_away(),
            Way::HandOver(_) => {
                self.talk.more = true;
                self.talk.typed.clear();
                self.opened = None;
            }
            Way::Change(notice) => {
                let (entry, advised) = (entry(notice), answer.ended.reason.is_some());
                self.seek(entry, advised);
            }
        }
    }

    /// The second one.
    pub(super) fn disagree(&mut self) {
        let steps = |answer: &Answer| matches!(answer.ended.how, Way::Steps(..)) && !answer.again;
        match &self.talk.question {
            Question::Answer(answer) if steps(answer) => self.run(Ask::DidNotHelp),
            _ => self.opened = None,
        }
    }

    // A change goes to the repair.

    /// The question is over. The repair looks for the offer that belongs to `entry`, or for a better one.
    fn seek(&mut self, entry: String, advised: bool) {
        self.put_away();
        self.talk.wanted = Some(entry);
        self.talk.advised = advised;
        let fresh = matches!(self.now, Now::Ended(_));
        self.bring();
        // What the repair has found last may be an hour old, so it looks again.
        if fresh && matches!(self.now, Now::Ended(end) if end != End::Restart) {
            self.fetch_offer(Say::Again);
        }
    }

    /// Once the repair has something to say, the change that the answer has named is brought to the person.
    pub(super) fn bring(&mut self) {
        match &self.now {
            Now::Offer(_) if self.talk.wanted.take().is_some() => {
                if self.opened.is_none() {
                    self.opened = Some(Opened::Decision);
                }
            }
            Now::Ended(_) => {
                let Some(entry) = self.talk.wanted.take() else {
                    return;
                };
                let fits = |one: &&Fix| one.entry == entry;
                let fix = self.causes().filter_map(Finding::fix).find(fits).cloned();
                if let Some(fix) = fix {
                    self.fetch_offer(Say::Pick(fix));
                }
            }
            _ => {}
        }
    }

    fn fetch_offer(&mut self, say: Say) {
        let advised = self.talk.advised;
        let say = self.begin(say);
        // Until the offer comes nobody may ask or pick something else, and then its sheet opens by itself.
        self.now = Now::Working;
        self.picked = true;
        self.talk.advised = advised;
        self.talk.says.push(say);
    }

    // The model.

    /// The line at the bottom. Empty when there is nothing to say.
    pub(super) fn model_line(&self) -> String {
        let words = self.words;
        match &self.talk.model {
            ModelState::None => String::new(),
            ModelState::Missing { model, lack, .. } => match lack {
                None => words.say("model.line.offer", &[&words.gigabytes(model.bytes)]),
                Some(Lack::Memory(bytes)) => {
                    words.say("model.line.memory", &[&words.gigabytes(least(*bytes))])
                }
                Some(Lack::Disk(bytes)) => {
                    words.say("model.line.disk", &[&words.gigabytes(least(*bytes))])
                }
            },
            ModelState::Fetching { model, here } => {
                let (here, all) = (megabytes(*here), megabytes(model.bytes));
                words.say("model.line.fetching", &[&here, &all])
            }
            ModelState::Checking => words.get("model.line.checking"),
            ModelState::Trying(_) => words.get("model.line.trying"),
            ModelState::Ready(_) => words.get("model.line.ready"),
            ModelState::Fault(_) => words.get("model.line.fault"),
        }
    }

    pub fn model(&mut self) {
        match self.talk.model {
            ModelState::None => return,
            // The numbers are from the start of the app. Programs were closed since, or files deleted.
            ModelState::Missing { .. } => self.talk.asks.push(Ask::LookAtModel),
            _ => {}
        }
        self.opened = Some(Opened::Model);
    }

    pub(super) fn model_sheet(&self) -> Sheet {
        let words = self.words;
        let plain = |key: &str| Sheet {
            title: words.get(&format!("{key}.title")),
            lead: words.get(key),
            no: words.get("button.close"),
            ..Sheet::default()
        };
        let progress = |model: &Model, here: u64| {
            let (here, all) = (megabytes(here), megabytes(model.bytes));
            self.note("note.here", words.say("sheet.model.here", &[&here, &all]))
        };
        match &self.talk.model {
            ModelState::None => Sheet::default(),
            ModelState::Missing { model, here, lack } => self.model_offer(model, *here, *lack),
            ModelState::Fetching { model, here } => Sheet {
                notes: vec![progress(model, *here)],
                quiet: true,
                yes: words.get("button.stop"),
                ..plain("sheet.model.fetching")
            },
            ModelState::Checking => plain("sheet.model.checking"),
            ModelState::Trying(model) | ModelState::Ready(model) => {
                let size = words.gigabytes(model.bytes);
                let text = words.say("sheet.model.ready.size", &[&size]);
                // The engine reads the file while a question runs.
                let remove = (!self.runs()).then(|| words.get("model.remove"));
                Sheet {
                    items: vec![item(model.file.into(), text, remove)],
                    ..plain(if matches!(self.talk.model, ModelState::Trying(_)) {
                        "sheet.model.trying"
                    } else {
                        "sheet.model.ready"
                    })
                }
            }
            ModelState::Fault(fault) => Sheet {
                title: words.get("sheet.model.fault.title"),
                lead: words.model_fault(fault),
                yes: words.get("model.retry"),
                no: words.get("button.close"),
                ..Sheet::default()
            },
        }
    }

    fn model_offer(&self, model: &Model, here: u64, lack: Option<Lack>) -> Sheet {
        let words = self.words;
        let gigabytes = |bytes| words.gigabytes(bytes);
        let mut notes = Vec::new();
        if let Some(lack) = lack {
            let (key, bytes) = match lack {
                Lack::Memory(bytes) => ("sheet.model.memory", bytes),
                Lack::Disk(bytes) => ("sheet.model.disk", bytes),
            };
            let text = words.say(key, &[&gigabytes(least(bytes))]);
            notes.push(self.note("note.lack", text));
        }
        let size = gigabytes(model.bytes);
        notes.extend(
            [
                ("note.size", "sheet.model.size", size.as_str()),
                ("note.source", "sheet.model.source", model.file),
                (
                    "note.needs",
                    "sheet.model.needs",
                    &gigabytes(model.needs_bytes),
                ),
                ("note.limits", "sheet.model.limits", ""),
                ("note.private", "sheet.model.private", ""),
            ]
            .map(|(name, key, word)| self.note(name, words.say(key, &[word]))),
        );
        let part = (here > 0).then(|| {
            let (here, all) = (megabytes(here), megabytes(model.bytes));
            let text = words.say("sheet.model.here", &[&here, &all]);
            let remove = Some(words.get("model.remove.part"));
            item(words.get("note.here"), text, remove)
        });
        Sheet {
            title: words.get("sheet.model.title"),
            lead: words.get("sheet.model"),
            notes,
            items: part.into_iter().collect(),
            yes: match lack {
                Some(_) => String::new(),
                None if here > 0 => words.get("model.go_on"),
                None => words.say("model.fetch", &[&size]),
            },
            no: match lack {
                Some(_) => words.get("button.close"),
                None => words.get("model.later"),
            },
            ..Sheet::default()
        }
    }

    /// The first button of the sheet of the model.
    pub(super) fn model_yes(&mut self) {
        let say = match self.talk.model {
            ModelState::Fault(_) if self.talk.removes => Ask::RemoveModel,
            ModelState::Missing { lack: None, .. } | ModelState::Fault(_) => Ask::FetchModel,
            ModelState::Fetching { .. } => Ask::StopFetch,
            _ => return,
        };
        self.talk.removes = say == Ask::RemoveModel;
        self.talk.asks.push(say);
    }

    /// The button of its line.
    pub(super) fn remove_model(&mut self) {
        let is_here = match self.talk.model {
            ModelState::Ready(_) | ModelState::Trying(_) => !self.runs(),
            ModelState::Missing { here, .. } => here > 0,
            _ => false,
        };
        if is_here {
            self.talk.removes = true;
            self.talk.asks.push(Ask::RemoveModel);
        }
    }
}

/// Nothing is missing by "0 GB".
fn least(bytes: u64) -> u64 {
    bytes.max(1 << 27)
}

fn entry(notice: &Notice) -> String {
    match &notice.remedy {
        Remedy::Change { entry, .. } => entry.clone(),
        _ => String::new(),
    }
}
