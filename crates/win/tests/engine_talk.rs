//! Whole sessions over the stand-in engine, killed wherever one can be, and the cases of DECISIONS D12.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers of a test"
)]

#[path = "../../core/tests/agent_support/mod.rs"]
mod agent_support;
mod engine_support;

use std::{cell::Cell, env, fs, path::PathBuf, time::Duration};

use agent_support::{Row, pcs::pc, run, step};
use engine_support::{StandIn, choose};
use mend_core::agent::{
    look::{Check, Looked},
    session::{Ended, Next, Session, Why},
};
use mend_win::engine::{
    Engine, Limits, Setup,
    talk::{load, talk},
};

fn look(check: Check) -> Looked {
    match check {
        Check::Network => pc("net_dead_proxy"),
        Check::Memory => pc("memory_ok"),
        other => panic!("nobody asks for {other:?}"),
    }
}

/// Memory, network, then the change.
fn script() -> Vec<String> {
    vec![
        choose("check", "memory"),
        choose("check", "network"),
        choose("propose_change", "user_proxy_off"),
    ]
}

/// Plays `script` to its end. `during` runs inside each check.
fn play(script: &[String], during: &mut dyn FnMut(&StandIn, Check, &Session)) -> (Ended, StandIn) {
    let lines: Vec<&str> = script.iter().map(String::as_str).collect();
    let stand_in = StandIn::new(&lines);
    let engine = stand_in.engine();
    let file = stand_in.folder.join("session.json");
    let mut session = Session::for_the_model("help");
    let talked = talk(
        &mut session,
        &file,
        &engine,
        &|| false,
        &|| (),
        &mut |check| {
            during(&stand_in, check, &load(&file).unwrap());
            look(check)
        },
    );
    talked.saved.unwrap();
    assert_eq!(load(&file).unwrap().next(), session.next());
    (talked.ended.unwrap(), stand_in)
}

/// The engine dies in the middle of each answer, half an answer arrives, and it is killed during each check.
/// The end is always that of the calm session.
#[test]
fn a_session_survives_an_engine_that_is_killed_at_every_phase() {
    let (calm, stand_in) = play(&script(), &mut |_, _, _| ());
    assert_eq!(stand_in.runs().len(), 1);
    for fault in ["die", "cut {}"] {
        for at in 0..script().len() {
            let mut script = script();
            script.insert(at, fault.into());
            let (ended, stand_in) = play(&script, &mut |_, _, _| ());
            assert_eq!(ended, calm, "{fault} at {at}");
            assert_eq!(
                stand_in.runs().len(),
                2,
                "{fault} at {at}: {}",
                stand_in.story()
            );
        }
    }
    let mut kills = 0;
    let (ended, stand_in) = play(&script(), &mut |stand_in, _, _| {
        kills += 1;
        stand_in.process(kills).kill();
    });
    assert_eq!(ended, calm);
    assert_eq!(
        (kills, stand_in.runs().len()),
        (2, 3),
        "{}",
        stand_in.story()
    );
}

/// The app dies during a check. The next one reads the file and goes on, with an engine of its own.
#[test]
fn a_session_survives_the_app() {
    let (calm, _) = play(&script(), &mut |_, _, _| ());
    for at in [Check::Memory, Check::Network] {
        let mut left = None;
        play(&script(), &mut |_, check, saved| {
            if check == at {
                left = Session::from_json(saved.to_json().as_bytes());
            }
        });
        let rest: &[String] = if at == Check::Memory {
            &script()[1..]
        } else {
            &script()[2..]
        };
        let lines: Vec<&str> = rest.iter().map(String::as_str).collect();
        let stand_in = StandIn::new(&lines);
        let file = stand_in.folder.join("session.json");
        let mut left = left.unwrap();
        let talked = talk(
            &mut left,
            &file,
            &stand_in.engine(),
            &|| false,
            &|| (),
            &mut look,
        );
        assert_eq!(talked.ended, Some(calm.clone()), "{at:?}");
    }
}

/// Slow, broken, not offered, repeated: every one ends in one of the three ends.
#[test]
fn a_bad_model_ends_in_a_handover() {
    for (script, why) in [
        (
            vec!["say {".to_owned(), "say nonsense".into()],
            Why::BadArgumentsTwice,
        ),
        (
            vec![
                choose("run_command", "format C:"),
                choose("run_command", "cmd"),
            ],
            Why::BadArgumentsTwice,
        ),
        (vec![choose("check", "memory")], Why::SameErrorTwice),
        (vec!["die".into()], Why::NoModel),
        (vec!["raw no json".into()], Why::NoModel),
        (vec!["status 400".into()], Why::NoModel),
    ] {
        let (ended, _) = play(&script, &mut |_, _, _| ());
        assert_eq!(
            ended.how,
            mend_core::agent::session::End::HandOver(why),
            "{script:?}"
        );
    }
    let slow = vec![
        "slow 300 ".to_owned() + &script()[1][4..],
        script()[2].clone(),
    ];
    let (ended, _) = play(&slow, &mut |_, _, _| ());
    assert_eq!(ended.without_model, None);
}

/// The person stops it during a check, when the engine has nothing to do. The session waits where it is.
#[test]
fn a_stop_between_two_questions_is_not_lost() {
    let (calm, _) = play(&script(), &mut |_, _, _| ());
    let script = script();
    let lines: Vec<&str> = script.iter().map(String::as_str).collect();
    let stand_in = StandIn::new(&lines);
    let engine = stand_in.engine();
    let file = stand_in.folder.join("session.json");
    let mut session = Session::for_the_model("help");
    let stop = Cell::new(false);
    let talked = talk(
        &mut session,
        &file,
        &engine,
        &|| stop.get(),
        &|| (),
        &mut |check| {
            stop.set(true);
            engine.stop();
            look(check)
        },
    );
    talked.saved.unwrap();
    assert_eq!(talked.ended, None);
    assert_eq!((stand_in.runs().len(), stand_in.asked().len()), (1, 1));
    assert!(matches!(load(&file).unwrap().next(), Next::Ask(_)));
    let talked = talk(&mut session, &file, &engine, &|| false, &|| (), &mut look);
    assert_eq!(talked.ended, Some(calm));

    // Between two checks of a playbook nobody asks the engine.
    let mut session = Session::new("my pc is so slow");
    let mut looks = 0;
    let stop = Cell::new(false);
    let talked = talk(
        &mut session,
        &file,
        &engine,
        &|| stop.get(),
        &|| (),
        &mut |_| {
            looks += 1;
            stop.set(true);
            pc("memory_ok")
        },
    );
    assert_eq!((talked.ended, looks), (None, 1));
    assert_eq!(session.next(), Next::Look(Check::Drives));
}

/// A full disk is one of the things people ask about.
#[test]
fn a_session_that_cannot_be_written_goes_on() {
    let script = script();
    let lines: Vec<&str> = script.iter().map(String::as_str).collect();
    let stand_in = StandIn::new(&lines);
    let file = stand_in.folder.join("no such folder").join("session.json");
    let mut session = Session::for_the_model("help");
    let talked = talk(
        &mut session,
        &file,
        &stand_in.engine(),
        &|| false,
        &|| (),
        &mut look,
    );
    assert!(talked.saved.is_err());
    assert_eq!(step(&session).unwrap(), "change user_proxy_off");
}

#[test]
fn a_file_that_was_locked_for_a_while_has_the_end_and_no_copy() {
    let script = script();
    let lines: Vec<&str> = script.iter().map(String::as_str).collect();
    let stand_in = StandIn::new(&lines);
    let file = stand_in.folder.join("session.json");
    let copy = stand_in.folder.join("session.json.new");
    // A folder in its place refuses the file as a lock does.
    fs::create_dir(&file).unwrap();
    let mut session = Session::for_the_model("help");
    let talked = talk(
        &mut session,
        &file,
        &stand_in.engine(),
        &|| false,
        &|| (),
        &mut |check| {
            assert!(!copy.exists());
            let _ = fs::remove_dir(&file);
            look(check)
        },
    );
    assert!(talked.saved.is_err());
    assert_eq!(load(&file).unwrap().next(), session.next());
    assert!(!copy.exists());
}

#[test]
fn a_damaged_file_is_no_session() {
    let stand_in = StandIn::new(&["say one"]);
    let file = stand_in.folder.join("session.json");
    assert!(load(&file).is_none());
    fs::write(&file, "{\"version\":1").unwrap();
    assert!(load(&file).is_none());
}

/// The runner of the cases, over HTTP. The stand-in takes the first thing it is offered.
#[test]
fn the_cases_run_against_an_engine() {
    let stand_in = StandIn::new(&["first"]);
    let engine = stand_in.engine();
    let report = run(&mut |request| engine.ask(request));
    let text = report.to_string();
    assert!(text.contains("No answer: 0"), "{text}");
    assert!(text.contains("refused: 0"), "{text}");
    assert!(
        report.right() > 0 && report.right() < report.0.len(),
        "{text}"
    );
    assert_eq!(stand_in.asked().len(), report.0.len());
}

/// Measures a model with the engine as the app starts it. `OXIMEND_ENGINE` is the path of `llama-server.exe`
/// and `OXIMEND_MODEL` that of the model:
///
/// `cargo test -p mend-win --test engine_talk -- --ignored --exact report_cases --nocapture`
#[test]
#[ignore = "needs a real engine"]
fn report_cases() {
    let path =
        |name| PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("{name} is not set")));
    let engine = Engine::new(Setup {
        program: path("OXIMEND_ENGINE"),
        model: path("OXIMEND_MODEL"),
        needs_bytes: 0,
        card: None,
        limits: Limits {
            answer: Duration::from_mins(5),
            ..Limits::default()
        },
    });
    let report = run(&mut |request| engine.ask(request));
    println!("{report}");
    // DECISIONS D11: without the cache every question would read the instructions again.
    let kept = |row: &Row| row.reply.as_ref().and_then(|reply| reply.cached_tokens);
    assert!(
        report.0[1..]
            .iter()
            .all(|row| kept(row).is_some_and(|kept| kept > 0)),
        "an answer is missing or came without the cache"
    );
}
