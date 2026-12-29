//! Questions with made-up checks and the stand-in engine. One test makes the real checks, which only read.

use std::{
    env,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process,
    sync::{
        atomic::{AtomicBool, AtomicU32},
        mpsc::RecvTimeoutError,
    },
};

use mend_core::agent::{
    look::{Guide, Remedy},
    session::{End, EngineFault, Why},
};
use pcs::pc;
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

use super::*;
use crate::net_facts;

#[path = "../../../core/tests/agent_support/pcs.rs"]
#[allow(dead_code, clippy::panic, reason = "helpers of a test")]
mod pcs;

const LONG: Duration = Duration::from_secs(20);

/// The folder of a user, gone with the test.
struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let home = env::temp_dir().join(format!("oximend-help-{}-{number}", process::id()));
        fs::create_dir_all(&home).unwrap();
        Self(home)
    }

    fn question(&self) -> PathBuf {
        self.0.join("OxiMend").join("question.json")
    }

    /// `script` is for the stand-in engine. Without one there is no model.
    fn help(
        &self,
        script: Option<&str>,
        look: impl Fn(Check) -> Looked + Send + Sync + 'static,
    ) -> Window {
        let model = self.0.join("model");
        if let Some(script) = script {
            fs::write(&model, script).unwrap();
        }
        let has_model = script.is_some();
        let tools = Tools {
            look: Arc::new(look),
            engine: Box::new(move || {
                has_model.then(|| engine::Setup {
                    program: stand_in(),
                    model: model.clone(),
                    needs_bytes: 0,
                    card: None,
                    limits: engine::Limits {
                        ready: LONG,
                        answer: LONG,
                        idle: LONG,
                    },
                })
            }),
            card: Box::new(|| None),
        };
        self.start(tools)
    }

    fn start(&self, tools: Tools) -> Window {
        let file = ModelFile {
            store: Store::new(&self.0),
            base: self.0.clone(),
            engine: PathBuf::new(),
        };
        let (tell, events) = channel();
        let help = start_with(&self.0, tools, file, move |event| drop(tell.send(event)));
        Window {
            help: Some(help.unwrap()),
            events,
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // The engine may hold its folder for a moment after its end.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// See `tests/engine_support`, which a test inside the crate cannot use.
fn stand_in() -> PathBuf {
    let own = env::current_exe().unwrap();
    let mut places = own
        .ancestors()
        .map(|up| up.join("examples").join("stand_in_engine.exe"));
    places.find(|place| place.is_file()).unwrap()
}

struct Window {
    help: Option<Help>,
    events: Receiver<Event>,
}

impl Window {
    fn say(&self, say: Say) {
        self.help.as_ref().unwrap().say(say);
    }

    /// The next event but the state of the model.
    fn hear(&self) -> Event {
        loop {
            match self.events.recv_timeout(LONG).unwrap() {
                Event::Model(_) => {}
                event => return event,
            }
        }
    }

    /// What was looked at and the end. Each look is followed by what it has brought.
    fn end(&self) -> (Vec<Check>, Ended) {
        let mut checks = Vec::new();
        loop {
            match self.hear() {
                Event::Looking(check) => {
                    checks.push(check);
                    let told = self.hear();
                    assert!(
                        matches!(told, Event::Looked { check: of, .. } if of == check),
                        "{told:?}"
                    );
                }
                Event::Thinking => {}
                Event::Ended(ended) => return (checks, ended),
                other => panic!("{other:?}"),
            }
        }
    }

    fn state(&self) -> ModelState {
        loop {
            if let Event::Model(state) = self.events.recv_timeout(LONG).unwrap() {
                return state;
            }
        }
    }

    /// Closes the window and waits for both threads.
    fn close(mut self) {
        self.help = None;
        loop {
            match self.events.recv_timeout(LONG) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => panic!("a thread goes on"),
            }
        }
    }
}

fn healthy(check: Check) -> Looked {
    pc(match check {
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

fn ask(words: &str) -> Say {
    Say::Ask(words.into())
}

#[test]
fn a_clear_question_needs_no_model() {
    let home = Home::new();
    let window = home.help(None, |check| match check {
        Check::Network => pc("net_dead_proxy"),
        other => healthy(other),
    });
    window.say(ask("no internet since yesterday"));
    let (checks, ended) = window.end();
    assert_eq!(checks, [Check::Network]);
    let End::Change(notice) = &ended.how else {
        panic!("{ended:?}")
    };
    let Remedy::Change { entry, .. } = &notice.remedy else {
        panic!("{notice:?}")
    };
    assert_eq!(entry, "user_proxy_off");
    assert_eq!((ended.reason, ended.without_model), (None, None));
    // The person may still say that it did not help.
    assert!(home.question().is_file());
    window.say(Say::Forget);
    window.say(ask("the disk is full"));
    let (checks, ended) = window.end();
    assert_eq!(checks, [Check::DiskSpace]);
    assert_eq!(ended.how, End::HandOver(Why::NothingFound));
    assert_eq!(ended.without_model, Some(EngineFault::NotStarted));
    window.close();
    assert!(!home.question().exists());
}

#[test]
fn a_check_tells_what_it_has_brought() {
    let home = Home::new();
    let window = home.help(None, |check| match check {
        Check::Drives => Looked::Drives(Answer::AccessDenied),
        Check::DiskSpace => pc("space_full"),
        other => healthy(other),
    });
    window.say(ask("my pc is so slow"));
    let mut told = Vec::new();
    loop {
        match window.hear() {
            Event::Looked {
                check,
                status,
                outcome,
                notices,
                ..
            } => {
                let names: Vec<_> = notices.into_iter().map(|one| one.name).collect();
                told.push((check, status, outcome, names));
            }
            Event::Ended(_) => break,
            // The engine is asked only when code has nothing to say, and here the disk is full.
            Event::Thinking => panic!("{told:?}"),
            _ => {}
        }
    }
    let of = |check| told.iter().find(|one| one.0 == check).unwrap();
    let (_, status, outcome, names) = of(Check::Memory);
    assert_eq!((status.as_str(), *outcome), ("data", Outcome::Good));
    assert_eq!(names.as_slice(), [] as [String; 0]);
    let (_, status, outcome, _) = of(Check::Drives);
    assert_eq!(
        (status.as_str(), *outcome),
        ("access_denied", Outcome::Unread)
    );
    let (_, _, outcome, names) = of(Check::DiskSpace);
    assert_eq!(*outcome, Outcome::Noticed);
    assert_eq!(names, &["disk_full"]);
}

#[test]
fn words_that_code_does_not_know_end_honestly_without_a_model() {
    let home = Home::new();
    let window = home.help(None, healthy);
    window.say(ask("the printer prints only half of the page"));
    let (checks, ended) = window.end();
    assert_eq!((checks, ended.how), (vec![], End::HandOver(Why::NoModel)));
    window.say(Say::More("and the disk is full".into()));
    let (checks, ended) = window.end();
    assert_eq!(checks, [Check::DiskSpace]);
    assert_eq!(ended.how, End::HandOver(Why::NothingFound));
}

#[test]
fn the_model_chooses_and_says_why() {
    let home = Home::new();
    let line = |tool: &str, what: &str| {
        format!(r#"say {{"reason":"because","tool":"{tool}","what":"{what}"}}"#)
    };
    let script = [
        line("check", "memory"),
        line("propose_manual_steps", "check_sound"),
    ];
    let window = home.help(Some(&script.join("\n")), healthy);
    window.say(ask("my headphones are silent"));
    assert!(matches!(window.hear(), Event::Thinking));
    let (checks, ended) = window.end();
    assert_eq!(checks, [Check::Memory]);
    assert_eq!(ended.how, End::Steps(Guide::CheckSound, None));
    assert_eq!(ended.reason.as_ref().map(Words::as_str), Some("because"));
}

/// The app ends right after both threads, and only an engine that has ended gives its card the verdict back.
#[test]
fn the_engine_is_gone_before_the_threads() {
    let home = Home::new();
    let choice = r#"say {"reason":"because","tool":"propose_manual_steps","what":"check_sound"}"#;
    let window = home.help(Some(choice), healthy);
    window.say(ask("my headphones are silent"));
    assert!(matches!(window.hear(), Event::Thinking));
    window.end();
    let runs = fs::read_to_string(home.0.join("model.runs")).unwrap();
    let run: serde_json::Value = serde_json::from_str(runs.lines().next().unwrap()).unwrap();
    let pid = u32::try_from(run["pid"].as_u64().unwrap()).unwrap();
    // SAFETY: takes numbers only.
    let engine = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    assert!(!engine.is_null());
    // SAFETY: the call above succeeded, so the handle is ours.
    let engine = unsafe { OwnedHandle::from_raw_handle(engine) };
    window.close();
    // SAFETY: the handle is open and may be waited for.
    let waited = unsafe { WaitForSingleObject(engine.as_raw_handle(), 0) };
    assert_eq!(waited, WAIT_OBJECT_0);
}

#[test]
fn steps_that_did_not_help_lead_to_a_new_look() {
    let home = Home::new();
    let freed = Arc::new(AtomicBool::new(false));
    let window = home.help(None, {
        let freed = Arc::clone(&freed);
        move |check| match check {
            Check::DiskSpace if !freed.load(Ordering::SeqCst) => pc("space_full"),
            other => healthy(other),
        }
    });
    window.say(ask("the disk is full"));
    let steps = |ended: &Ended| matches!(ended.how, End::Steps(Guide::FreeDiskSpace, Some(_)));
    assert!(steps(&window.end().1));
    window.say(Say::DidNotHelp);
    let (checks, ended) = window.end();
    assert_eq!(checks, [Check::DiskSpace]);
    assert!(steps(&ended), "it is still full");
    freed.store(true, Ordering::SeqCst);
    window.say(Say::DidNotHelp);
    assert_eq!(window.end().1.how, End::HandOver(Why::NothingFound));
}

/// A drive that is silent, and a model that is.
#[test]
fn a_stop_takes_less_than_a_second_and_leaves_nothing() {
    let home = Home::new();
    let window = home.help(Some("silent"), |check| {
        match check {
            Check::DiskSpace => thread::sleep(LONG),
            // Code finds the end of this one without the model.
            Check::Network => return pc("net_dead_proxy"),
            _ => {}
        }
        healthy(check)
    });
    for words in ["the disk is full", "my headphones are silent"] {
        window.say(ask(words));
        let busy = window.hear();
        assert!(matches!(
            busy,
            Event::Looking(Check::DiskSpace) | Event::Thinking
        ));
        // Until the engine is asked. When it is not yet, the stop has less to do.
        thread::sleep(Duration::from_millis(500));
        let clock = Instant::now();
        window.say(Say::Cancel);
        assert!(matches!(window.hear(), Event::Stopped));
        assert!(clock.elapsed() < Duration::from_secs(1), "{words}");
        assert!(!home.question().exists());
    }
    // Nothing of the stop is left for the next question.
    window.say(ask("no internet"));
    assert_eq!(window.end().0, [Check::Network]);
}

#[test]
fn a_stop_counts_for_what_was_said_before_it() {
    let turns = Turns::default();
    let (first, second) = (turns.next(), turns.next());
    assert!(!turns.is_stopped(first));
    turns.stop();
    assert!(turns.is_stopped(first) && turns.is_stopped(second));
    assert!(!turns.is_stopped(turns.next()));
}

#[test]
fn a_question_that_a_dead_app_has_left_can_go_on() {
    let home = Home::new();
    let leave = |session: &Session| {
        fs::create_dir_all(home.0.join("OxiMend")).unwrap();
        fs::write(home.question(), session.to_json()).unwrap();
    };
    leave(&Session::new("the disk is full"));
    let window = home.help(None, healthy);
    let left = window.hear();
    let Event::Left(words) = &left else {
        panic!("{left:?}")
    };
    assert_eq!(words.as_str(), "the disk is full");
    assert!(
        !format!("{left:?} {:?}", ask("the disk")).contains("disk"),
        "it could reach a log"
    );
    window.say(Say::GoOn);
    assert_eq!(window.end().0, [Check::DiskSpace]);
    window.close();

    // It had died after two checks. The person hears of them too, first of the one that was refused.
    let mut slow = Session::new("my pc is so slow");
    let Next::Look(first) = slow.next() else {
        panic!("{slow:?}")
    };
    assert!(slow.looked(&healthy(first)));
    while let Next::Look(check) = slow.next() {
        if check == Check::Drives {
            assert!(slow.looked(&Looked::Drives(Answer::AccessDenied)));
            break;
        }
        assert!(slow.looked(&healthy(check)));
    }
    let made: Vec<_> = slow.seen().iter().map(|seen| seen.check).collect();
    assert!(made.contains(&Check::Drives) && !matches!(slow.next(), Next::Ended(_)));
    leave(&slow);
    let window = home.help(None, healthy);
    assert!(matches!(window.hear(), Event::Left(_)));
    window.say(Say::GoOn);
    for want in made {
        let told = window.hear();
        let Event::Looked { check, outcome, .. } = told else {
            panic!("{told:?}")
        };
        assert_eq!(check, want);
        assert_eq!(outcome == Outcome::Unread, check == Check::Drives);
    }
    window.end();
    window.close();

    leave(&Session::new("the disk is full"));
    let window = home.help(None, healthy);
    assert!(matches!(window.hear(), Event::Left(_)));
    window.say(Say::Forget);
    window.say(Say::GoOn);
    assert!(matches!(window.hear(), Event::Stopped));
    window.close();

    // One that has come to its end, and one that is no session, are only deleted.
    let mut over = Session::new("the disk is full");
    assert!(over.looked(&pc("space_full")));
    for left in [over.to_json(), "{".into()] {
        fs::write(home.question(), left).unwrap();
        let window = home.help(None, healthy);
        window.say(Say::GoOn);
        assert!(matches!(window.hear(), Event::Stopped));
        window.close();
        assert!(!home.question().exists());
    }
}

#[test]
fn a_second_window_leaves_the_question_of_the_first_alone() {
    let home = Home::new();
    let first = home.help(None, healthy);
    first.say(ask("the disk is full"));
    first.end();
    let kept = fs::read(home.question()).unwrap();
    let second = home.help(None, healthy);
    second.say(ask("no internet"));
    assert_eq!(second.end().0, [Check::Network], "no word of the first one");
    second.close();
    assert_eq!(fs::read(home.question()).unwrap(), kept);
}

/// It begins when a question is over, and the next one does not wait for it.
#[test]
fn a_card_is_tried_while_nobody_waits() {
    let home = Home::new();
    let whole = Arc::new(AtomicBool::new(false));
    let tools = Tools {
        look: Arc::new(healthy),
        engine: Box::new(|| None),
        card: Box::new({
            let whole = Arc::clone(&whole);
            move || {
                let whole = Arc::clone(&whole);
                Some(CardTrial {
                    model: &mend_core::agent::model::SMALL,
                    run: Box::new(move |stopped| {
                        while !stopped() && !whole.load(Ordering::SeqCst) {
                            thread::sleep(Duration::from_millis(10));
                        }
                    }),
                })
            }
        }),
    };
    let window = home.start(tools);
    // The first state is that of the other thread.
    window.state();
    window.say(ask("the disk is full"));
    window.end();
    for _ in 0..2 {
        window.say(Say::Forget);
        assert!(matches!(window.state(), ModelState::Trying(_)));
        let clock = Instant::now();
        window.say(ask("the disk is full"));
        assert!(matches!(window.state(), ModelState::Ready(_)));
        window.end();
        assert!(clock.elapsed() < Duration::from_secs(1));
    }
    whole.store(true, Ordering::SeqCst);
    window.say(Say::Forget);
    assert!(matches!(window.state(), ModelState::Trying(_)));
    assert!(matches!(window.state(), ModelState::Ready(_)));
    // Once is enough.
    window.say(Say::Forget);
    window.say(ask("the disk is full"));
    assert!(matches!(
        window.events.recv_timeout(LONG),
        Ok(Event::Looking(_))
    ));
}

/// Its verdict is off the disk as long as the engine runs on it.
#[test]
fn a_card_in_use_is_not_tried_again() {
    let home = Home::new();
    let model = home.0.join("model");
    fs::write(
        &model,
        r#"say {"reason":"because","tool":"propose_manual_steps","what":"check_sound"}"#,
    )
    .unwrap();
    // An engine with a card has its folder below that of the program.
    let program = home.0.join("engine").join("llama-server.exe");
    fs::create_dir_all(home.0.join("engine").join("gpu")).unwrap();
    fs::copy(stand_in(), &program).unwrap();
    let card = gpu::Card::made_up(&home.0);
    let tried = Arc::new(AtomicBool::new(false));
    let tools = Tools {
        look: Arc::new(healthy),
        engine: Box::new(move || {
            Some(engine::Setup {
                program: program.clone(),
                model: model.clone(),
                needs_bytes: 0,
                card: Some(card.clone()),
                limits: engine::Limits::default(),
            })
        }),
        card: Box::new({
            let tried = Arc::clone(&tried);
            move || {
                tried.store(true, Ordering::SeqCst);
                None
            }
        }),
    };
    let window = home.start(tools);
    window.say(ask("my headphones are silent"));
    assert!(matches!(window.hear(), Event::Thinking));
    window.end();
    let verdict = home.0.join("OxiMend").join("gpu-check.json");
    assert!(!verdict.exists());
    window.say(Say::Forget);
    // The thread would begin at once, and closing the window would keep it from that.
    thread::sleep(Duration::from_millis(300));
    window.close();
    assert!(!tried.load(Ordering::SeqCst));
    assert!(fs::read_to_string(verdict).unwrap().contains("passed"));
}

/// An engine at work has the file of the model open, and Windows does not delete it then.
#[test]
fn the_model_is_removed_in_the_middle_of_a_trial() {
    let home = Home::new();
    let folder = home.0.join("OxiMend").join("model");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("made up.gguf");
    fs::write(&file, "model").unwrap();
    let tools = Tools {
        look: Arc::new(healthy),
        engine: Box::new(|| None),
        card: Box::new(move || {
            let file = file.clone();
            Some(CardTrial {
                model: &mend_core::agent::model::SMALL,
                run: Box::new(move |stopped| {
                    let _open = File::options().read(true).share_mode(0).open(file).unwrap();
                    while !stopped() {
                        thread::sleep(Duration::from_millis(10));
                    }
                    // As long as a process takes to end.
                    thread::sleep(Duration::from_millis(200));
                }),
            })
        }),
    };
    let window = home.start(tools);
    window.state();
    window.say(Say::Forget);
    assert!(matches!(window.state(), ModelState::Trying(_)));
    thread::sleep(Duration::from_millis(100));
    window.say(Say::RemoveModel);
    assert!(matches!(window.state(), ModelState::Ready(_)));
    let state = window.state();
    // There is no engine in this test.
    assert!(matches!(state, ModelState::None), "{state:?}");
    assert!(!folder.exists());
}

/// Nothing is fetched here: the real address would send 2 GB.
#[test]
fn the_state_of_the_model_is_told() {
    let home = Home::new();
    let started = |engine: PathBuf| {
        let (tell, events) = channel();
        let setup = Setup {
            base: home.0.clone(),
            engine,
        };
        let help = start(setup, move |event| drop(tell.send(event))).unwrap();
        Window {
            help: Some(help),
            events,
        }
    };
    let window = started(home.0.join("llama-server.exe"));
    assert!(matches!(window.state(), ModelState::None), "no engine");
    window.close();

    let window = started(env::current_exe().unwrap());
    let ModelState::Missing { model, here: 0, .. } = window.state() else {
        panic!("the folder is empty")
    };
    let folder = home.0.join("OxiMend").join("model");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(format!("{}.part", model.file)), [0; 5000]).unwrap();
    window.say(Say::LookAtModel);
    let state = window.state();
    assert!(
        matches!(state, ModelState::Missing { here: 5000, .. }),
        "{state:?}"
    );
    window.say(Say::RemoveModel);
    let state = window.state();
    assert!(
        matches!(state, ModelState::Missing { here: 0, .. }),
        "{state:?}"
    );
    assert!(!folder.exists());
}

/// Real probes. Whatever this PC answers, each check comes back as itself and in time.
#[test]
fn every_check_can_be_made() {
    for &check in Check::ALL {
        let clock = Instant::now();
        let looked = look(check);
        assert_eq!(looked.check(), check);
        let status = looked.read().status;
        eprintln!("{}: {status} in {:?}", check.id(), clock.elapsed());
        assert!(clock.elapsed() < 3 * LIMITS.time, "{check:?}");
    }
}
