use mend_core::hardware::{Evidence, Status, ThrottleFacts, Verdict, throttling};

const THROTTLED: ThrottleFacts = ThrottleFacts {
    saving_plan: Some(false),
    load_percent: Some(90),
    mhz: Some(1200),
    base_mhz: Some(3600),
    throttle_flag: Some(true),
    temperature_c: Some(99),
};

fn status(facts: ThrottleFacts) -> Status {
    throttling(&facts).status
}

#[test]
fn a_verdict_carries_its_evidence() {
    let verdict = throttling(&ThrottleFacts {
        temperature_c: None,
        ..THROTTLED
    });
    let expected = Verdict {
        status: Status::Confirmed,
        evidence: vec![
            Evidence::SavingPlan(false),
            Evidence::LoadPercent(90),
            Evidence::Clock {
                mhz: 1200,
                base_mhz: 3600,
            },
            Evidence::ThrottleFlag(true),
        ],
    };
    assert_eq!(verdict, expected);
}

/// All combinations: confirmed exactly when every fact of the rule in SPEC is known and agrees.
#[test]
fn throttling_is_confirmed_only_when_every_fact_agrees() {
    let mut confirmed = 0;
    for saving_plan in [None, Some(false), Some(true)] {
        for load_percent in [None, Some(0), Some(50), Some(51), Some(100)] {
            for mhz in [None, Some(800), Some(3600), Some(5000)] {
                for base_mhz in [None, Some(0), Some(3600)] {
                    for throttle_flag in [None, Some(false), Some(true)] {
                        for temperature_c in [None, Some(40), Some(94), Some(95)] {
                            let facts = ThrottleFacts {
                                saving_plan,
                                load_percent,
                                mhz,
                                base_mhz,
                                throttle_flag,
                                temperature_c,
                            };
                            let agrees = saving_plan == Some(false)
                                && load_percent > Some(50)
                                && mhz == Some(800)
                                && base_mhz == Some(3600)
                                && (throttle_flag == Some(true) || temperature_c == Some(95));
                            assert_eq!(status(facts) == Status::Confirmed, agrees, "{facts:?}");
                            confirmed += usize::from(agrees);
                        }
                    }
                }
            }
        }
    }
    assert_eq!(confirmed, 12);
}

#[test]
fn a_clock_just_below_base_is_not_slow() {
    for (mhz, expected) in [
        (3593, Status::Normal),
        (3420, Status::Normal),
        (3419, Status::Confirmed),
    ] {
        let mhz = Some(mhz);
        assert_eq!(status(ThrottleFacts { mhz, ..THROTTLED }), expected);
    }
}

#[test]
fn one_hot_reading_is_not_a_verdict() {
    let hot = ThrottleFacts {
        temperature_c: Some(105),
        ..ThrottleFacts::default()
    };
    assert_eq!(status(hot), Status::NotEnoughEvidence);
    assert_eq!(status(ThrottleFacts::default()), Status::NotEnoughEvidence);
}

#[test]
fn what_is_missing_or_explains_the_clock_lowers_the_verdict() {
    let no_cause = ThrottleFacts {
        throttle_flag: None,
        temperature_c: Some(70),
        ..THROTTLED
    };
    let no_plan = ThrottleFacts {
        saving_plan: None,
        ..THROTTLED
    };
    for (facts, expected) in [
        (no_cause, Status::Suspected),
        (no_plan, Status::Suspected),
        (
            ThrottleFacts {
                saving_plan: None,
                ..no_cause
            },
            Status::NotEnoughEvidence,
        ),
        (
            ThrottleFacts {
                saving_plan: Some(true),
                ..THROTTLED
            },
            Status::NotEnoughEvidence,
        ),
        (
            ThrottleFacts {
                load_percent: Some(10),
                ..THROTTLED
            },
            Status::NotEnoughEvidence,
        ),
        (
            ThrottleFacts {
                mhz: Some(3600),
                ..THROTTLED
            },
            Status::Normal,
        ),
    ] {
        assert_eq!(status(facts), expected, "{facts:?}");
    }
}
