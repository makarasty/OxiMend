#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers of a test")]

use std::{env, ptr, time::Duration};

use mend_core::probe::{
    Answer, Limits, LogEvent,
    events::{Channel, DEFAULT_LEVELS, HardwareEvent, hardware_event},
};
use mend_win::probe::events::{by_level, hardware, search};
use windows_sys::Win32::System::EventLog::{
    DeregisterEventSource, EVENTLOG_ERROR_TYPE, EVENTLOG_INFORMATION_TYPE, EVENTLOG_WARNING_TYPE,
    RegisterEventSourceW, ReportEventW,
};

const LIMITS: Limits = Limits {
    time: Duration::from_secs(30),
    items: 200,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn report(source: &str, kind: u16, id: u32, text: &str) {
    let (source, text) = (wide(source), wide(text));
    // SAFETY: both strings are zero-terminated and outlive the calls; no server means this PC.
    unsafe {
        let log = RegisterEventSourceW(ptr::null(), source.as_ptr());
        assert!(!log.is_null(), "{}", std::io::Error::last_os_error());
        let strings = [text.as_ptr()];
        let done = ReportEventW(
            log,
            kind,
            0,
            id,
            ptr::null_mut(),
            1,
            0,
            strings.as_ptr(),
            ptr::null(),
        );
        assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
        DeregisterEventSource(log);
    }
}

fn with_text<'a>(events: &'a [LogEvent], text: &str) -> Vec<&'a LogEvent> {
    events
        .iter()
        .filter(|event| event.message.contains(text))
        .collect()
}

#[test]
fn logs_that_are_missing_or_quiet_are_told_apart() {
    let missing = search(LIMITS, "OxiMend-No-Such-Log", "*".into());
    assert_eq!(missing, Answer::Unsupported);
    let quiet = search(
        LIMITS,
        "System",
        "*[System[EventID=1 and EventID=2]]".into(),
    );
    assert_eq!(quiet, Answer::Empty);
    let broken = search(LIMITS, "System", "*[".into());
    assert!(matches!(broken, Answer::Failed(_)), "{broken:?}");
    assert!(matches!(
        by_level(LIMITS, Channel::System, &[]),
        Answer::Failed(_)
    ));
}

#[test]
fn a_log_is_read_newest_first_and_cut_at_the_limit() {
    let few = Limits { items: 5, ..LIMITS };
    let Answer::Partial(events) = search(few, "System", "*".into()) else {
        panic!("a log longer than five records must be partial");
    };
    assert_eq!(events.len(), 5);
    assert!(events.is_sorted_by(|newer, older| newer.unix_ms >= older.unix_ms));
    assert!(
        events
            .iter()
            .all(|event| !event.provider.is_empty() && event.unix_ms > 0)
    );
    assert!(
        events
            .iter()
            .any(|event| !event.message.starts_with("(no message text)")),
        "{events:?}"
    );

    let no_time = Limits {
        time: Duration::ZERO,
        ..LIMITS
    };
    assert_eq!(search(no_time, "System", "*".into()), Answer::Timeout);
}

#[test]
fn errors_and_display_hangs_are_found() {
    if env::var_os("OXIMEND_DISPOSABLE").is_none() {
        eprintln!("skipped: it writes to the event logs");
        return;
    }
    // Its message wants more values than it gets here. Read right after the next record, whose text
    // must not show up in its place.
    report(
        "Application Error",
        EVENTLOG_ERROR_TYPE,
        1000,
        "oximend-gap",
    );
    report("OxiMendTest", EVENTLOG_ERROR_TYPE, 777, "oximend-error");
    report(
        "OxiMendTest",
        EVENTLOG_INFORMATION_TYPE,
        778,
        "oximend-note",
    );
    report(
        "OxiMendTest",
        EVENTLOG_ERROR_TYPE,
        779,
        &"oximend-long ".repeat(1000),
    );
    report("Display", EVENTLOG_WARNING_TYPE, 4101, "oximend-driver");
    report("Display", EVENTLOG_WARNING_TYPE, 5101, "oximend-other");

    let errors = by_level(LIMITS, Channel::Application, &DEFAULT_LEVELS);
    // The long message was cut.
    assert_eq!(errors.status(), "partial");
    let errors = errors.data().unwrap();
    assert!(
        errors
            .iter()
            .all(|event| DEFAULT_LEVELS.contains(&event.level))
    );
    let found = with_text(errors, "oximend-error");
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].provider.as_str(), found[0].id, found[0].level),
        ("OxiMendTest", 777, 2)
    );
    assert_eq!(with_text(errors, "oximend-note").len(), 0);
    let gap = with_text(errors, "oximend-gap");
    assert_eq!(gap.len(), 1);
    assert_eq!(
        (gap[0].provider.as_str(), gap[0].id),
        ("Application Error", 1000)
    );
    let long = with_text(errors, "oximend-long");
    assert_eq!(long[0].message.chars().count(), 4096);

    let hardware = hardware(LIMITS);
    let hardware = hardware.data().expect("hardware events");
    let found = with_text(hardware, "oximend-driver");
    assert_eq!(found.len(), 1);
    assert_eq!(
        hardware_event(&found[0].provider, found[0].id),
        Some(HardwareEvent::DisplayRecovered)
    );
    assert_eq!(with_text(hardware, "oximend-other").len(), 0);
}

#[test]
fn report_newest_records() {
    let few = Limits {
        items: 60,
        ..LIMITS
    };
    for event in search(few, "System", "*".into()).data().unwrap() {
        println!(
            "{} {} {}: {:.90}",
            event.unix_ms, event.provider, event.id, event.message
        );
    }
}
