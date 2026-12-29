//! The question of the person on the page: the conversation with its checks and its answer. And the model that may
//! take part, with its download.
//!
//! - A question that is sent opens a page of its own over the main one. "Close" and "It helped" end the matter, and
//!   so does a stop. What the repair wants to ask meanwhile waits on the main page.
//! - `Talk::lines` is all that was said and checked, and it only grows at its end. While something runs, its last
//!   line tells what, and the result of a check takes the place of that line. So nothing above it ever moves.
//! - The card with the answer stands below the lines and is made anew from the end of the session. More words, or
//!   "It did not help", take it away and go on below.
//! - The field at the bottom has words of its own. Those of the field on the main page stay there until the matter
//!   is over: after a stop they can be mended.
//! - The answer never changes anything. One that is a change goes to the repair, which looks and offers by itself,
//!   and only its sheet can agree to it.

use std::mem;

use mend_core::{
    agent::{
        look::{Guide, Notice, Outcome, Remedy},
        model::{Lack, Model},
        session::{End as Way, Ended},
    },
    repair::{Finding, Fix, Reach},
};
use mend_win::{
    help::{Event, ModelState, Say as Ask},
    repair::{End, Say},
};

use super::{Act, Now, Opened, Page, Sheet, item};
use crate::{
    ui::{self, Mark, Mood},
    words::{clean, lower, megabytes},
};

/// What the page knows about the question.
#[derive(Default)]
pub(super) struct Talk {
    /// In the field of the main page.
    pub typed: String,
    /// In that of the conversation.
    pub more: String,
    pub lines: Vec<ui::Line>,
    question: Question,
    /// The steps of the last answer.
    tried: Option<Guide>,
    /// What the last check of a conversation has said about the internet, until the repair has looked again.
    pub reach: Option<Reach>,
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
    Running,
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
    /// The words in the field of the main page have changed.
    pub fn typed(&mut self, words: &str) {
        self.talk.typed = words.chars().take(MOST).collect();
    }

    /// Those in the field of the conversation have.
    pub fn typed_more(&mut self, words: &str) {
        self.talk.more = words.chars().take(MOST).collect();
    }

    /// Enter in the field of the main page, or its button.
    pub fn enter(&mut self) {
        let words = self.talk.typed.trim().to_owned();
        if self.is_busy() || self.has_answer() || words.is_empty() {
            return;
        }
        self.talk.lines = vec![self.said("talk.asked", &words)];
        self.run(Ask::Ask(words));
    }

    /// The same in the conversation.
    pub fn enter_more(&mut self) {
        let words = self.talk.more.trim().to_owned();
        if self.is_busy() || !self.has_answer() || words.is_empty() {
            return;
        }
        self.talk.more.clear();
        let line = self.said("talk.added", &words);
        self.talk.lines.push(line);
        self.run(Ask::More(words));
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
            Event::Looked {
                check,
                status,
                outcome,
                notices,
                reach,
            } => {
                // After a stop nobody sees the line.
                if matches!(self.talk.question, Question::Running) {
                    self.talk.reach = reach.or(self.talk.reach);
                }
                let mark = match outcome {
                    Outcome::Good => Mark::Good,
                    Outcome::Noticed => Mark::Bad,
                    Outcome::Open | Outcome::Unread => Mark::Unknown,
                };
                let text = self.words.result(check, outcome, &status, &notices);
                self.last(line(mark, text));
            }
            // Without a model nobody thinks, and the next event is there at once.
            Event::Thinking if matches!(self.talk.model, ModelState::Ready(_)) => {
                self.goes_on(self.words.get("help.thinking.model"));
            }
            Event::Thinking => {}
            Event::Ended(ended) => match self.talk.question {
                Question::Running => self.ended(ended),
                // It was faster than the stop.
                Question::Stopping => self.put_away(),
                _ => {}
            },
            Event::Stopped => {
                if self.runs() {
                    self.over();
                }
            }
        }
    }

    fn said(&self, title: &str, words: &str) -> ui::Line {
        ui::Line {
            title: self.words.get(title).into(),
            ..line(Mark::Unknown, clean(words))
        }
    }

    /// What runs now.
    fn goes_on(&mut self, text: String) {
        self.last(line(Mark::Waiting, text));
    }

    /// A new last line. It takes the place of the one that tells what runs.
    fn last(&mut self, line: ui::Line) {
        // After a stop the last line says so until the thread has heard it.
        if !matches!(self.talk.question, Question::Running) {
            return;
        }
        self.drop_waiting();
        self.talk.lines.push(line);
    }

    fn drop_waiting(&mut self) {
        let waits = |line: &mut ui::Line| line.mark == Mark::Waiting;
        self.talk.lines.pop_if(waits);
    }

    fn ended(&mut self, ended: Ended) {
        self.drop_waiting();
        let guide = match &ended.how {
            Way::Steps(guide, _) => Some(*guide),
            _ => None,
        };
        let again = guide.is_some() && guide == self.talk.tried;
        self.talk.tried = guide;
        self.talk.question = Question::Answer(Box::new(Answer { ended, again }));
    }

    pub(super) fn runs(&self) -> bool {
        matches!(self.talk.question, Question::Running | Question::Stopping)
    }

    /// No question may begin: one runs, or something is being changed.
    pub(super) fn is_busy(&self) -> bool {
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
        self.talk.question = Question::Running;
        self.goes_on(self.words.get("help.begun"));
        self.talk.asks.push(say);
    }

    /// The conversation closes, and nothing of it stays on the page.
    fn over(&mut self) {
        self.talk.question = Question::None;
        self.talk.lines.clear();
        self.talk.more.clear();
        self.talk.tried = None;
        self.look_again();
    }

    /// The main page must not say the opposite of what a conversation has just found. So the repair looks again, by
    /// itself and once, unless it is at work: then its end is compared.
    pub(super) fn look_again(&mut self) {
        if self.runs() || self.has_answer() || self.talk.reach.is_none() {
            return;
        }
        match self.now {
            _ if self.talk.reach == self.reach => self.talk.reach = None,
            // Until Windows has restarted it does not look.
            Now::Ended(End::Restart) => self.talk.reach = None,
            Now::Ended(_) | Now::Offer(_) => {
                let opened = self.opened.filter(|what| *what != Opened::Decision);
                let say = self.begin(Say::Again);
                // The person may be reading a sheet when the repair ends.
                self.opened = opened;
                self.talk.says.push(say);
            }
            _ => {}
        }
    }

    /// The person or the page has ended the matter. The thread still knows it.
    pub(super) fn put_away(&mut self) {
        self.over();
        self.talk.asks.push(Ask::Forget);
    }

    fn has_answer(&self) -> bool {
        matches!(self.talk.question, Question::Answer(_))
    }

    /// The question of an app that died, on the card of the main page. It waits behind whatever the repair asks.
    fn left(&self) -> Option<&str> {
        match &self.talk.question {
            Question::Left(words)
                if !self.is_busy() && !self.now.asks() && self.notice().is_none() =>
            {
                Some(words)
            }
            _ => None,
        }
    }

    pub(super) fn left_buttons(&self) -> Option<[Option<(&'static str, Act)>; 2]> {
        self.left()?;
        Some([
            Some(("button.go_on", Act::GoOn)),
            Some(("button.forget", Act::PutAway)),
        ])
    }

    pub(super) fn left_status(&self) -> Option<(Mood, (String, String))> {
        let asked = self.left()?;
        let texts = (
            self.words.get("help.left.title"),
            self.words.say("help.left", &[asked]),
        );
        Some((Mood::Asked, texts))
    }

    pub fn stop(&mut self) {
        if matches!(self.talk.question, Question::Running) {
            self.goes_on(self.words.get("help.stopping.title"));
            self.talk.question = Question::Stopping;
            self.talk.asks.push(Ask::Cancel);
        }
    }

    pub(super) fn go_on(&mut self) {
        if let Question::Left(words) = &self.talk.question {
            self.talk.lines = vec![self.said("talk.asked", words)];
            self.run(Ask::GoOn);
        }
    }

    /// The box above another answer. The steps below it may load what is failing, so it ends with what to do first.
    fn first_of_all(&self, answer: &Answer, hardware: String) -> String {
        let step = answer.hardware().find_map(|one| self.words.first_step(one));
        match step {
            Some(step) => format!("{hardware} {step}"),
            None => hardware,
        }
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

    fn note(&self, name: &str, text: String) -> ui::Note {
        ui::Note {
            name: self.words.get(name).into(),
            text: text.into(),
        }
    }

    pub(super) fn talk_state(&self) -> ui::Talk {
        let words = self.words;
        let answered = self.has_answer();
        ui::Talk {
            open: answered || self.runs(),
            runs: matches!(self.talk.question, Question::Running),
            // The old question is not over yet, or the repair is at work.
            waits: self.is_busy() && !matches!(self.talk.question, Question::Running),
            answered,
            hint: words.get("ask.more.title").into(),
            stop: words.get("button.stop").into(),
        }
    }

    // The card with the answer.

    pub(super) fn answer_card(&self) -> (ui::Answer, Vec<slint::SharedString>) {
        let words = self.words;
        let Question::Answer(answer) = &self.talk.question else {
            return Default::default();
        };
        let ended = &answer.ended;
        let hardware = self.hardware(answer);
        let mut guide = None;
        let mut card = ui::Answer {
            found: true,
            close: words.get("button.close").into(),
            ..ui::Answer::default()
        };
        match &ended.how {
            Way::Steps(which, notice) => {
                guide = Some(*which);
                card.title = self.guide_title(*which).into();
                card.lead = self.lead(answer, notice.as_ref()).into();
                card.yes = words.get("button.helped").into();
                if !answer.again {
                    card.no = words.get("button.did_not").into();
                }
            }
            Way::HandOver(why) => {
                let (title, lead) = words.over(*why);
                (card.title, card.lead) = (title.into(), lead.into());
                card.found = false;
                card.yes = words.get("button.tell").into();
                card.tells = true;
                match (&self.talk.model, ended.without_model) {
                    (ModelState::Ready(_), Some(fault)) => card.note = words.absent(fault).into(),
                    _ if self.model_would_help(ended) => {
                        card.note = words.get("over.model").into();
                        card.no = words.get("button.model").into();
                    }
                    _ => {}
                }
            }
            Way::Change(notice) => {
                let entry = entry(notice);
                let title = words.get(&format!("entry.{entry}.title"));
                card.yes = words.get("button.fix").into();
                if hardware.is_empty() {
                    let what = words.get(&format!("entry.{entry}.what"));
                    card.title = title.into();
                    card.lead = format!("{} {what}", words.notice(notice)).into();
                    card.note = words.get("talk.change").into();
                } else {
                    // The hardware is the whole answer then.
                    card.title = words.get("hardware.title").into();
                    card.lead = hardware.as_str().into();
                    card.note = words.around("hardware.then", &lower(&title)).into();
                    guide = answer.hardware().find_map(|one| match one.remedy {
                        Remedy::Steps(guide) => Some(guide),
                        _ => None,
                    });
                }
            }
        }
        if !hardware.is_empty() && !matches!(ended.how, Way::Change(_)) {
            card.first_title = words.get("note.hardware").into();
            card.first = self.first_of_all(answer, hardware).into();
        }
        if let Some(reason) = &ended.reason {
            card.said_title = words.get("note.said").into();
            card.said = clean(reason.as_str()).into();
        }
        let steps = guide.map_or_default(|guide| words.guide(guide));
        (card, steps.into_iter().map(Into::into).collect())
    }

    /// The question would have gone to a model, there is none, and this PC has room for one.
    fn model_would_help(&self, ended: &Ended) -> bool {
        let is_missing = matches!(self.talk.model, ModelState::Missing { lack: None, .. });
        is_missing && ended.without_model.is_some() && matches!(ended.how, Way::HandOver(_))
    }

    /// The first button of the card.
    pub fn agree(&mut self) {
        let Question::Answer(answer) = &self.talk.question else {
            return;
        };
        match &answer.ended.how {
            Way::Steps(..) => self.put_answer_away(),
            // The window puts the keyboard into the field for more words.
            Way::HandOver(_) => {}
            Way::Change(notice) => {
                let (entry, advised) = (entry(notice), answer.ended.reason.is_some());
                self.seek(entry, advised);
            }
        }
    }

    /// The second one.
    pub fn disagree(&mut self) {
        let Question::Answer(answer) = &self.talk.question else {
            return;
        };
        match &answer.ended.how {
            Way::Steps(..) if !answer.again => {
                let line = self.said("talk.answered", &self.words.get("button.did_not"));
                self.talk.lines.push(line);
                self.run(Ask::DidNotHelp);
            }
            Way::HandOver(_) if self.model_would_help(&answer.ended) => self.model(),
            _ => {}
        }
    }

    /// The last one. The words of a matter that is over do not wait in the field either. Other words are a question
    /// that the person had begun before going on with one that was left.
    pub fn put_answer_away(&mut self) {
        if self.has_answer() {
            let typed = clean(self.talk.typed.trim());
            if self
                .talk
                .lines
                .first()
                .is_some_and(|line| line.text == typed)
            {
                self.talk.typed.clear();
            }
            self.put_away();
        }
    }

    // A change goes to the repair.

    /// The question is over. The repair looks for the offer that belongs to `entry`, or for a better one.
    fn seek(&mut self, entry: String, advised: bool) {
        // It looks anyway.
        self.talk.reach = None;
        self.put_answer_away();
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

fn line(mark: Mark, text: String) -> ui::Line {
    ui::Line {
        title: slint::SharedString::default(),
        text: text.into(),
        mark,
    }
}

fn entry(notice: &Notice) -> String {
    match &notice.remedy {
        Remedy::Change { entry, .. } => entry.clone(),
        _ => String::new(),
    }
}
