#![cfg(windows)]

use std::{
    thread,
    time::{Duration, Instant},
};

use mend_core::probe::{Answer, Limits};
use mend_win::probe::{passport, run, start};

const LIMITS: Limits = Limits {
    time: Duration::from_secs(10),
    items: 64,
};

#[test]
fn a_probe_never_outlives_its_limit() {
    let limits = Limits {
        time: Duration::from_millis(200),
        items: 1,
    };
    let begun = Instant::now();
    let late: Answer<i32> = run(limits, |_| {
        thread::sleep(Duration::from_secs(5));
        Answer::Data(1)
    });
    assert_eq!(late, Answer::Timeout);
    assert!(begun.elapsed() < Duration::from_secs(2));

    let quick: Answer<i32> = run(limits, |_| Answer::Data(1));
    assert_eq!(quick, Answer::Data(1));
}

#[test]
fn stuck_reads_do_not_pile_up() {
    let limits = Limits {
        time: Duration::from_millis(50),
        items: 1,
    };
    let stuck: Vec<_> = (0..64)
        .map(|_| {
            start(limits, |_| {
                thread::sleep(Duration::from_secs(3));
                Answer::Data(1)
            })
        })
        .collect();
    let refused: Answer<i32> = run(LIMITS, |_| Answer::Data(1));
    assert!(matches!(refused, Answer::Failed(_)), "{refused:?}");
    for read in stuck {
        assert_eq!(read.wait(), Answer::Timeout);
    }
    thread::sleep(Duration::from_secs(4));
    let free_again: Answer<i32> = run(LIMITS, |_| Answer::Data(1));
    assert_eq!(free_again, Answer::Data(1));
}

#[test]
fn the_passport_agrees_with_windows() {
    let facts = passport::passport(LIMITS);

    let windows = facts.windows.data().expect("build");
    assert!(
        windows.major == 10 && windows.build >= 10_240,
        "{windows:?}"
    );
    assert!(windows.revision.is_some(), "{windows:?}");

    let memory = facts.memory.data().expect("memory");
    assert!(memory.free_bytes > 0 && memory.free_bytes < memory.total_bytes);

    let logical = thread::available_parallelism().expect("processors").get();
    let cores = *facts.cores.data().expect("cores") as usize;
    assert!((1..=logical).contains(&cores), "{cores} of {logical}");

    let gpus = facts.gpus.data().expect("display devices");
    assert!(gpus.iter().all(|gpu| !gpu.name.is_empty()), "{gpus:?}");
    assert!(
        gpus.iter().any(|gpu| gpu.driver_version.is_some()),
        "{gpus:?}"
    );

    let disks = facts.disks.data().expect("disks");
    let system: Vec<_> = disks.iter().filter(|disk| disk.system).collect();
    assert_eq!(system.len(), 1);
    let space = system[0].space.data().expect("space");
    assert!(space.free_bytes > 0 && space.free_bytes < space.total_bytes);

    let plan = facts.power_plan.data().expect("power plan");
    assert_eq!(plan.id.len(), 36, "{plan:?}");
}

#[test]
fn a_list_over_the_limit_is_partial() {
    let none = Limits { items: 0, ..LIMITS };
    assert_eq!(passport::disks(none), Answer::Partial(vec![]));
    assert_eq!(passport::gpus(none), Answer::Partial(vec![]));
}
