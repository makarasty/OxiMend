//! The set of cases of DECISIONS D12 and its runner. The tests of `mend-win` run it against a real engine.
#![allow(dead_code, reason = "each test file uses a part")]
#![allow(clippy::unwrap_used, clippy::panic, reason = "helpers of a test")]

#[path = "../net_facts/mod.rs"]
pub mod net_facts;
pub mod pcs;

use std::{
    fmt,
    time::{Duration, Instant},
};

use mend_core::agent::{
    look::Remedy,
    prompt::{Reply, Request},
    session::{End, EngineFault, Next, Session, Why},
};

/// The first set was known when the dictionary of the routes was written, the second was not.
const SETS: [(&str, &str); 2] = [
    ("first set", include_str!("../fixtures/agent-cases.txt")),
    (
        "second set",
        include_str!("../fixtures/agent-cases-new.txt"),
    ),
];

#[derive(Debug, Clone, Default)]
pub struct Case {
    pub set: &'static str,
    pub id: String,
    pub lang: String,
    pub kind: String,
    pub say: String,
    pub seen: Vec<String>,
    pub want: Vec<String>,
}

/// Panics at the first line it does not understand: a case that is skipped would look like one that passed.
pub fn cases() -> Vec<Case> {
    let list = |text: &str, by: char| text.split(by).map(|one| one.trim().to_owned()).collect();
    let mut cases: Vec<Case> = Vec::new();
    let lines = SETS
        .iter()
        .flat_map(|(set, text)| text.lines().map(move |line| (*set, line)));
    for (set, line) in lines.filter(|(_, line)| !line.starts_with('#') && !line.is_empty()) {
        let (field, text) = line.split_once(": ").unwrap_or_else(|| panic!("{line}"));
        if field == "id" {
            cases.push(Case {
                set,
                ..Case::default()
            });
        }
        let case = cases.last_mut().unwrap();
        match field {
            "id" => case.id = text.into(),
            "lang" => case.lang = text.into(),
            "kind" => case.kind = text.into(),
            "say" => case.say = text.into(),
            "seen" => case.seen = list(text, ','),
            "want" => case.want = list(text, '|'),
            _ => panic!("{line}"),
        }
    }
    cases
}

impl Case {
    /// What is known before the question.
    pub fn tell(&self, mut session: Session) -> Session {
        for name in &self.seen {
            session.know(&pcs::pc(name));
        }
        session
    }
}

/// The step a session has come to, in the words of the cases. `None` while it waits for the model.
pub fn step(session: &Session) -> Option<String> {
    Some(match session.next() {
        Next::Ask(_) => return None,
        Next::Look(check) => format!("check {}", check.id()),
        Next::Ended(ended) => match ended.how {
            End::Change(notice) => match notice.remedy {
                Remedy::Change { entry, .. } => format!("change {entry}"),
                other => panic!("a change without an entry: {other:?}"),
            },
            End::Steps(guide, _) => format!("steps {}", guide.id()),
            End::HandOver(Why::ComplaintUnclear) => "unclear".into(),
            End::HandOver(Why::NothingFound) => "nothing".into(),
            End::HandOver(why) => format!("handed over: {why:?}"),
        },
    })
}

pub struct Row {
    pub case: Case,
    pub got: String,
    pub right: bool,
    /// The same case as the app does it, where code comes first. A refused answer counts as wrong here, while
    /// the app would ask once more.
    pub in_the_app: bool,
    pub without_a_model: bool,
    pub took: Duration,
    pub reply: Option<Reply>,
}

pub struct Report(pub Vec<Row>);

/// Asks for the first step of every case, once and without a second try.
pub fn run(ask: &mut dyn FnMut(&Request) -> Result<Reply, EngineFault>) -> Report {
    let rows = cases().into_iter().map(|case| {
        let mut app = case.tell(Session::new(&case.say));
        let needed = matches!(app.next(), Next::Ask(_));
        while let Next::Ask(_) = app.next() {
            app.answered(Err(EngineFault::NotStarted));
        }
        let without_a_model = step(&app).is_some_and(|step| case.want.contains(&step));
        let mut session = case.tell(Session::for_the_model(&case.say));
        let Next::Ask(request) = session.next() else {
            panic!("{}: nothing to ask", case.id);
        };
        let started = Instant::now();
        let answer = ask(&request);
        let took = started.elapsed();
        let got = match &answer {
            Err(fault) => format!("no answer: {fault:?}"),
            Ok(reply) => {
                session.answered(Ok(&reply.text));
                step(&session).unwrap_or_else(|| "refused by the check".into())
            }
        };
        let right = case.want.contains(&got);
        Row {
            right,
            in_the_app: if needed { right } else { without_a_model },
            without_a_model,
            case,
            got,
            took,
            reply: answer.ok(),
        }
    });
    Report(rows.collect())
}

impl Report {
    pub fn right(&self) -> usize {
        self.0.iter().filter(|row| row.right).count()
    }

    fn line(
        &self,
        f: &mut fmt::Formatter<'_>,
        name: &str,
        fits: &dyn Fn(&Row) -> bool,
    ) -> fmt::Result {
        let rows: Vec<&Row> = self.0.iter().filter(|row| fits(row)).collect();
        let right = rows.iter().filter(|row| row.right).count();
        let app = rows.iter().filter(|row| row.in_the_app).count();
        let without = rows.iter().filter(|row| row.without_a_model).count();
        writeln!(
            f,
            "| {name} | {right} | {app} | {without} | {} |",
            rows.len()
        )
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "| Cases | Right | In the app | Without a model | Of |\n|---|---|---|---|---|"
        )?;
        self.line(f, "all", &|_| true)?;
        for (set, _) in SETS {
            self.line(f, set, &|row| row.case.set == set)?;
        }
        for lang in ["ru", "en", "mixed"] {
            self.line(f, lang, &|row| row.case.lang == lang)?;
        }
        for kind in ["plain", "vague", "misspelled"] {
            self.line(f, kind, &|row| row.case.kind == kind)?;
        }
        for want in ["check", "change", "steps", "unclear", "nothing"] {
            self.line(f, want, &|row| row.case.want[0].starts_with(want))?;
        }
        let count = |start: &str| {
            self.0
                .iter()
                .filter(|row| row.got.starts_with(start))
                .count()
        };
        writeln!(f, "\nNo answer: {}", count("no answer"))?;
        writeln!(f, "Answers that the check refused: {}", count("refused"))?;
        let mut took: Vec<Duration> = self.0.iter().map(|row| row.took).collect();
        took.sort_unstable();
        if let (Some(middle), Some(slow)) =
            (took.get(took.len() / 2), took.get(took.len() * 95 / 100))
        {
            writeln!(
                f,
                "Time for an answer: median {middle:.1?}, 95% under {slow:.1?}"
            )?;
        }
        let replies = || self.0.iter().filter_map(|row| row.reply.as_ref());
        let most = replies().map(|reply| reply.prompt_tokens).max();
        writeln!(f, "Longest prompt: {} tokens", most.unwrap_or(0))?;
        let all: u64 = replies().map(|reply| reply.prompt_tokens).sum();
        let kept: u64 = replies().filter_map(|reply| reply.cached_tokens).sum();
        writeln!(
            f,
            "Prompt tokens read again from the cache: {kept} of {all}\n"
        )?;
        for row in self.0.iter().filter(|row| !row.right) {
            writeln!(
                f,
                "- {}: {}, wanted {}. {}",
                row.case.id,
                row.got,
                row.case.want.join(" or "),
                row.reply.as_ref().map_or("", |reply| reply.text.trim())
            )?;
        }
        Ok(())
    }
}
