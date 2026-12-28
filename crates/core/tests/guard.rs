mod common;

use common::Random;
use mend_core::guard::{Ended, Guard, HandOver, Refused};
use serde_json::{Value, from_str, json};

#[test]
fn the_same_call_waits_until_the_pc_changes() {
    let mut guard = Guard::default();
    let one: Value = from_str(r#"{"host":"a","port":1}"#).unwrap();
    let same: Value = from_str(r#"{ "port": 1, "host": "a" }"#).unwrap();
    guard.call("probe", &one).unwrap();
    guard.ended("probe", Ended::Worked).unwrap();
    assert_eq!(guard.call("probe", &same), Err(Refused::Repeat));
    assert_eq!(guard.call("probe", &json!({"host": "b"})), Ok(()));
    assert_eq!(guard.call("other", &one), Ok(()));

    guard.pc_changed();
    assert_eq!(guard.call("probe", &same), Ok(()));

    guard.call("other", &one).unwrap();
    guard.new_cycle("probe");
    assert_eq!(guard.call("probe", &same), Err(Refused::Repeat));
    assert_eq!(guard.call("other", &one), Ok(()));
    assert_eq!(guard.call("other", &one), Err(Refused::Repeat));
}

#[test]
fn bad_arguments_get_one_retry() {
    let mut guard = Guard::default();
    guard.call("probe", &json!(1)).unwrap();
    assert_eq!(guard.ended("probe", Ended::BadArguments), Ok(()));
    guard.call("probe", &json!(2)).unwrap();
    assert_eq!(
        guard.ended("probe", Ended::BadArguments),
        Err(HandOver::BadArgumentsTwice)
    );
    assert_eq!(
        guard.call("other", &json!(1)),
        Err(Refused::HandOver(HandOver::BadArgumentsTwice))
    );

    guard.new_cycle("probe");
    guard.call("probe", &json!(3)).unwrap();
    guard.ended("probe", Ended::BadArguments).unwrap();
    guard.call("probe", &json!(4)).unwrap();
    guard.ended("probe", Ended::Worked).unwrap();
    guard.call("probe", &json!(5)).unwrap();
    assert_eq!(guard.ended("probe", Ended::BadArguments), Ok(()));
}

/// Another tool in between neither uses up the retry nor gives a second one.
#[test]
fn the_retry_belongs_to_one_tool() {
    let mut guard = Guard::default();
    guard.call("a", &json!(1)).unwrap();
    guard.ended("a", Ended::BadArguments).unwrap();
    guard.call("b", &json!(1)).unwrap();
    guard.ended("b", Ended::BadArguments).unwrap();
    guard.call("c", &json!(1)).unwrap();
    guard.ended("c", Ended::Worked).unwrap();
    guard.call("a", &json!(2)).unwrap();
    assert_eq!(
        guard.ended("a", Ended::BadArguments),
        Err(HandOver::BadArgumentsTwice)
    );
}

#[test]
fn eight_steps_end_the_cycle() {
    let mut guard = Guard::default();
    for step in 0..8 {
        guard.call("probe", &json!(step)).unwrap();
        guard.ended("probe", Ended::Worked).unwrap();
    }
    let over = Err(Refused::HandOver(HandOver::TooManySteps));
    assert_eq!(guard.call("probe", &json!(8)), over);
    guard.pc_changed();
    assert_eq!(guard.call("probe", &json!(8)), over);
    guard.new_cycle("probe");
    assert_eq!(guard.call("probe", &json!(8)), Ok(()));
}

#[test]
fn two_equal_errors_end_the_cycle_even_with_a_success_between() {
    let mut guard = Guard::default();
    guard.call("probe", &json!(1)).unwrap();
    guard.ended("probe", Ended::Failed("timeout")).unwrap();
    guard.call("probe", &json!(2)).unwrap();
    guard.ended("probe", Ended::Worked).unwrap();
    guard.call("probe", &json!(3)).unwrap();
    assert_eq!(
        guard.ended("probe", Ended::Failed("timeout")),
        Err(HandOver::SameErrorTwice)
    );
}

#[test]
fn three_failures_in_a_row_end_the_cycle() {
    let mut guard = Guard::default();
    for (step, error) in ["a", "b"].into_iter().enumerate() {
        guard.call("probe", &json!(step)).unwrap();
        guard.ended("probe", Ended::Failed(error)).unwrap();
    }
    guard.call("probe", &json!(2)).unwrap();
    guard.ended("probe", Ended::Worked).unwrap();
    for (step, error) in ["c", "d", "e"].into_iter().enumerate() {
        guard.call("probe", &json!(step + 3)).unwrap();
        let expected = if error == "e" {
            Err(HandOver::ThreeFailures)
        } else {
            Ok(())
        };
        assert_eq!(guard.ended("probe", Ended::Failed(error)), expected);
    }
}

#[test]
fn a_model_that_repeats_itself_is_stopped() {
    let mut guard = Guard::default();
    guard.call("probe", &json!(1)).unwrap();
    guard.ended("probe", Ended::Worked).unwrap();
    assert_eq!(guard.call("probe", &json!(1)), Err(Refused::Repeat));
    assert_eq!(
        guard.call("probe", &json!(1)),
        Err(Refused::HandOver(HandOver::SameErrorTwice))
    );
}

/// Whatever the model does, a cycle ends, and no call runs twice on an unchanged PC.
#[test]
fn every_cycle_ends() {
    for seed in 0..5000 {
        let mut random = Random(seed);
        let mut guard = Guard::default();
        let mut ran = Vec::new();
        let mut steps = 0;
        loop {
            if random.below(6) == 0 {
                guard.pc_changed();
                ran.clear();
            }
            let tool = *random.pick(&["a", "b"]);
            let arguments = json!(random.below(5));
            match guard.call(tool, &arguments) {
                Ok(()) => {
                    assert!(!ran.contains(&(tool, arguments.clone())));
                    ran.push((tool, arguments));
                    let ended = *random.pick(&[
                        Ended::Worked,
                        Ended::Worked,
                        Ended::BadArguments,
                        Ended::Failed("x"),
                        Ended::Failed("y"),
                    ]);
                    let _ = guard.ended(tool, ended);
                }
                Err(Refused::Repeat) => assert!(ran.contains(&(tool, arguments))),
                Err(Refused::HandOver(_)) => break,
            }
            steps += 1;
            assert!(steps <= 8);
        }
    }
}
