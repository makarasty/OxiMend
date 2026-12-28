//! The process of the engine, with a stand-in that plays `llama-server`. Changes nothing in Windows: it starts
//! processes of its own, listens on the loopback and writes to a temporary folder.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers of a test"
)]

mod engine_support;

use std::{
    cell::Cell,
    env, fs,
    io::ErrorKind,
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use engine_support::{Process, StandIn, choose, wait_for};
use mend_core::agent::{
    prompt::Request,
    session::{EngineFault, Next, Session},
};
use mend_win::engine::{Engine, Setup};

/// Set for the process that is killed in `the_engine_goes_with_a_killed_app`.
const APP: &str = "OXIMEND_TEST_ENGINE_FOLDER";
const SOON: Duration = Duration::from_secs(10);

fn question() -> Request {
    match Session::for_the_model("help").next() {
        Next::Ask(request) => request,
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_process_answers_all_questions() {
    let stand_in = StandIn::new(&["say one", "say two"]);
    let engine = stand_in.engine();
    let first = engine.ask(&question()).unwrap();
    assert_eq!((&*first.text, first.cached_tokens), ("one", Some(0)));
    assert!(first.prompt_tokens > 0);
    let second = engine.ask(&question()).unwrap();
    assert_eq!(second.text, "two");
    // The instructions are the same every time, so the engine has to know most of the second question.
    assert!(second.cached_tokens.unwrap() * 2 > second.prompt_tokens);
    assert_eq!(stand_in.runs().len(), 1);

    let process = stand_in.process(1);
    assert!(!process.is_gone());
    drop(engine);
    assert!(process.is_gone(), "dropping the engine waits for its end");
}

/// ARCHITECTURE "Engine", and nothing of the user's own settings for it.
#[test]
fn it_starts_with_its_doors_closed() {
    let stand_in = StandIn::new(&["say one"]);
    stand_in.engine().ask(&question()).unwrap();
    let run = &stand_in.runs()[0];
    let arguments: Vec<&str> = run["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one.as_str().unwrap())
        .collect();
    for pair in [
        ["--host", "127.0.0.1"],
        ["--ctx-size", "4096"],
        ["--parallel", "1"],
        ["--cache-ram", "256"],
        ["--device", "none"],
        ["--cors-origins", "localhost"],
        ["--reasoning", "off"],
    ] {
        assert!(arguments.windows(2).any(|two| two == pair), "{pair:?}");
    }
    for one in [
        "--no-ui",
        "--no-slots",
        "--no-mmproj",
        "--offline",
        "--no-repack",
        "--threads",
    ] {
        assert!(arguments.contains(&one), "{one}");
    }
    let forbidden = [
        "--tools",
        "--agent",
        "--rpc",
        "--props",
        "--api-key",
        "--mcp-servers-config",
    ];
    assert!(
        !arguments.iter().any(|one| forbidden.contains(one)),
        "{arguments:?}"
    );
    let environment = run["environment"].as_array().unwrap();
    assert!(environment.iter().any(|name| name == "LLAMA_API_KEY"));
    // The test itself has one.
    assert!(env::var_os("PATH").is_some());
    assert!(
        !environment
            .iter()
            .any(|name| name.as_str().unwrap().eq_ignore_ascii_case("PATH"))
    );
}

#[test]
fn too_little_memory_starts_nothing() {
    let stand_in = StandIn::new(&["say one"]);
    let engine = Engine::new(Setup {
        needs_bytes: u64::MAX,
        ..stand_in.setup()
    });
    assert_eq!(engine.ask(&question()), Err(EngineFault::TooLittleMemory));
    assert_eq!(stand_in.runs().len(), 0);
}

#[test]
fn an_engine_that_does_not_start_is_an_answer() {
    let stand_in = StandIn::new(&["say one"]);
    let engine = Engine::new(Setup {
        program: PathBuf::from("no such program.exe"),
        ..stand_in.setup()
    });
    assert_eq!(engine.ask(&question()), Err(EngineFault::NotStarted));

    // Once it may have lost its port to another program.
    let stand_in = StandIn::new(&["start die", "say one"]);
    assert_eq!(stand_in.engine().ask(&question()).unwrap().text, "one");
    let stand_in = StandIn::new(&["start die", "start die", "say one"]);
    assert_eq!(
        stand_in.engine().ask(&question()),
        Err(EngineFault::NotStarted)
    );
    assert_eq!(stand_in.runs().len(), 2);
}

#[test]
fn a_model_that_loads_slowly_is_waited_for_up_to_a_limit() {
    let stand_in = StandIn::new(&["start slow 500", "say one"]);
    assert_eq!(stand_in.engine().ask(&question()).unwrap().text, "one");

    let mut stand_in = StandIn::new(&["start silent", "say one"]);
    stand_in.limits.ready = Duration::from_secs(3);
    let engine = stand_in.engine();
    let started = Instant::now();
    assert_eq!(engine.ask(&question()), Err(EngineFault::NotStarted));
    assert!(started.elapsed() < SOON);
    assert_eq!(stand_in.runs().len(), 1);
    assert!(all_gone(&stand_in));
}

/// Each fault is told, its process is gone, and the next question gets a new one.
#[test]
fn a_fault_is_an_answer_and_the_next_question_goes_on() {
    for (order, fault) in [
        ("die", EngineFault::Died),
        ("cut one", EngineFault::Died),
        ("silent", EngineFault::Silent),
        ("raw {", EngineFault::Garbled),
        ("raw {}", EngineFault::Garbled),
    ] {
        let mut stand_in = StandIn::new(&[order, "say one"]);
        stand_in.limits.answer = Duration::from_secs(2);
        let engine = stand_in.engine();
        assert_eq!(engine.ask(&question()), Err(fault), "{order}");
        assert!(all_gone(&stand_in), "{order}");
        assert_eq!(engine.ask(&question()).unwrap().text, "one", "{order}");
        assert_eq!(stand_in.runs().len(), 2, "{order}");
    }
    // A question that it refuses says nothing against the engine.
    let stand_in = StandIn::new(&["status 400", "say one"]);
    let engine = stand_in.engine();
    assert_eq!(engine.ask(&question()), Err(EngineFault::Refused(400)));
    assert_eq!(engine.ask(&question()).unwrap().text, "one");
    assert_eq!(stand_in.runs().len(), 1);
}

/// Whether no process of a start so far is left. One that cannot be opened has ended.
fn all_gone(stand_in: &StandIn) -> bool {
    stand_in.runs().iter().all(|run| {
        let pid = u32::try_from(run["pid"].as_u64().unwrap()).unwrap();
        Process::open(pid).map_or(true, |process| process.is_gone())
    })
}

#[test]
fn an_engine_killed_between_two_questions_is_started_again() {
    let stand_in = StandIn::new(&["say one", "say two"]);
    let engine = stand_in.engine();
    engine.ask(&question()).unwrap();
    stand_in.process(1).kill();
    assert_eq!(engine.ask(&question()).unwrap().text, "two");
}

#[test]
fn only_one_question_at_a_time() {
    let stand_in = StandIn::new(&["slow 1500 one", "say two"]);
    let engine = stand_in.engine();
    thread::scope(|scope| {
        let first = scope.spawn(|| engine.ask(&question()));
        wait_for("the first question", || stand_in.asked().len() == 1);
        assert_eq!(engine.ask(&question()), Err(EngineFault::Busy));
        assert_eq!(first.join().unwrap().unwrap().text, "one");
    });
    assert_eq!(engine.ask(&question()).unwrap().text, "two");
}

/// "Cancel", and the end before a heavy system repair.
#[test]
fn after_a_stop_the_process_is_gone() {
    let stand_in = StandIn::new(&["silent", "say one"]);
    let engine = stand_in.engine();
    engine.stop();
    thread::scope(|scope| {
        let asked = scope.spawn(|| engine.ask(&question()));
        wait_for("the question", || stand_in.asked().len() == 1);
        let process = stand_in.process(1);
        let started = Instant::now();
        engine.stop();
        assert!(process.is_gone());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(asked.join().unwrap(), Err(EngineFault::Stopped));
    });
    assert_eq!(engine.ask(&question()).unwrap().text, "one");
    let process = stand_in.process(2);
    engine.stop();
    assert!(process.is_gone(), "stopped while it had nothing to do");

    // While the model loads.
    let stand_in = StandIn::new(&["start silent", "say one"]);
    let engine = stand_in.engine();
    thread::scope(|scope| {
        let asked = scope.spawn(|| engine.ask(&question()));
        let process = stand_in.process(1);
        engine.stop();
        assert!(process.is_gone());
        assert_eq!(asked.join().unwrap(), Err(EngineFault::Stopped));
    });
}

/// The stop comes and goes after the question has begun and before it has the engine.
#[test]
fn a_stop_that_is_over_before_the_engine_starts_is_not_lost() {
    let stand_in = StandIn::new(&["say one"]);
    let engine = stand_in.engine();
    let first = Cell::new(true);
    let stopped = || {
        if first.replace(false) {
            engine.stop();
        }
        false
    };
    assert_eq!(
        engine.ask_unless(&question(), &stopped),
        Err(EngineFault::Stopped)
    );
    assert_eq!(stand_in.runs().len(), 0);
    assert_eq!(engine.ask(&question()).unwrap().text, "one");
}

#[test]
fn a_question_ends_when_its_own_stop_says_so() {
    let stand_in = StandIn::new(&["silent", "say one"]);
    let engine = stand_in.engine();
    let stopped = || !stand_in.asked().is_empty();
    assert_eq!(
        engine.ask_unless(&question(), &stopped),
        Err(EngineFault::Stopped)
    );
    assert!(all_gone(&stand_in));
}

#[test]
fn an_engine_that_is_held_does_not_start_until_the_repair_is_over() {
    let stand_in = StandIn::new(&["say one", "say two"]);
    let engine = stand_in.engine();
    engine.ask(&question()).unwrap();
    let process = stand_in.process(1);
    let held = engine.hold();
    assert!(process.is_gone());
    // Another stop meanwhile does not end it.
    engine.stop();
    for _ in 0..3 {
        assert_eq!(engine.ask(&question()), Err(EngineFault::Stopped));
    }
    assert_eq!(stand_in.runs().len(), 1);
    drop(held);
    assert_eq!(engine.ask(&question()).unwrap().text, "two");
}

/// The other program takes the port first and never says a word.
#[test]
fn a_silent_program_at_the_port_neither_holds_the_start_nor_gets_the_key() {
    let stand_in = StandIn::new(&["start robbed", "say one"]);
    let engine = stand_in.engine();
    thread::scope(|scope| {
        let asked = scope.spawn(|| (engine.ask(&question()), Instant::now()));
        wait_for("a start of the engine", || stand_in.runs().len() == 1);
        let arguments = stand_in.runs()[0]["arguments"].clone();
        let arguments = arguments.as_array().unwrap();
        let at = arguments.iter().position(|one| one == "--port").unwrap();
        let port = arguments[at + 1].as_str().unwrap().parse().unwrap();
        let robber = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        robber.set_nonblocking(true).unwrap();
        // Time enough to be asked for its health.
        thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        fs::write(stand_in.folder.join("model.robbed"), "").unwrap();
        let (answer, ended) = asked.join().unwrap();
        assert_eq!(answer.unwrap().text, "one");
        assert!(ended - started < SOON);
        assert_eq!(robber.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    });
    assert_eq!(stand_in.runs().len(), 2);
}

/// One that never listens is not asked, and the wait still has its limit and its stop.
#[test]
fn an_engine_that_never_listens_is_waited_for_up_to_a_limit() {
    let mut stand_in = StandIn::new(&["start robbed", "start robbed", "say one"]);
    stand_in.limits.ready = Duration::from_secs(3);
    let engine = stand_in.engine();
    assert_eq!(engine.ask(&question()), Err(EngineFault::NotStarted));
    assert_eq!(stand_in.runs().len(), 1, "{}", stand_in.story());

    let stand_in = StandIn::new(&["start robbed", "say one"]);
    let engine = stand_in.engine();
    thread::scope(|scope| {
        let asked = scope.spawn(|| engine.ask(&question()));
        let process = stand_in.process(1);
        let started = Instant::now();
        engine.stop();
        assert!(process.is_gone() && started.elapsed() < Duration::from_secs(5));
        assert_eq!(asked.join().unwrap(), Err(EngineFault::Stopped));
    });
}

#[test]
fn an_idle_engine_ends_by_itself() {
    let mut stand_in = StandIn::new(&["say one", "slow 2500 two", "say three"]);
    stand_in.limits.idle = Duration::from_millis(1500);
    let engine = stand_in.engine();
    engine.ask(&question()).unwrap();
    let process = stand_in.process(1);
    // An answer that takes longer than the idle time is no idle time, and it begins anew after it.
    engine.ask(&question()).unwrap();
    assert!(!process.is_gone_within(Duration::from_millis(700)));
    assert!(process.is_gone_within(SOON));
    assert_eq!(engine.ask(&question()).unwrap().text, "three");
    assert_eq!(stand_in.runs().len(), 2);
}

/// The app that the next test kills.
#[test]
#[ignore = "a part of the_engine_goes_with_a_killed_app"]
fn an_app_with_an_engine() {
    let Some(folder) = env::var_os(APP).map(PathBuf::from) else {
        return;
    };
    // It stays alive until it is killed, and its folder belongs to the other process.
    let stand_in = std::mem::ManuallyDrop::new(StandIn {
        folder,
        limits: engine_support::LIMITS,
        quiet: None,
    });
    let engine = stand_in.engine();
    let _ = engine.ask(&question());
    thread::sleep(Duration::from_mins(1));
}

#[test]
fn the_engine_goes_with_a_killed_app() {
    // Once in the middle of an answer, once with nothing to do.
    for order in ["silent", "say one"] {
        let stand_in = StandIn::new(&[order]);
        let mut app = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "an_app_with_an_engine",
                "--ignored",
                "--nocapture",
            ])
            .env(APP, &stand_in.folder)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        wait_for("the question", || stand_in.asked().len() == 1);
        let engine = stand_in.process(1);
        assert!(!engine.is_gone());
        app.kill().unwrap();
        app.wait().unwrap();
        assert!(engine.is_gone_within(SOON), "{order}");
    }
}

#[test]
fn a_choice_in_the_script_is_one_the_core_can_read() {
    let stand_in = StandIn::new(&[&choose("check", "network")]);
    let mut session = Session::for_the_model("help");
    let reply = stand_in.engine().ask(&question()).unwrap();
    session.answered(Ok(&reply.text));
    assert!(matches!(session.next(), Next::Look(_)));
}
