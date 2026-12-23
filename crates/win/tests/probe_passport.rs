#![cfg(windows)]

use std::{
    io::{Read, pipe},
    sync::mpsc::channel,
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
    let late: Answer<i32> = run("slow", limits, |_| {
        thread::sleep(Duration::from_secs(5));
        Answer::Data(1)
    });
    assert_eq!(late, Answer::Timeout);
    assert!(begun.elapsed() < Duration::from_secs(2));

    let quick: Answer<i32> = run("quick", limits, |_| Answer::Data(1));
    assert_eq!(quick, Answer::Data(1));
}

#[test]
fn a_late_caller_gets_what_was_ready_in_time_and_nothing_else() {
    let limits = Limits {
        time: Duration::from_millis(500),
        items: 1,
    };
    let ready = start("ready", limits, |_| Answer::Data(1));
    let late = start("late", limits, |_| {
        thread::sleep(Duration::from_millis(700));
        Answer::Data(1)
    });
    thread::sleep(Duration::from_secs(2));
    assert_eq!(ready.wait(), Answer::Data(1));
    assert_eq!(late.wait(), Answer::Timeout);
}

#[test]
fn a_source_that_hangs_is_not_asked_again_and_blocks_no_other() {
    let limits = Limits {
        time: Duration::from_millis(100),
        items: 1,
    };
    let hang = || {
        start("dying disk", limits, |_| {
            thread::sleep(Duration::from_secs(3));
            Answer::Data(1)
        })
    };
    // Two at once are fine as long as neither is late.
    let (first, second) = (hang(), hang());
    assert_eq!(first.wait(), Answer::Timeout);
    assert_eq!(second.wait(), Answer::Timeout);
    thread::sleep(Duration::from_millis(50));
    for _ in 0..100 {
        let again: Answer<i32> = run("dying disk", LIMITS, |_| Answer::Data(1));
        assert!(matches!(again, Answer::Failed(_)), "{again:?}");
    }
    let other: Answer<i32> = run("healthy disk", LIMITS, |_| Answer::Data(1));
    assert_eq!(other, Answer::Data(1));
    thread::sleep(Duration::from_secs(4));
    let back: Answer<i32> = run("dying disk", LIMITS, |_| Answer::Data(1));
    assert_eq!(back, Answer::Data(1));
}

#[test]
fn a_timeout_cancels_the_read_under_way() {
    let limits = Limits {
        time: Duration::from_millis(300),
        items: 1,
    };
    // Nobody writes, so the read would wait for good.
    let (mut reader, _writer) = pipe().expect("a pipe");
    let (send, ended) = channel();
    let answer: Answer<i32> = run("pipe", limits, move |_| {
        let _ = send.send(reader.read(&mut [0]).map_err(|error| error.raw_os_error()));
        Answer::Data(1)
    });
    assert_eq!(answer, Answer::Timeout);
    // ERROR_OPERATION_ABORTED
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(5)),
        Ok(Err(Some(995)))
    );
}

#[test]
fn stuck_reads_do_not_pile_up() {
    let limits = Limits {
        time: Duration::from_millis(50),
        items: 1,
    };
    let stuck: Vec<_> = (0..64)
        .map(|index| {
            start(format!("source {index}"), limits, |_| {
                thread::sleep(Duration::from_secs(3));
                Answer::Data(1)
            })
        })
        .collect();
    let refused: Answer<i32> = run("one more", LIMITS, |_| Answer::Data(1));
    assert!(matches!(refused, Answer::Failed(_)), "{refused:?}");
    for read in stuck {
        assert_eq!(read.wait(), Answer::Timeout);
    }
    thread::sleep(Duration::from_secs(4));
    let free_again: Answer<i32> = run("one more", LIMITS, |_| Answer::Data(1));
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
