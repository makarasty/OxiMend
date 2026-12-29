//! Questions, answers and the model. The answers come from real sessions over made-up computers.

use mend_core::{
    agent::{
        look::{Looked, Notice, Outcome, Remedy as Advice},
        model::{LARGE, Lack, SMALL},
        session::{End as Way, Ended, EngineFault, Next, Session},
    },
    probe::drive::Health,
};
use mend_win::{
    help::{Event as Said, ModelState, Say as Ask},
    model::Fault as ModelFault,
};

use super::*;

mod readme;

#[path = "../../../core/tests/net_facts/mod.rs"]
mod net_facts;
#[path = "../../../core/tests/agent_support/pcs.rs"]
#[allow(dead_code, reason = "the tests of the core use the rest")]
mod pcs;

/// Every name that `agent::look` gives to what it notices outside of the network.
pub const NOTICES: [&str; 15] = [
    "drive_failing",
    "drive_worn",
    "drive_errors",
    "disk_full",
    "memory_full",
    "graphics_problem",
    "graphics_basic_driver",
    "graphics_reset",
    "graphics_driver_failed",
    "hardware_fault",
    "program_crash",
    "throttling",
    "saving_mode",
    "hidden_startup_entry",
    "many_startup_programs",
];

fn healthy(check: Check) -> Looked {
    pcs::pc(match check {
        Check::Network => "net_ok",
        Check::Drives => "drives_ok",
        Check::DiskSpace => "space_ok",
        Check::Memory => "memory_ok",
        Check::Graphics => "graphics_ok",
        Check::HardwareEvents => "hw_none",
        Check::Processor => "cpu_ok",
        Check::Startup => "startup_few",
        Check::SystemLog => "syslog_quiet",
        Check::ApplicationLog => "applog_quiet",
    })
}

/// What `mend_win::help` tells of a check.
fn told(looked: &Looked) -> Said {
    (&looked.read()).into()
}

/// A session on a computer where only `wrong` is wrong, with these answers of a model. After the last one the
/// engine does not start. Gives its checks and its end.
fn play(words: &str, wrong: &[Looked], answers: &[&str]) -> (Vec<Said>, Ended) {
    let mut session = Session::new(words);
    let mut answers = answers.iter();
    let mut said = Vec::new();
    loop {
        match session.next() {
            Next::Ended(ended) => return (said, ended),
            Next::Look(check) => {
                let looked = wrong.iter().find(|one| one.check() == check).cloned();
                let looked = looked.unwrap_or_else(|| healthy(check));
                said.push(Said::Looking(check));
                said.push(told(&looked));
                assert!(session.looked(&looked));
            }
            Next::Ask(_) => {
                said.push(Said::Thinking);
                session.answered(answers.next().copied().ok_or(EngineFault::NotStarted));
            }
        }
    }
}

fn end(words: &str, wrong: &[&str], answers: &[&str]) -> Ended {
    let wrong: Vec<_> = wrong.iter().map(|name| pcs::pc(name)).collect();
    play(words, &wrong, answers).1
}

/// The page hears a whole session.
fn talk(page: &mut Page, words: &str, wrong: &[Looked], answers: &[&str]) {
    let (said, ended) = play(words, wrong, answers);
    for one in said {
        page.answer(one);
    }
    page.answer(Said::Ended(ended));
}

fn full_disk() -> Ended {
    end("the disk is full", &["space_full"], &[])
}

fn dead_proxy() -> Ended {
    end("no internet", &["net_dead_proxy"], &[])
}

/// What the model says when it advises to look for the sound.
const SOUND: &str = r#"{"reason":"The headphones are silent and nothing is wrong with the computer, so the output may be another device.","tool":"propose_manual_steps","what":"check_sound"}"#;

/// The page after a question that was asked and not answered yet.
fn asked(mut page: Page, words: &str) -> Page {
    page.typed(words);
    page.enter();
    assert_eq!(page.take_asks(), [Ask::Ask(words.into())]);
    page
}

fn missing(here: u64, lack: Option<Lack>) -> Said {
    Said::Model(ModelState::Missing {
        model: &LARGE,
        here,
        lack,
    })
}

const GB: u64 = 1 << 30;

/// What a person says, and what a model says about it.
fn text(language: Language, key: &str) -> &'static str {
    let texts = match language {
        Language::En => include_str!("fixtures/talk.en.txt"),
        Language::Ru => include_str!("fixtures/talk.ru.txt"),
    };
    let mut lines = texts.lines().filter_map(|line| line.split_once('|'));
    lines.find(|(name, _)| *name == key).unwrap().1
}

/// An answer of the model with a reason of `text`.
fn model_says(language: Language, reason: &str, tool: &str, what: &str) -> String {
    let reason = text(language, reason);
    format!(r#"{{"reason":"{reason}","tool":"{tool}","what":"{what}"}}"#)
}

#[allow(clippy::too_many_lines, reason = "a list")]
pub fn states(language: Language) -> Vec<(&'static str, Page)> {
    let rests = || {
        let mut page = after(language, works());
        page.hear(Event::Ended(End::Works));
        page
    };
    let ask = |mut page: Page, key: &str| {
        page.answer(Said::Model(ModelState::Ready(&LARGE)));
        asked(page, text(language, key))
    };
    let answered = |mut page: Page, key: &str, wrong: &[Looked], answers: &[&str]| {
        page = asked(page, text(language, key));
        talk(&mut page, text(language, key), wrong, answers);
        page
    };
    // A nearly full drive, as the checks see it.
    let full = || {
        let mut page = rests();
        page.learn(Computer::Disks(Answer::Data(vec![Disk {
            root: "C:\\".into(),
            system: true,
            space: Answer::Data(Space {
                total_bytes: 476 * GB,
                free_bytes: 5 * GB,
            }),
        }])));
        page
    };
    let pc = pcs::pc;
    let mut all = Vec::new();

    let mut typed = after(language, offered());
    typed.typed(text(language, "slow"));
    all.push(("ask-typed", typed));

    let mut looking = ask(full(), "slow");
    let (said, _) = play(text(language, "slow"), &[pc("space_full")], &[]);
    for one in said.into_iter().take(5) {
        looking.answer(one);
    }
    all.push(("ask-looking", looking));
    let mut thinking = ask(rests(), "sound");
    thinking.answer(Said::Thinking);
    all.push(("ask-thinking", thinking));
    let mut stopping = ask(rests(), "slow");
    stopping.answer(Said::Looking(Check::Memory));
    stopping.stop();
    all.push(("ask-stopping", stopping));

    let steps = || answered(full(), "slow", &[pc("space_full")], &[]);
    all.push(("ask-steps", steps()));
    let mut again = steps();
    again.disagree();
    talk(&mut again, text(language, "slow"), &[pc("space_full")], &[]);
    all.push(("ask-steps-again", again));
    all.push((
        "ask-drive",
        answered(rests(), "drive", &[pc("drive_failing")], &[]),
    ));

    // Without administrator rights Windows tells nothing about most drives, and an idle processor tells little.
    let Looked::Processor(facts, plan) = pc("cpu_ok") else {
        panic!("not the processor");
    };
    let Answer::Data(mut facts) = *facts else {
        panic!("not read");
    };
    facts.load_percent = Answer::Data(4);
    let idle = Looked::Processor(Box::new(Answer::Data(facts)), plan);
    let dark = || [Looked::Drives(Answer::AccessDenied), idle.clone()];
    all.push(("ask-nothing", answered(rests(), "slow", &dark(), &[])));
    let mut no_model = rests();
    no_model.answer(missing(0, None));
    all.push(("ask-no-model", answered(no_model, "sound", &[], &[])));
    let mut more = answered(rests(), "slow", &dark(), &[]);
    more.typed_more(text(language, "more"));
    all.push(("ask-more-typed", more));
    let mut more = answered(rests(), "slow", &dark(), &[]);
    more.typed_more(text(language, "more"));
    more.enter_more();
    talk(
        &mut more,
        text(language, "slow"),
        &[pc("startup_many")],
        &[],
    );
    all.push(("ask-more", more));

    let say = |reason, tool, what| model_says(language, reason, tool, what);
    let by_model = [
        say("reason.check", "check", "system_log"),
        say("reason.sound", "propose_manual_steps", "check_sound"),
    ];
    let by_model: Vec<_> = by_model.iter().map(String::as_str).collect();
    let mut sound = rests();
    sound.answer(Said::Model(ModelState::Ready(&LARGE)));
    all.push(("ask-model-said", answered(sound, "sound", &[], &by_model)));
    let sound = || play(text(language, "sound"), &[], &by_model).1;

    let failing = end("my hard drive is clicking", &["drive_failing"], &[]);
    let change = |page: Page, reason, hardware| {
        let mut page = asked(page, text(language, "internet"));
        page.answer(told(&pc("net_dead_proxy")));
        let mut ended = dead_proxy();
        (ended.reason, ended.hardware) = (reason, hardware);
        page.answer(Said::Ended(ended));
        page
    };
    let hardware = || failing.hardware.clone();
    let offers = || after(language, offered());
    let proxy = say("reason.proxy", "propose_manual_steps", "check_sound");
    let proxy = end(text(language, "sound"), &[], &[&proxy]);
    // The internet worked when the page was opened. The check of the conversation knows better.
    all.push(("ask-change", change(rests(), proxy.reason, Vec::new())));
    all.push(("ask-hardware-change", change(offers(), None, hardware())));
    let mut both = asked(full(), text(language, "slow"));
    both.answer(told(&pc("drive_failing")));
    both.answer(told(&pc("space_full")));
    both.answer(Said::Ended(Ended {
        hardware: hardware(),
        ..full_disk()
    }));
    all.push(("ask-hardware", both));

    // The longest that can be said, with everything wrong.
    let mut long = ask(full(), "long");
    for name in ["memory_full", "drive_failing", "space_full", "cpu_hot"] {
        long.answer(told(&pc(name)));
    }
    long.answer(told(&pc("startup_many")));
    let mut ended = sound();
    ended.how = Way::Steps(longest(language), None);
    ended.hardware = hardware();
    long.answer(Said::Ended(ended));
    all.push(("ask-long", long));

    // Nothing about the computer could be read.
    let mut dark = Page::new(Words(language));
    dark.learn(Computer::Memory(Answer::Timeout));
    dark.learn(Computer::Disks(Answer::Timeout));
    dark.learn(Computer::Cores(Answer::Timeout));
    dark.learn(Computer::Gpus(Answer::Timeout));
    dark.learn(Computer::Power(Answer::Timeout));
    dark.hear(found(Reach::Unknown, Vec::new()));
    let unread = [
        Looked::Memory(Answer::Timeout),
        Looked::Drives(Answer::AccessDenied),
        Looked::DiskSpace(Answer::Timeout),
        Looked::Processor(Box::new(Answer::Unsupported), Answer::Timeout),
        Looked::Startup(Answer::AccessDenied),
    ];
    all.push(("ask-unread", answered(dark, "slow", &unread, &[])));

    let mut about = steps();
    about.about();
    all.push(("ask-about", about));

    let mut left = rests();
    let words = Session::new(text(language, "slow")).complaint().clone();
    left.answer(Said::Left(words));
    all.push(("ask-left", left));

    for (name, said) in [
        ("model-offer", missing(0, None)),
        ("model-part", missing(1_300_000_000, None)),
        ("model-lack", missing(0, Some(Lack::Memory(6 * GB / 5)))),
        (
            "model-fetching",
            Said::Model(ModelState::Fetching {
                model: &LARGE,
                here: 640_000_000,
            }),
        ),
        ("model-checking", Said::Model(ModelState::Checking)),
        ("model-trying", Said::Model(ModelState::Trying(&LARGE))),
        ("model-ready", Said::Model(ModelState::Ready(&LARGE))),
        (
            "model-fault",
            Said::Model(ModelState::Fault(ModelFault::Network(12030))),
        ),
    ] {
        let mut page = rests();
        page.answer(said);
        page.model();
        all.push((name, page));
    }
    all
}

fn longest(language: Language) -> Guide {
    let length = |guide: &Guide| Words(language).guide(*guide).concat().chars().count();
    Guide::ALL.iter().copied().max_by_key(length).unwrap()
}

/// The card of each guide.
pub fn guides(language: Language) -> impl Iterator<Item = (String, Page)> {
    Guide::ALL.iter().map(move |guide| {
        let mut ended = full_disk();
        ended.how = Way::Steps(*guide, None);
        let mut page = asked(after(language, works()), "help");
        page.answer(Said::Ended(ended));
        (format!("guide-{}", guide.id()), page)
    })
}

fn idle() -> Page {
    let mut page = after(Language::En, works());
    page.hear(Event::Ended(End::Works));
    page
}

/// The lines of the conversation: who says it, or the mark.
fn lines(page: &Page) -> Vec<(String, String)> {
    let lines = page.view().lines;
    let who = |line: &ui::Line| match line.mark {
        _ if !line.title.is_empty() => line.title.to_string(),
        ui::Mark::Waiting => "now".into(),
        ui::Mark::Good => "good".into(),
        ui::Mark::Bad => "bad".into(),
        ui::Mark::Unknown => "?".into(),
    };
    let lines = lines.iter().map(|line| (who(line), line.text.to_string()));
    lines.collect()
}

fn last(page: &Page) -> (String, String) {
    lines(page).pop().unwrap()
}

#[test]
fn one_question_at_a_time_and_a_stop_ends_it() {
    let mut page = idle();
    page.typed("  \t ");
    page.enter();
    assert!(page.take_asks().is_empty(), "nothing was asked");
    assert!(!page.view().talk.open);

    let mut page = asked(page, "the disk is full");
    let talk = page.view().talk;
    assert!(talk.open && talk.runs && !talk.answered);
    assert_eq!(last(&page), ("now".into(), "One moment.".into()));
    page.enter();
    page.typed_more("more");
    page.enter_more();
    assert!(page.take_asks().is_empty(), "one is running");
    page.typed_more("");
    page.answer(Said::Looking(Check::DiskSpace));
    let looking = "Looking at free space on the drives. Nothing is being changed.";
    assert_eq!(
        lines(&page),
        [
            ("You asked".into(), "the disk is full".into()),
            ("now".into(), looking.into())
        ]
    );
    page.stop();
    assert_eq!(page.take_asks(), [Ask::Cancel]);
    let talk = page.view().talk;
    assert!(talk.open && !talk.runs && talk.waits);
    page.stop();
    page.enter();
    assert!(page.take_asks().is_empty(), "the old one is not over yet");
    // The thread had begun it before it heard of the stop.
    page.answer(Said::Looking(Check::Memory));
    assert_eq!(last(&page), ("now".into(), "Stopping".into()));
    // The answer was faster than the stop. Nobody wants it any more.
    page.answer(Said::Ended(full_disk()));
    assert_eq!(page.take_asks(), [Ask::Forget]);
    let view = page.view();
    assert!(!view.talk.open && !view.question.busy && view.lines.is_empty());
    assert_eq!(view.status.title, "The internet works");
    assert_eq!(
        view.typed, "the disk is full",
        "the words stay to be mended"
    );

    let mut page = asked(page, "the disk is full");
    page.stop();
    page.answer(Said::Stopped);
    assert!(!page.view().talk.open);
}

#[test]
fn a_question_has_at_most_500_characters() {
    let mut page = idle();
    page.typed(&"\u{44f}".repeat(600));
    page.typed_more(&"\u{44f}".repeat(600));
    assert_eq!(page.view().typed.chars().count(), 500);
    assert_eq!(page.view().more.chars().count(), 500);
}

/// The result takes the place of what ran, so nothing that stands there moves.
#[test]
fn every_check_leaves_one_line_with_its_result() {
    let mut page = asked(idle(), "my pc is so slow");
    let wrong = [
        Looked::Drives(Answer::AccessDenied),
        pcs::pc("space_full"),
        pcs::pc("startup_many"),
    ];
    let (said, _) = play("my pc is so slow", &wrong, &[]);
    let mut before = lines(&page);
    for one in said {
        let looks = matches!(one, Said::Looking(_));
        page.answer(one);
        let now = lines(&page);
        let same = before.iter().filter(|line| line.0 != "now").count();
        assert_eq!(now[..same], before[..same]);
        assert_eq!(now.len(), same + 1);
        assert_eq!(now[same].0 == "now", looks);
        before = now;
    }
    let texts: Vec<_> = before
        .iter()
        .map(|(who, text)| (who.as_str(), text.as_str()))
        .collect();
    assert_eq!(
        texts,
        [
            ("You asked", "my pc is so slow"),
            ("good", "Free memory: enough"),
            (
                "?",
                "Health of the drives: Windows did not allow it to look"
            ),
            ("bad", "Free space on the drives: almost none left"),
            ("good", "Processor: does not slow down"),
            ("bad", "Programs that start with Windows: a lot of them"),
        ]
    );
    // They stay with the answer.
    page.answer(Said::Ended(full_disk()));
    assert_eq!(lines(&page), before);
}

/// "Fine" is said of a check that was read whole, and of no other.
#[test]
fn no_check_reads_as_fine_when_it_was_not_read() {
    for language in [Language::En, Language::Ru] {
        let words = Words(language);
        for &check in Check::ALL {
            let name = words.get(&format!("check.{}", check.id()));
            let good = words.result(check, Outcome::Good, "data", &[]);
            assert!(good.starts_with(&name), "{good}");
            for status in [
                "partial",
                "access_denied",
                "timeout",
                "unsupported",
                "failed",
            ] {
                let text = words.result(check, Outcome::Unread, status, &[]);
                assert!(text.starts_with(&name) && text != good, "{text}");
                assert!(!text.contains("answer."), "{text}");
            }
        }
        for name in pcs::NAMES {
            let seen = pcs::pc(name).read();
            let outcome = seen.outcome;
            let text = words.result(seen.check, outcome, &seen.status, &seen.notices);
            let other = words.get("brief.other");
            assert!(!text.contains(&other), "{name}: {text}");
            assert!(!text.contains("check.") && !text.contains('{'), "{text}");
            if outcome == Outcome::Noticed {
                let part = words.result(seen.check, outcome, "partial", &seen.notices);
                assert!(part.len() > text.len(), "{part}");
            }
        }
    }
}

#[test]
fn the_model_has_a_line_while_it_thinks() {
    let mut page = asked(idle(), "my headphones are silent");
    let begun = lines(&page);
    page.answer(Said::Thinking);
    assert_eq!(lines(&page), begun, "without a model nobody thinks");

    page.answer(Said::Model(ModelState::Ready(&LARGE)));
    page.answer(Said::Thinking);
    let (who, text) = last(&page);
    assert!(who == "now" && text.contains("a few minutes"), "{text}");
    page.answer(Said::Looking(Check::SystemLog));
    assert!(last(&page).1.starts_with("Looking at"));
    page.answer(told(&healthy(Check::SystemLog)));
    page.answer(Said::Thinking);
    page.answer(Said::Ended(end("my headphones are silent", &[], &[SOUND])));
    assert_eq!(
        lines(&page),
        [
            ("You asked".into(), "my headphones are silent".into()),
            ("good".into(), "Errors of Windows: none found".into())
        ]
    );
}

#[test]
fn an_answer_stands_below_the_checks() {
    let mut page = asked(idle(), "the disk is full");
    talk(&mut page, "the disk is full", &[pcs::pc("space_full")], &[]);
    let view = page.view();
    assert!(view.sheet.is_none() && view.talk.answered && !view.talk.runs);
    let card = view.answer;
    assert_eq!(card.title, "Free up space on the drive");
    assert_eq!(
        card.lead,
        "Almost no free space is left on the drive (C:\\)."
    );
    assert_eq!(view.steps.len(), 4);
    assert_eq!(card.said, "", "no model took part");
    assert_eq!(
        (&*card.yes, &*card.no, &*card.close),
        ("It helped", "It did not help", "Close")
    );
    page.put_answer_away();
    assert_eq!(page.take_asks(), [Ask::Forget]);
    let view = page.view();
    assert!(!view.talk.open && view.lines.is_empty());
    assert_eq!(view.status.title, "The internet works");
    assert_eq!(view.typed, "", "the matter is over");

    // An open sheet stays, and the answer is behind it.
    let mut page = asked(idle(), "the disk is full");
    page.about();
    page.answer(Said::Ended(full_disk()));
    let view = page.view();
    assert!(view.sheet.unwrap().about && view.talk.answered);
    page.close();
    assert!(page.view().talk.answered);
}

#[test]
fn steps_help_or_lead_to_a_new_look() {
    let answered = || {
        let mut page = asked(idle(), "the disk is full");
        page.answer(Said::Ended(full_disk()));
        page
    };
    let mut page = answered();
    page.agree();
    assert_eq!(page.take_asks(), [Ask::Forget]);
    assert!(!page.view().talk.open);

    let mut page = answered();
    page.disagree();
    assert_eq!(page.take_asks(), [Ask::DidNotHelp]);
    let view = page.view();
    assert!(view.talk.runs && view.answer.title.is_empty() && view.steps.is_empty());
    assert_eq!(
        lines(&page)[1],
        ("Your answer".into(), "It did not help".into())
    );
    // The drive is still full. The same steps in the same words would send the person round in a circle.
    page.answer(Said::Ended(full_disk()));
    let card = page.view().answer;
    assert!(card.lead.starts_with("The check shows the same"));
    assert_eq!(card.no, "");
    page.disagree();
    assert!(page.take_asks().is_empty() && page.view().talk.answered);
}

/// The answer names a change, and only the repair offers one. Until the yes on its sheet nothing is agreed to.
#[test]
fn a_change_goes_to_the_repair() {
    let title = "Turn off the proxy server";
    let opened = |page: &Page| page.view().sheet.map(|sheet| sheet.title);
    let answer = |mut page: Page| {
        page.answer(Said::Ended(dead_proxy()));
        page
    };

    // The offer is there already. Before the button nothing happens.
    let page = asked(after(Language::En, offered()), "no internet");
    let mut page = answer(page);
    let card = page.view().answer;
    assert_eq!(card.title, title);
    assert!(card.lead.starts_with("Sites do not open."), "{}", card.lead);
    assert_eq!(card.yes, "Look at the repair");
    assert!(opened(&page).is_none() && page.take_asks().is_empty());
    page.agree();
    assert_eq!(opened(&page).as_deref(), Some(title));
    assert!(!page.view().talk.open);
    assert_eq!(page.take_asks(), [Ask::Forget]);
    assert!(page.take_says().is_empty(), "nothing is said");

    // The repair rests and knows the cause.
    let mut page = after(Language::En, broken(vec![proxy_leftover()]));
    page.hear(Event::Ended(End::Explained));
    let mut page = answer(asked(page, "no internet"));
    assert!(page.take_says().is_empty(), "nothing is said");
    page.agree();
    assert_eq!(page.take_says(), [Say::Pick(fix("user_proxy_off"))]);
    assert!(opened(&page).is_none());
    page.hear(proxy_offer());
    assert_eq!(opened(&page).as_deref(), Some(title));

    // It knew nothing of it, so it looks again, once.
    let mut page = answer(asked(idle(), "no internet"));
    page.agree();
    assert_eq!(page.take_says(), [Say::Again]);
    hear_all(&mut page, broken(vec![proxy_leftover()]));
    page.hear(Event::Ended(End::Explained));
    assert!(page.take_says().is_empty(), "nothing is said");

    // It is still looking.
    let page = after(Language::En, facts(Https::CannotConnect));
    let mut page = answer(asked(page, "no internet"));
    page.agree();
    assert!(page.take_says().is_empty() && opened(&page).is_none());
    hear_all(&mut page, offered());
    assert_eq!(opened(&page).as_deref(), Some(title));

    // Another question was asked meanwhile, and its answer stays.
    let page = after(Language::En, facts(Https::CannotConnect));
    let mut page = answer(asked(page, "no internet"));
    page.agree();
    assert_eq!(page.take_asks(), [Ask::Forget]);
    let mut page = asked(page, "the disk is full");
    page.answer(Said::Ended(full_disk()));
    hear_all(&mut page, offered());
    assert!(opened(&page).is_none() && page.view().talk.answered);
}

/// What the repair wants to ask waits on the main page until the conversation is over.
#[test]
fn the_repair_does_not_come_into_a_conversation() {
    let page = after(Language::En, facts(Https::CannotConnect));
    let mut page = asked(page, "the disk is full");
    hear_all(&mut page, offered());
    page.answer(Said::Ended(full_disk()));
    let view = page.view();
    assert!(view.sheet.is_none() && view.talk.answered);
    assert_eq!(view.top[0].text, "No internet");
    page.put_answer_away();
    assert_eq!(page.view().status.first, "Repair the internet");
}

/// The page after a question whose check of the network has brought this.
fn network(page: Page, looked: &Looked) -> Page {
    let mut page = asked(page, "no internet");
    page.answer(told(looked));
    page.answer(Said::Ended(full_disk()));
    page
}

#[test]
fn the_row_follows_the_check_of_the_conversation() {
    let row = |page: &Page| page.view().top[0].text.to_string();
    let good = pcs::pc("net_ok");
    let bad = pcs::pc("net_dead_proxy");
    let refused = Looked::Network(Box::new(mend_core::repair::Facts::unread()));

    // It worked, then it broke. The main page does not say the old thing for a moment.
    let mut page = network(idle(), &bad);
    assert_eq!(row(&page), "No internet");
    assert!(page.take_says().is_empty(), "nothing is said");
    page.put_answer_away();
    assert_eq!(page.view().status.title, "Checking the internet");
    assert!(
        page.view()
            .stops
            .iter()
            .all(|stop| stop.mark == ui::Mark::Waiting)
    );
    assert_eq!(page.take_says(), [Say::Again]);
    // Whatever it finds is newer, so it looks once.
    hear_all(&mut page, works());
    page.hear(Event::Ended(End::Works));
    assert!(page.take_says().is_empty(), "nothing is said");
    assert_eq!(page.view().status.title, "The internet works");

    // It was broken, and the offer waits. Then it works.
    let mut page = network(after(Language::En, offered()), &good);
    assert_eq!(row(&page), "Internet");
    page.put_answer_away();
    assert_eq!(page.view().status.title, "Checking the internet");
    assert_eq!(page.take_says(), [Say::Again]);
    // The cancel of the offer is told first.
    page.hear(Event::Ended(End::Cancelled));
    assert!(page.take_says().is_empty(), "nothing is said");

    // One that was refused changes nothing on either page, also after a clear one.
    for (page, want) in [
        (idle(), "Internet"),
        (after(Language::En, offered()), "No internet"),
    ] {
        let before = page.view().status.title;
        let mut page = network(page, &refused);
        assert_eq!(row(&page), want);
        page.put_answer_away();
        assert!(page.take_says().is_empty(), "nothing is said");
        assert_eq!(page.view().status.title, before);
    }
    let mut page = network(idle(), &bad);
    page.typed_more("since today");
    page.enter_more();
    page.answer(told(&refused));
    assert_eq!(row(&page), "No internet");
    // A stop leads to the main page too.
    page.stop();
    page.answer(Said::Stopped);
    assert_eq!(page.take_says(), [Say::Again]);
}

#[test]
fn a_check_after_a_conversation_waits_for_the_repair() {
    let bad = pcs::pc("net_dead_proxy");
    // It is still looking, and what it finds is compared at its end.
    let ended = |events: Vec<Event>, end| {
        let page = after(Language::En, facts(Https::Answered(200)));
        let mut page = network(page, &bad);
        page.put_answer_away();
        assert!(page.take_says().is_empty(), "nothing is said");
        hear_all(&mut page, events);
        assert!(page.take_says().is_empty(), "nothing is said");
        page.about();
        page.hear(Event::Ended(end));
        assert!(page.view().sheet.is_some(), "the person reads it");
        page.take_says()
    };
    assert_eq!(ended(works(), End::Works), [Say::Again]);
    assert_eq!(ended(broken(vec![proxy_leftover()]), End::Explained), []);

    // It cannot look before a restart.
    let mut page = after(Language::En, works());
    page.hear(Event::Ended(End::Restart));
    let mut page = network(page, &bad);
    page.put_answer_away();
    assert!(page.take_says().is_empty(), "nothing is said");
}

#[test]
fn an_answer_of_the_model_says_that_it_can_be_wrong() {
    let ended = end("my headphones are silent", &[], &[SOUND]);
    let mut page = asked(idle(), "my headphones are silent");
    page.answer(Said::Ended(ended.clone()));
    let card = page.view().answer;
    assert_eq!(
        card.said_title,
        "What the language model thinks. It can be wrong."
    );
    assert!(card.said.starts_with("The headphones are silent"));

    let wrong = "A language model took part in this answer. It can be wrong.";
    let mut change = dead_proxy();
    change.reason = ended.reason;
    let mut page = asked(after(Language::En, offered()), "no internet");
    page.answer(Said::Ended(change));
    assert!(page.view().answer.said_title.contains("can be wrong"));
    page.agree();
    assert!(page.view().sheet.unwrap().caution.starts_with(wrong));
    page.no();
    page.hear(proxy_offer());
    page.first();
    let caution = page.view().sheet.unwrap().caution;
    assert!(
        !caution.starts_with(wrong),
        "that offer is the repair's own"
    );
}

#[test]
fn failing_hardware_comes_first() {
    let drive = end("my hard drive is clicking", &["drive_failing"], &[]);
    let mut change = dead_proxy();
    change.hardware.clone_from(&drive.hardware);
    let mut page = asked(after(Language::En, offered()), "no internet");
    page.answer(Said::Ended(change));
    let view = page.view();
    assert_eq!(view.answer.title, "First, the hardware");
    assert!(view.answer.lead.contains("reports that it is failing"));
    assert_eq!(view.steps.len(), 3, "how to save the files");
    assert!(view.answer.note.contains("turn off the proxy server"));
    page.agree();
    assert_eq!(
        page.view().sheet.unwrap().title,
        "Turn off the proxy server"
    );

    let mut nothing = end("the disk is full", &[], &[]);
    nothing.hardware = drive.hardware;
    let mut page = asked(idle(), "the disk is full");
    page.answer(Said::Ended(nothing));
    let card = page.view().answer;
    assert_eq!(card.first_title, "First of all");
    assert!(card.first.contains("reports that it is failing"));
    let end =
        "Copy what you cannot lose to another drive or a USB stick: documents, photos, work files.";
    assert!(card.first.ends_with(end), "{}", card.first);
}

/// The steps below the box may load what is failing, so the box itself says what comes before them.
#[test]
fn failing_hardware_says_what_to_do_first() {
    // Nothing is lost by heat: the computer slows down or turns itself off.
    const NONE: [&str; 1] = ["throttling"];
    let Looked::Drives(Answer::Data(mut worn)) = pcs::pc("drives_ok") else {
        panic!("not drives")
    };
    let Answer::Data(Health::Nvme(health)) = &mut worn[0].health else {
        panic!("not read")
    };
    health.media_errors = 1;
    let retry = pcs::event("stornvme", 129, "Reset to device was issued.");
    let mut all: Vec<_> = pcs::NAMES.iter().map(|name| pcs::pc(name)).collect();
    all.push(Looked::Drives(Answer::Data(worn)));
    all.push(Looked::SystemLog(Answer::Data(vec![retry]), pcs::NOW));
    let mut met = BTreeSet::new();
    for language in [Language::En, Language::Ru] {
        let words = Words(language);
        for looked in &all {
            for notice in looked.read().notices {
                if notice.hardware {
                    let first = words.first_step(&notice);
                    assert_eq!(
                        first.is_none(),
                        NONE.contains(&&*notice.name),
                        "{}",
                        notice.name
                    );
                    assert!(first.is_none_or(|text| !text.starts_with("guide.")));
                    met.insert(notice.name);
                }
            }
        }
    }
    let want = [
        "drive_errors",
        "drive_failing",
        "drive_worn",
        "hardware_fault",
        "throttling",
    ];
    assert!(met.iter().eq(want), "{met:?}");
}

#[test]
fn a_handover_takes_more_words() {
    let mut page = asked(idle(), "my pc is so slow");
    let dark = [Looked::Drives(Answer::AccessDenied)];
    talk(&mut page, "my pc is so slow", &dark, &[]);
    let before = lines(&page);
    let card = page.view().answer;
    assert!(!card.found && card.tells);
    assert_eq!(card.title, "Nothing wrong was found");
    assert!(card.lead.contains("Tell more below"), "{}", card.lead);
    // The first button only leads to the field.
    page.agree();
    assert!(page.view().talk.answered && page.take_asks().is_empty());

    page.typed_more("  ");
    page.enter_more();
    assert!(page.take_asks().is_empty(), "nothing was said");
    page.typed_more(" the fan is loud too ");
    assert_eq!(page.view().typed, "my pc is so slow", "they do not mix");
    page.enter_more();
    assert_eq!(page.take_asks(), [Ask::More("the fan is loud too".into())]);
    let view = page.view();
    assert!(view.talk.runs && view.answer.title.is_empty() && view.more.is_empty());
    let now = lines(&page);
    assert_eq!(now[..before.len()], before);
    assert_eq!(
        now[before.len()],
        ("You added".into(), "the fan is loud too".into())
    );
    // The new answer stands below, and the old one is gone.
    page.answer(told(&healthy(Check::HardwareEvents)));
    page.answer(Said::Ended(full_disk()));
    assert_eq!(lines(&page).len(), before.len() + 2);
    assert_eq!(page.view().answer.title, "Free up space on the drive");
    // A stop ends the whole matter, and the first words are still there.
    page.typed_more("and hot");
    page.enter_more();
    page.stop();
    page.answer(Said::Stopped);
    let view = page.view();
    assert!(!view.talk.open && view.typed == "my pc is so slow" && view.more.is_empty());
}

/// Only where it would have been asked, there is an engine, and the PC has room for it.
#[test]
fn a_model_is_offered_where_one_would_help() {
    let unknown = || Said::Ended(end("my headphones are silent", &[], &[]));
    let answered = |state: Option<Said>| {
        let mut page = idle();
        if let Some(said) = state {
            page.answer(said);
        }
        let mut page = asked(page, "my headphones are silent");
        page.answer(unknown());
        page
    };
    let mut page = answered(Some(missing(0, None)));
    assert_eq!(page.view().answer.no, "About the model");
    page.disagree();
    let view = page.view();
    assert_eq!(view.sheet.unwrap().title, "A language model for OxiMend");
    assert!(view.talk.answered);
    page.close();
    assert!(page.view().talk.answered);

    for state in [None, Some(missing(0, Some(Lack::Memory(GB))))] {
        let mut page = answered(state);
        assert_eq!(page.view().answer.no, "");
        page.disagree();
        assert!(page.view().sheet.is_none());
    }
    // It is there and did not start.
    let page = answered(Some(Said::Model(ModelState::Ready(&LARGE))));
    let card = page.view().answer;
    assert!(card.no.is_empty() && card.note.contains("did not start"));

    let mut page = idle();
    page.answer(missing(0, None));
    let mut page = asked(page, "the disk is full");
    page.answer(Said::Ended(full_disk()));
    assert_eq!(page.view().answer.no, "It did not help");
}

#[test]
fn the_row_on_top_tells_what_the_page_knows() {
    let texts = |page: &Page| page.view().top.map(|one| one.text.to_string());
    let page = Page::new(Words(Language::En));
    assert_eq!(texts(&page)[..2], ["Internet\u{2026}", "Memory\u{2026}"]);
    let mut page = idle();
    assert_eq!(
        texts(&page),
        [
            "Internet",
            "Memory 68%",
            "Drive 75%",
            "6 cores",
            "RX 6600",
            "Balanced"
        ]
    );
    assert_eq!(page.view().top[0].name, "The internet works");
    assert_eq!(page.view().top[4].name, "Graphics: RX 6600");
    page.learn(Computer::Memory(Answer::AccessDenied));
    page.learn(Computer::Gpus(Answer::Empty));
    let now = texts(&page);
    assert_eq!(now[1], "Memory: unclear");
    assert_eq!(now[4], "Graphics: not found");

    for (name, short) in [
        ("NVIDIA GeForce RTX 4070", "RTX 4070"),
        ("Intel(R) UHD Graphics 630", "UHD Graphics 630"),
        ("AMD Radeon(TM) Graphics", "AMD Radeon(TM) Graphics"),
        (
            "Microsoft Basic Display Adapter",
            "Microsoft Basic Display Adapter",
        ),
    ] {
        assert_eq!(words::card_model(name), short);
    }
}

#[test]
fn the_row_says_0_and_100_percent_only_of_the_empty_and_the_full() {
    let mut page = idle();
    let mut shown = |total_bytes, free_bytes| {
        page.learn(Computer::Memory(Answer::Data(Memory {
            total_bytes,
            free_bytes,
        })));
        page.learn(Computer::Disks(Answer::Data(vec![Disk {
            root: "C:\\".into(),
            system: true,
            space: Answer::Data(Space {
                total_bytes,
                free_bytes,
            }),
        }])));
        let top = page.view().top;
        let shares = [&top[1], &top[2]].map(|one| one.text.rsplit(' ').next().unwrap().to_owned());
        assert_eq!(shares[0], shares[1]);
        shares[0].clone()
    };
    let all = 3725 * GB;
    for (free, percent) in [
        (0, "100%"),
        (1, "99%"),
        (14 * GB, "99%"),
        (all / 2, "50%"),
        (all - GB, "1%"),
        (all - 1, "1%"),
        (all, "0%"),
    ] {
        assert_eq!(shown(all, free), percent, "{free} free");
    }
}

#[test]
fn the_model_is_fetched_only_after_the_sheet_that_says_all() {
    let mut page = idle();
    assert_eq!(
        page.view().model,
        "",
        "without an engine nothing is offered"
    );
    page.model();
    assert!(page.view().sheet.is_none());

    page.answer(missing(0, None));
    assert!(
        page.view().model.contains("2.6 GB"),
        "{}",
        page.view().model
    );
    page.model();
    assert_eq!(page.take_asks(), [Ask::LookAtModel]);
    let sheet = page.view().sheet.unwrap();
    let all: Vec<_> = sheet.notes.iter().map(|one| one.text.as_str()).collect();
    let all = all.join(" ");
    for part in [
        "2.6 GB",
        "huggingface.co",
        LARGE.file,
        "4 GB of free",
        "can be wrong",
    ] {
        assert!(all.contains(part), "{part}: {all}");
    }
    page.yes();
    assert_eq!(page.take_asks(), [Ask::FetchModel]);

    page.answer(Said::Model(ModelState::Fetching {
        model: &SMALL,
        here: 312 << 20,
    }));
    let sheet = page.view().sheet.unwrap();
    assert_eq!(
        (&*sheet.notes[0].text, &*sheet.yes),
        ("312 of 2187 MB", "Stop")
    );
    page.yes();
    assert_eq!(page.take_asks(), [Ask::StopFetch]);

    page.answer(missing(5, Some(Lack::Disk(1))));
    assert_eq!(page.view().sheet.unwrap().yes, "", "there is no room");
    assert_eq!(
        page.view().model,
        "The language model needs 0.1 GB more space on the drive"
    );
    page.yes();
    assert!(page.take_asks().is_empty(), "nothing is said");
    page.pick(0);
    assert_eq!(page.take_asks(), [Ask::RemoveModel]);
    // "Try again" is about the last wish.
    let held = ModelFault::Disk(std::io::ErrorKind::PermissionDenied.into());
    page.answer(Said::Model(ModelState::Fault(held)));
    page.yes();
    assert_eq!(page.take_asks(), [Ask::RemoveModel]);
}

#[test]
fn a_model_at_work_is_not_removed() {
    let mut page = idle();
    page.answer(Said::Model(ModelState::Ready(&SMALL)));
    let mut page = asked(page, "my headphones are silent");
    page.model();
    assert_eq!(page.view().sheet.unwrap().items[0].action, "");
    page.pick(0);
    assert!(page.take_asks().is_empty(), "nothing is said");
    page.answer(Said::Stopped);
    page.pick(0);
    assert_eq!(page.take_asks(), [Ask::RemoveModel]);
}

#[test]
fn a_question_that_was_left_waits_behind_the_repair() {
    let left = || Said::Left(Session::new("the disk is full").complaint().clone());
    let mut page = after(Language::En, offered());
    page.answer(left());
    assert_eq!(page.view().status.first, "Repair the internet");
    let mut page = idle();
    page.answer(left());
    let status = page.view().status;
    assert!(status.text.contains("the disk is full"), "{}", status.text);
    page.typed("no sound");
    page.first();
    assert_eq!(page.take_asks(), [Ask::GoOn]);
    assert_eq!(
        lines(&page)[0],
        ("You asked".into(), "the disk is full".into())
    );
    // Another question that the person had begun on the main page waits there.
    page.answer(Said::Ended(full_disk()));
    assert!(page.view().talk.answered);
    page.put_answer_away();
    assert_eq!(page.view().typed, "no sound");
    let mut page = idle();
    page.answer(left());
    page.second();
    assert_eq!(page.take_asks(), [Ask::Forget]);
    assert_eq!(page.view().status.title, "The internet works");
}

#[test]
fn everything_that_is_noticed_has_a_text() {
    for language in [Language::En, Language::Ru] {
        let words = Words(language);
        let other = words.get("seen.other");
        for name in pcs::NAMES {
            for notice in pcs::pc(name).read().notices {
                // Nothing leads to one without a remedy.
                if notice.remedy != Advice::Nothing {
                    let text = words.notice(&notice);
                    assert_ne!(text, other, "{name}: {}", notice.name);
                    assert!(!text.contains('{'), "{text}");
                }
            }
        }
        let drive = |name: &str| {
            let mut notices = pcs::pc("drive_failing").read().notices;
            let mut notice: Notice = notices.remove(0);
            notice.detail["drive"] = name.into();
            words.notice(&notice)
        };
        assert!(drive("Example 980").contains(" (Example 980)"));
        assert!(!drive("").contains('('));
    }
}

/// Steps hold no command but the reviewed one of the core.
#[test]
fn the_guides_show_no_other_command() {
    for language in [Language::En, Language::Ru] {
        for guide in Guide::ALL {
            let text = Words(language).guide(*guide).join(" ");
            assert!(!text.contains('{'), "{text}");
            let command = guide.command().unwrap_or("none of them");
            assert_eq!(text.contains(".exe"), text.contains(command), "{text}");
            let lower = text.to_lowercase();
            for shell in ["powershell", "cmd", "regedit", "terminal"] {
                assert!(!lower.contains(shell), "{text}");
            }
        }
    }
}

/// The window with a page behind it, joined as `window::connect` does.
fn joined(page: Page, language: Language, size: (u32, u32)) -> (MainWindow, Rc<RefCell<Page>>) {
    let window = open(&page, language, false, size);
    let page = Rc::new(RefCell::new(page));
    let on = |act: fn(&mut Page, String)| {
        let (page, window) = (Rc::clone(&page), window.as_weak());
        move || {
            let window = window.unwrap();
            let ui = ui::Page::get(&window);
            let open = page.borrow().view().talk.open;
            let words = if open { ui.get_more() } else { ui.get_words() };
            let before = page.borrow().view();
            act(&mut page.borrow_mut(), words.into());
            show(&window, &before, &page.borrow().view());
        }
    };
    let ui = ui::Page::get(&window);
    ui.on_edited(on(|page, words| page.typed(&words)));
    ui.on_more_edited(on(|page, words| page.typed_more(&words)));
    ui.on_ask(on(|page, _| page.enter()));
    ui.on_ask_more(on(|page, _| page.enter_more()));
    ui.on_stop(on(|page, _| page.stop()));
    ui.on_agree(on(|page, _| page.agree()));
    ui.on_disagree(on(|page, _| page.disagree()));
    ui.on_put_away(on(|page, _| page.put_answer_away()));
    ui.on_open_model(on(|page, _| page.model()));
    ui.on_about(on(|page, _| page.about()));
    ui.on_close(on(|page, _| page.close()));
    (window, page)
}

fn write(window: &MainWindow, text: &str) {
    for letter in text.chars() {
        let text = SharedString::from(letter);
        let window = window.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// Lets the window draw what has changed. What is new there comes into being only then.
fn draw(window: &MainWindow) {
    for _ in 0..2 {
        slint::platform::update_timers_and_animations();
        window.window().take_snapshot().unwrap();
    }
}

fn hear(window: &MainWindow, page: &RefCell<Page>, said: Said) {
    let before = page.borrow().view();
    page.borrow_mut().answer(said);
    show(window, &before, &page.borrow().view());
    draw(window);
}

/// Top and bottom of the element whose name starts so. `None` when it is out of view.
fn place(window: &MainWindow, start: &str) -> Option<(f32, f32)> {
    let all = elements(window);
    let one = all.iter().find(|one| {
        let label = one.accessible_label();
        label.is_some_and(|label| label.starts_with(start))
            && one.accessible_role() != Some(AccessibleRole::Main)
    })?;
    let top = one.absolute_position().y;
    Some((top, top + one.size().height))
}

/// Only the keyboard: write, Enter, hear the answer, tell more, Enter, close.
#[test]
fn a_conversation_works_without_a_mouse() {
    let silent = "my headphones are silent";
    let (window, page) = joined(idle(), Language::En, FIRST);
    press(&window, Key::Tab);
    write(&window, silent);
    assert_eq!(page.borrow().view().typed, silent);
    press(&window, Key::Return);
    assert_eq!(page.borrow_mut().take_asks(), [Ask::Ask(silent.into())]);
    draw(&window);
    // Whoever is in a hurry and goes on stops nothing.
    write(&window, "x");
    press(&window, Key::Return);
    mock_elapsed_time(GUARD);
    press(&window, Key::Return);
    assert!(page.borrow_mut().take_asks().is_empty(), "it runs");
    assert!(page.borrow().view().more.is_empty());

    let unknown = || Said::Ended(end(silent, &[], &[]));
    hear(&window, &page, unknown());
    mock_elapsed_time(GUARD);
    // Tab comes to the answer first, and its first button leads to the field.
    press(&window, Key::Tab);
    press(&window, Key::Return);
    write(&window, "since today");
    assert_eq!(page.borrow().view().more, "since today");
    assert_eq!(page.borrow().view().typed, silent);
    press(&window, Key::Return);
    let more = Ask::More("since today".into());
    assert_eq!(page.borrow_mut().take_asks(), [more]);
    draw(&window);

    hear(&window, &page, unknown());
    mock_elapsed_time(GUARD);
    // Not into the field, although the keyboard was there.
    write(&window, "!");
    assert!(page.borrow().view().more.is_empty());
    // Escape closes a sheet and never the conversation.
    press(&window, Key::Escape);
    assert!(page.borrow().view().talk.open);
    // Three times back from the start: about, the button of the field, the field.
    for _ in 0..5 {
        press(&window, Key::Tab);
    }
    press(&window, Key::Return);
    draw(&window);
    assert!(page.borrow().view().sheet.is_some());
    press(&window, Key::Escape);
    draw(&window);
    assert!(page.borrow().view().sheet.is_none() && page.borrow().view().talk.answered);
    // The keyboard is back on the line that has opened the sheet, and after it the way begins anew.
    press(&window, Key::Tab);
    press(&window, Key::Tab);
    press(&window, Key::Return);
    draw(&window);
    assert!(!page.borrow().view().talk.open);
    assert_eq!(page.borrow_mut().take_asks(), [Ask::Forget]);
    // The question had begun in the field.
    write(&window, "again");
    assert_eq!(page.borrow().view().typed, "again");
}

#[test]
fn tab_goes_in_the_order_of_reading() {
    let states = states(Language::En);
    let (_, page) = states
        .iter()
        .find(|(name, _)| *name == "ask-model-said")
        .unwrap();
    for size in [FIRST, LEAST] {
        let window = open(page, Language::En, false, size);
        ui::Page::get(&window).set_more("made up".into());
        let heard = listen(&window);
        let mut met = Vec::new();
        for _ in 0..7 {
            press(&window, Key::Tab);
            press(&window, Key::Return);
            met.extend(std::mem::take(&mut *heard.borrow_mut()));
        }
        let order = [
            "agree", "disagree", "put away", "ask more", "ask more", "model", "about",
        ];
        assert_eq!(met, order, "{size:?}");
    }
}

/// The second click of a double click, and one that was meant for "Stop" when the answer came.
#[test]
fn a_click_from_before_ends_nothing() {
    let (window, page) = joined(idle(), Language::En, FIRST);
    press(&window, Key::Tab);
    write(&window, "the disk is full");
    press(&window, Key::Return);
    draw(&window);
    mock_elapsed_time(GUARD);
    hear(&window, &page, Said::Ended(full_disk()));
    let close = button(&window, "Close");
    press_mouse(&window, close);
    release_mouse(&window, close);
    assert!(page.borrow().view().talk.open, "it has just come");

    mock_elapsed_time(GUARD);
    page.borrow_mut().take_asks();
    let send = button(&window, "Find the cause");
    press_mouse(&window, send);
    release_mouse(&window, send);
    write(&window, "still");
    for _ in 0..2 {
        press_mouse(&window, send);
        release_mouse(&window, send);
        draw(&window);
    }
    assert_eq!(page.borrow_mut().take_asks(), [Ask::More("still".into())]);
    mock_elapsed_time(GUARD);
    draw(&window);
    press_mouse(&window, send);
    release_mouse(&window, send);
    assert_eq!(page.borrow_mut().take_asks(), [Ask::Cancel]);
}

/// Every check has a line, and the lines above it stay where they are.
#[test]
fn a_new_line_moves_nothing_and_builds_nothing_anew() {
    let slow = "my pc is so slow";
    let (window, page) = joined(asked(idle(), slow), Language::En, FIRST);
    let list = ui::Page::get(&window).get_lines();
    let (said, ended) = play(slow, &[pcs::pc("space_full")], &[]);
    let mut known: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    for one in said.into_iter().chain([Said::Ended(ended)]) {
        hear(&window, &page, one);
        let view = page.borrow().view();
        for line in &view.lines {
            if line.mark == ui::Mark::Waiting {
                continue;
            }
            let start = if line.title.is_empty() {
                &line.text
            } else {
                &line.title
            };
            let now = place(&window, start).unwrap();
            let before = *known.entry(start.to_string()).or_insert(now);
            assert_eq!(now, before, "{start}");
        }
    }
    assert_eq!(known.len(), 6);
    assert!(
        list == ui::Page::get(&window).get_lines(),
        "a new list builds every row anew"
    );
}

#[test]
fn a_small_window_follows_the_checks_and_shows_the_answer() {
    let (top, bottom) = (36.0, 520.0 - 74.0);
    let long = text(Language::En, "long");
    let start = || joined(asked(idle(), long), Language::En, LEAST);
    let checks = [
        "memory_full",
        "drives_ok",
        "space_full",
        "cpu_ok",
        "startup_many",
        "syslog_quiet",
        "applog_quiet",
        "graphics_ok",
        "hw_none",
        "net_ok",
    ];
    let (window, page) = start();
    for name in checks {
        hear(&window, &page, told(&pcs::pc(name)));
        let last = last(&page.borrow()).1;
        let place = place(&window, &last).unwrap();
        assert!(place.0 >= top && place.1 <= bottom, "{last}: {place:?}");
    }
    let asked = place(&window, "You asked");
    assert!(asked.is_none_or(|asked| asked.0 < top), "all of it fits");
    hear(&window, &page, Said::Ended(full_disk()));
    let title = || place(&window, "Free up space on the drive").unwrap();
    assert!((title().0 - top - 22.0).abs() < 2.0, "{:?}", title());
    // The same place after another size of the window.
    window
        .window()
        .set_size(PhysicalSize::new(FIRST.0, FIRST.1));
    draw(&window);
    assert!(title().1 <= 860.0 - 92.0);

    // Whoever reads above is left there until the answer.
    let (window, page) = start();
    for name in &checks[..8] {
        hear(&window, &page, told(&pcs::pc(name)));
    }
    press(&window, Key::PageUp);
    draw(&window);
    let read = place(&window, "You asked").unwrap();
    for name in &checks[8..] {
        hear(&window, &page, told(&pcs::pc(name)));
        assert_eq!(place(&window, "You asked"), Some(read), "{name}");
    }
    hear(&window, &page, Said::Ended(full_disk()));
    let title = place(&window, "Free up space on the drive").unwrap();
    assert!(title.0 >= top && title.1 <= bottom, "{title:?}");
}

/// Whoever comes back to the end follows the checks again.
#[test]
fn the_wheel_leaves_the_end_and_comes_back() {
    let long = text(Language::En, "long");
    let (window, page) = joined(asked(idle(), long), Language::En, LEAST);
    let checks = [
        "memory_full",
        "drives_ok",
        "space_full",
        "cpu_ok",
        "startup_many",
        "syslog_quiet",
        "applog_quiet",
        "graphics_ok",
    ];
    for name in checks {
        hear(&window, &page, told(&pcs::pc(name)));
    }
    let wheel = |delta_y| {
        let position = LogicalPosition::new(360.0, 240.0);
        let event = WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        };
        window.window().dispatch_event(event);
        for _ in 0..40 {
            mock_elapsed_time(Duration::from_millis(50));
            draw(&window);
        }
    };
    wheel(120.0);
    let line = "Graphics card: its";
    let before = place(&window, line);
    hear(&window, &page, told(&pcs::pc("hw_none")));
    assert_eq!(place(&window, line), before);
    wheel(-600.0);
    hear(&window, &page, told(&pcs::pc("net_ok")));
    let last = place(&window, "The internet: sites open").unwrap();
    assert!(last.1 <= 520.0 - 74.0, "{last:?}");
}

/// What is on the screen and has a name or is a control, with its place. The scrolled part ends at the row above
/// and at the field below.
fn shown(window: &MainWindow, view: &View) -> Vec<(String, [f32; 4])> {
    let card = &view.answer;
    let card = [
        &card.lead,
        &card.first,
        &card.said,
        &card.note,
        &card.yes,
        &card.no,
        &card.close,
    ];
    let lines = view.lines.iter().map(|line| &line.text);
    let scrolled: Vec<_> = lines
        .chain(&view.steps)
        .chain(card)
        .filter(|text| !text.is_empty())
        .collect();
    let mut places = Vec::new();
    for one in elements(window) {
        let role = one.accessible_role();
        if !matches!(
            role,
            Some(AccessibleRole::Text | AccessibleRole::Button | AccessibleRole::TextInput)
        ) {
            continue;
        }
        let name = one.accessible_label().unwrap_or_default();
        let (at, size) = (one.absolute_position(), one.size());
        let mut place = [at.x, at.y, at.x + size.width, at.y + size.height];
        if scrolled.iter().any(|text| name.ends_with(text.as_str())) {
            place[1] = place[1].max(36.0);
            place[3] = place[3].min(520.0 - 74.0);
        }
        if place[3] > place[1] {
            places.push((name.to_string(), place));
        }
    }
    places
}

#[test]
fn no_two_places_of_a_conversation_overlap() {
    for language in [Language::En, Language::Ru] {
        for (state, page) in states(language) {
            if !page.view().talk.open || page.view().sheet.is_some() {
                continue;
            }
            let window = open(&page, language, false, LEAST);
            let view = page.view();
            let mut seen = BTreeSet::new();
            // From the first line to the last.
            for _ in 0..10 {
                press(&window, Key::PageUp);
            }
            let mut before = Vec::new();
            loop {
                slint::platform::update_timers_and_animations();
                let places = shown(&window, &view);
                if places == before {
                    break;
                }
                for (i, (name, a)) in places.iter().enumerate() {
                    seen.insert(name.clone());
                    assert!(a[0] >= 0.0 && a[2] <= 720.0, "{state}: {name} {a:?}");
                    for (other, b) in &places[i + 1..] {
                        let apart = a[2] <= b[0] + 0.5
                            || b[2] <= a[0] + 0.5
                            || a[3] <= b[1] + 0.5
                            || b[3] <= a[1] + 0.5;
                        assert!(apart, "{state}: {name} {a:?} and {other} {b:?}");
                    }
                }
                before = places;
                for _ in 0..4 {
                    press(&window, Key::DownArrow);
                }
            }
            let texts = view.lines.iter().map(|line| &line.text).chain(&view.steps);
            for text in texts {
                assert!(
                    seen.iter().any(|name| name.ends_with(text.as_str())),
                    "{state}: {text} is never in view"
                );
            }
        }
    }
}

/// Without a caret nothing wakes the program.
#[test]
fn a_conversation_at_rest_costs_nothing() {
    let (window, page) = joined(idle(), Language::En, FIRST);
    press(&window, Key::Tab);
    write(&window, "the disk is full");
    press(&window, Key::Return);
    draw(&window);
    hear(&window, &page, Said::Ended(full_disk()));
    for _ in 0..3 {
        mock_elapsed_time(GUARD);
        draw(&window);
    }
    assert_eq!(slint::platform::duration_until_next_timer_update(), None);
    assert!(!window.window().has_active_animations());
}

#[test]
fn the_field_takes_no_more_than_it_may() {
    let (window, page) = joined(idle(), Language::En, FIRST);
    press(&window, Key::Tab);
    write(&window, &"a".repeat(510));
    assert_eq!(page.borrow().view().typed.len(), 500);
    assert_eq!(ui::Page::get(&window).get_words().len(), 500);
}
