//! Questions, answers and the model. The answers come from real sessions over made-up computers.

use mend_core::agent::{
    look::{Notice, Remedy as Advice},
    model::{LARGE, Lack, SMALL},
    session::{End as Way, Ended, EngineFault, Next, Session},
};
use mend_win::{
    help::{Event as Said, ModelState, Say as Ask},
    model::Fault as ModelFault,
};

use super::*;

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

/// A session on a computer where only `wrong` is wrong, with these answers of a model. After the last one the
/// engine does not start.
fn end(words: &str, wrong: &[&str], answers: &[&str]) -> Ended {
    let healthy = |check| {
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
    };
    let mut session = Session::new(words);
    let mut answers = answers.iter();
    loop {
        match session.next() {
            Next::Ended(ended) => return ended,
            Next::Look(check) => {
                let mut wrong = wrong.iter().map(|name| pcs::pc(name));
                let looked = wrong.find(|one| one.check() == check);
                assert!(session.looked(&looked.unwrap_or_else(|| healthy(check))));
            }
            Next::Ask(_) => {
                session.answered(answers.next().copied().ok_or(EngineFault::NotStarted));
            }
        }
    }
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

/// "The drive is full", which may stand here only as code points.
const RUSSIAN: &str = "\u{43c}\u{430}\u{43b}\u{43e} \u{43c}\u{435}\u{441}\u{442}\u{430} \u{43d}\u{430} \u{434}\u{438}\u{441}\u{43a}\u{435}";

#[allow(clippy::too_many_lines, reason = "a list")]
pub fn states(language: Language) -> Vec<(&'static str, Page)> {
    let rests = || {
        let mut page = after(language, works());
        page.hear(Event::Ended(End::Works));
        page
    };
    let question = match language {
        Language::En => "the drive is full",
        Language::Ru => RUSSIAN,
    };
    let ask = |said: Vec<Said>| {
        let mut page = asked(rests(), question);
        for said in said {
            page.answer(said);
        }
        page
    };
    let answered = |ended| ask(vec![Said::Ended(ended)]);
    let mut all = Vec::new();

    let mut typed = after(language, offered());
    typed.typed(question);
    all.push(("ask-typed", typed));
    all.push(("ask-looking", ask(vec![Said::Looking(Check::Startup)])));
    let ready = || Said::Model(ModelState::Ready(&LARGE));
    all.push(("ask-thinking", ask(vec![ready(), Said::Thinking])));

    all.push(("ask-steps", answered(full_disk())));
    let mut closed = answered(full_disk());
    closed.close();
    all.push(("ask-steps-closed", closed));
    let mut again = answered(full_disk());
    again.no();
    again.answer(Said::Ended(full_disk()));
    all.push(("ask-steps-again", again));
    let drive = || end("my hard drive is clicking", &["drive_failing"], &[]);
    all.push(("ask-drive", answered(drive())));

    let mut nothing = end("the computer is slow", &[], &[]);
    // Without administrator rights Windows tells nothing about most drives.
    nothing.tried[1].1 = "access_denied".into();
    nothing.tried[4].1 = "partial".into();
    all.push(("ask-nothing", answered(nothing)));
    let unknown = || end("my headphones are silent", &[], &[]);
    all.push((
        "ask-no-model",
        ask(vec![missing(0, None), Said::Ended(unknown())]),
    ));
    let mut more = answered(unknown());
    more.yes();
    all.push(("ask-more", more));
    let sound = || end("my headphones are silent", &[], &[SOUND]);
    all.push(("ask-model-said", ask(vec![ready(), Said::Ended(sound())])));

    let mut both = dead_proxy();
    both.hardware = drive().hardware;
    all.push(("ask-hardware", answered(both)));

    let mut advised = asked(after(language, offered()), question);
    let mut by_model = dead_proxy();
    by_model.reason = sound().reason;
    advised.answer(Said::Ended(by_model));
    all.push(("ask-change", advised));

    let mut left = rests();
    left.answer(Said::Left(Session::new(question).complaint().clone()));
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
        ("model-ready", ready()),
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

/// The sheet of each guide.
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

#[test]
fn one_question_at_a_time_and_a_stop_ends_it() {
    let mut page = idle();
    page.typed("  \t ");
    page.enter();
    assert!(page.take_asks().is_empty(), "nothing was asked");

    let mut page = asked(page, "the disk is full");
    assert!(page.view().question.busy);
    page.enter();
    assert!(page.take_asks().is_empty(), "one is running");
    page.answer(Said::Looking(Check::DiskSpace));
    let status = page.view().status;
    assert_eq!(status.title, "Looking for the cause");
    assert_eq!(
        status.text,
        "Looking at free space on the drives. Nothing is being changed."
    );
    assert_eq!((&*status.first, &*status.second), ("", "Stop"));
    page.second();
    assert_eq!(page.take_asks(), [Ask::Cancel]);
    page.enter();
    assert!(page.take_asks().is_empty(), "the old one is not over yet");
    // The answer was faster than the stop. Nobody wants it any more.
    page.answer(Said::Ended(full_disk()));
    assert_eq!(page.take_asks(), [Ask::Forget]);
    let view = page.view();
    assert!(view.sheet.is_none() && !view.question.busy);
    assert_eq!(view.status.title, "The internet works");
    assert_eq!(
        view.typed, "the disk is full",
        "the words stay to be mended"
    );

    let mut page = asked(page, "the disk is full");
    page.second();
    page.answer(Said::Stopped);
    assert!(!page.view().question.busy);
}

#[test]
fn a_question_has_at_most_500_characters() {
    let mut page = idle();
    page.typed(&"\u{44f}".repeat(600));
    assert_eq!(page.view().typed.chars().count(), 500);
}

#[test]
fn an_answer_opens_by_itself_and_never_into_another_sheet() {
    let mut page = asked(idle(), "the disk is full");
    page.answer(Said::Ended(full_disk()));
    let sheet = page.view().sheet.unwrap();
    assert_eq!(sheet.title, "Free up space on the drive");
    assert_eq!(
        sheet.lead,
        "Almost no free space is left on the drive (C:\\)."
    );
    assert_eq!(sheet.notes[0].name, "Step 1");
    assert_eq!(sheet.caution, "", "no model took part");
    page.close();
    let status = page.view().status;
    assert_eq!(status.title.as_str(), sheet.title);
    assert_eq!(
        (&*status.first, &*status.second),
        ("Show the answer", "Close")
    );
    page.first();
    assert!(page.view().sheet.is_some());

    let mut page = asked(idle(), "the disk is full");
    page.about();
    page.answer(Said::Ended(full_disk()));
    assert!(page.view().sheet.unwrap().about);
}

#[test]
fn steps_help_or_lead_to_a_new_look() {
    let answered = || {
        let mut page = asked(idle(), "the disk is full");
        page.answer(Said::Ended(full_disk()));
        page
    };
    let mut page = answered();
    page.yes();
    assert_eq!(page.take_asks(), [Ask::Forget]);
    assert_eq!(page.view().status.title, "The internet works");

    let mut page = answered();
    page.no();
    assert_eq!(page.take_asks(), [Ask::DidNotHelp]);
    assert!(page.view().question.busy);
    // The drive is still full. The same steps in the same words would send the person round in a circle.
    page.answer(Said::Ended(full_disk()));
    let sheet = page.view().sheet.unwrap();
    assert!(sheet.lead.starts_with("The check shows the same"));
    assert_eq!(sheet.no, "Close");
    page.no();
    assert!(page.take_asks().is_empty() && page.view().sheet.is_none());
}

/// The answer names a change, and only the repair offers one. Until the yes on its sheet nothing is agreed to.
#[test]
fn a_change_goes_to_the_repair() {
    let title = "Turn off the proxy server";
    let opened = |page: &Page| page.view().sheet.map(|sheet| sheet.title);

    // The offer is there already.
    let mut page = asked(after(Language::En, offered()), "no internet");
    page.answer(Said::Ended(dead_proxy()));
    assert_eq!(opened(&page).as_deref(), Some(title));
    assert_eq!(page.take_asks(), [Ask::Forget]);
    assert!(page.take_says().is_empty(), "nothing is said");

    // The repair rests and knows the cause.
    let mut page = after(Language::En, broken(vec![proxy_leftover()]));
    page.hear(Event::Ended(End::Explained));
    let mut page = asked(page, "no internet");
    page.answer(Said::Ended(dead_proxy()));
    assert_eq!(page.take_says(), [Say::Pick(fix("user_proxy_off"))]);
    assert!(opened(&page).is_none());
    page.hear(proxy_offer());
    assert_eq!(opened(&page).as_deref(), Some(title));

    // It knew nothing of it, so it looks again, once.
    let mut page = asked(idle(), "no internet");
    page.answer(Said::Ended(dead_proxy()));
    assert_eq!(page.take_says(), [Say::Again]);
    hear_all(&mut page, broken(vec![proxy_leftover()]));
    page.hear(Event::Ended(End::Explained));
    assert!(page.take_says().is_empty(), "nothing is said");

    // It is still looking.
    let page = after(Language::En, facts(Https::CannotConnect));
    let mut page = asked(page, "no internet");
    page.answer(Said::Ended(dead_proxy()));
    assert!(page.take_says().is_empty() && opened(&page).is_none());
    hear_all(&mut page, offered());
    assert_eq!(opened(&page).as_deref(), Some(title));

    // Another question was asked meanwhile, and its answer stays.
    let page = after(Language::En, facts(Https::CannotConnect));
    let mut page = asked(page, "no internet");
    page.answer(Said::Ended(dead_proxy()));
    assert_eq!(page.take_asks(), [Ask::Forget]);
    let mut page = asked(page, "the disk is full");
    page.answer(Said::Ended(full_disk()));
    let answer = opened(&page);
    hear_all(&mut page, offered());
    assert!(answer.is_some() && opened(&page) == answer);
}

#[test]
fn an_answer_of_the_model_says_that_it_can_be_wrong() {
    let ended = end("my headphones are silent", &[], &[SOUND]);
    let mut page = asked(idle(), "my headphones are silent");
    page.answer(Said::Ended(ended.clone()));
    let sheet = page.view().sheet.unwrap();
    let wrong = "A language model took part in this answer. It can be wrong.";
    assert_eq!(sheet.caution, wrong);
    assert!(sheet.notes[0].text.starts_with("The headphones are silent"));

    let mut change = dead_proxy();
    change.reason = ended.reason;
    let mut page = asked(after(Language::En, offered()), "no internet");
    page.answer(Said::Ended(change));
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
    let sheet = page.view().sheet.unwrap();
    assert_eq!(sheet.title, "First, the hardware");
    assert!(sheet.lead.contains("reports that it is failing"));
    page.yes();
    assert_eq!(
        page.view().sheet.unwrap().title,
        "Turn off the proxy server"
    );

    let mut nothing = end("the disk is full", &[], &[]);
    nothing.hardware = drive.hardware;
    let mut page = asked(idle(), "the disk is full");
    page.answer(Said::Ended(nothing));
    assert_eq!(page.view().sheet.unwrap().notes[0].name, "First of all");
    assert_eq!(page.view().status.title, "First, the hardware");
}

#[test]
fn a_handover_says_what_was_read_and_takes_more_words() {
    let mut ended = end("the computer is slow", &[], &[]);
    ended.tried[1].1 = "access_denied".into();
    let mut page = asked(idle(), "the computer is slow");
    page.answer(Said::Ended(ended));
    let notes = page.view().sheet.unwrap().notes;
    let notes: Vec<_> = notes.iter().map(|one| (&*one.name, &*one.text)).collect();
    assert_eq!(
        notes,
        [
            (
                "Looked at",
                "Free memory, free space on the drives, heat and speed of the processor, programs that start \
                 with Windows."
            ),
            (
                "Could not be read",
                "The health of the drives: Windows did not allow it to look."
            ),
        ]
    );
    page.yes();
    let view = page.view();
    assert!(view.sheet.is_none() && view.question.more && view.typed.is_empty());
    page.typed("the fan is loud too");
    page.enter();
    assert_eq!(page.take_asks(), [Ask::More("the fan is loud too".into())]);
    page.answer(Said::Stopped);
    assert!(!page.view().question.more);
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
    page.first();
    assert_eq!(page.take_asks(), [Ask::GoOn]);
    page.answer(Said::Ended(full_disk()));
    assert!(page.view().sheet.is_some());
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
fn joined(page: Page) -> (MainWindow, Rc<RefCell<Page>>) {
    let window = open(&page, Language::En, false, FIRST);
    let page = Rc::new(RefCell::new(page));
    let on = |act: fn(&mut Page, String)| {
        let (page, window) = (Rc::clone(&page), window.as_weak());
        move || {
            let window = window.unwrap();
            let words = ui::Page::get(&window).get_words();
            let before = page.borrow().view();
            act(&mut page.borrow_mut(), words.into());
            show(&window, &before, &page.borrow().view());
        }
    };
    let ui = ui::Page::get(&window);
    ui.on_edited(on(|page, words| page.typed(&words)));
    ui.on_ask(on(|page, _| page.enter()));
    ui.on_yes(on(|page, _| drop(page.yes())));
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

fn hear(window: &MainWindow, page: &RefCell<Page>, said: Said) {
    let before = page.borrow().view();
    page.borrow_mut().answer(said);
    show(window, &before, &page.borrow().view());
    slint::platform::update_timers_and_animations();
    // A new sheet is there only once it is drawn, and its buttons begin to wait then.
    window.window().take_snapshot().unwrap();
}

/// Only the keyboard: write, Enter, hear the answer, tell more, Enter.
#[test]
fn the_field_works_without_a_mouse() {
    let (window, page) = joined(idle());
    press(&window, Key::Tab);
    write(&window, "my headphones are silent");
    assert_eq!(page.borrow().view().typed, "my headphones are silent");
    press(&window, Key::Return);
    let first = Ask::Ask("my headphones are silent".into());
    assert_eq!(page.borrow_mut().take_asks(), [first]);
    write(&window, "x");
    press(&window, Key::Return);
    assert!(page.borrow_mut().take_asks().is_empty(), "it runs");

    let unknown = || Said::Ended(end("my headphones are silent", &[], &[]));
    hear(&window, &page, unknown());
    mock_elapsed_time(GUARD);
    // The sheet has the keyboard, and its first button is "Tell more".
    press(&window, Key::Tab);
    press(&window, Key::Return);
    slint::platform::update_timers_and_animations();
    mock_elapsed_time(Duration::from_millis(200));
    assert!(page.borrow().view().question.more);
    write(&window, "since today");
    press(&window, Key::Return);
    let more = Ask::More("since today".into());
    assert_eq!(page.borrow_mut().take_asks(), [more]);

    // After a sheet that is only closed the keyboard is back where it was.
    hear(&window, &page, unknown());
    mock_elapsed_time(GUARD);
    press(&window, Key::Escape);
    slint::platform::update_timers_and_animations();
    write(&window, "!");
    assert_eq!(page.borrow().view().typed, "since today!");
}

#[test]
fn the_field_takes_no_more_than_it_may() {
    let (window, page) = joined(idle());
    press(&window, Key::Tab);
    write(&window, &"a".repeat(510));
    assert_eq!(page.borrow().view().typed.len(), 500);
    assert_eq!(ui::Page::get(&window).get_words().len(), 500);
}
