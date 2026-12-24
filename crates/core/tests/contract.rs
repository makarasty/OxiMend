//! The JSON other versions and the other process depend on. A failure here means the change needs a new
//! `PROTOCOL` or `SCHEMA`, not a new snapshot.
#![allow(
    clippy::unwrap_used,
    reason = "the lint only knows `#[test]` functions, not their helpers"
)]

use std::fmt::Debug;

use mend_core::{
    contract::{
        Bytes, CancelType, EntryId, Failure, Fault, Hive, InEffect, IpFamily, Language,
        MAX_MESSAGE, Offer, PROTOCOL, Plan, Precondition, ProtectedProbe, Reason, Refusal, Reply,
        Request, Scope, Step, Target, Token, UndoStop, Value, Verdict, decode, encode,
        target_pages,
    },
    journal::{BootId, ChangeId, Error, Problem, Record, SCHEMA, SessionId, State},
    probe::Answer,
};
use serde::{Serialize, de::DeserializeOwned};

fn fixed<T: Serialize + DeserializeOwned + PartialEq + Debug>(cases: &[(T, &str)]) {
    for (value, json) in cases {
        assert_eq!(serde_json::to_string(value).unwrap(), *json);
        assert_eq!(serde_json::from_str::<T>(json).unwrap(), *value);
    }
}

/// Also fails when a variant was added without a snapshot: serde names every variant it knows in the
/// error for one it does not.
fn fixed_enum<T: Serialize + DeserializeOwned + PartialEq + Debug>(cases: &[(T, &str)]) {
    fixed(cases);
    let plain = serde_json::from_str::<T>("\"?\"");
    let tagged = serde_json::from_str::<T>(r#"{"type":"?"}"#);
    let error = [plain, tagged]
        .into_iter()
        .filter_map(|r| r.err().map(|e| e.to_string()))
        .find(|e| e.contains("unknown variant"))
        .unwrap();
    let (_, known) = error.split_once("expected").unwrap();
    let names: Vec<&str> = known.split('`').skip(1).step_by(2).collect();
    assert_ne!(names.len(), 0);
    for name in names {
        let plain = format!("\"{name}\"");
        let tagged = format!("{{\"type\":\"{name}\"");
        assert!(
            cases
                .iter()
                .any(|(_, json)| *json == plain || json.starts_with(&tagged)),
            "no snapshot for {name}"
        );
    }
}

fn token() -> Token {
    Token {
        worker: 9,
        number: 2,
    }
}

fn dns() -> Target {
    Target::AdapterDns {
        adapter: "{A}".into(),
        family: IpFamily::V4,
    }
}

#[test]
fn small_types() {
    assert_eq!((PROTOCOL, SCHEMA, MAX_MESSAGE), (3, 1, 1_048_576));
    fixed(&[(EntryId("dns_cache_flush".into()), r#""dns_cache_flush""#)]);
    fixed_enum(&[(Scope::User, r#""user""#), (Scope::System, r#""system""#)]);
    fixed_enum(&[
        (Hive::CurrentUser, r#""current_user""#),
        (Hive::LocalMachine, r#""local_machine""#),
    ]);
    fixed_enum(&[(IpFamily::V4, r#""v4""#), (IpFamily::V6, r#""v6""#)]);
    fixed_enum(&[(Language::En, r#""en""#), (Language::Ru, r#""ru""#)]);
    fixed_enum(&[
        (CancelType::AtOnce, r#""at_once""#),
        (CancelType::AtSafePoint, r#""at_safe_point""#),
        (CancelType::Never, r#""never""#),
    ]);
    fixed_enum(&[
        (Verdict::Verified, r#""verified""#),
        (Verdict::NotVerified, r#""not_verified""#),
        (Verdict::NeedsRestart, r#""needs_restart""#),
    ]);
    fixed_enum(&[
        (
            Precondition::AddressIsAutomatic,
            r#""address_is_automatic""#,
        ),
        (Precondition::ProxyIsPerUser, r#""proxy_is_per_user""#),
        (Precondition::HostsIsWritable, r#""hosts_is_writable""#),
    ]);
    fixed_enum(&[
        (Fault::AccessDenied, r#"{"type":"access_denied"}"#),
        (Fault::Gone, r#"{"type":"gone"}"#),
        (Fault::Timeout, r#"{"type":"timeout"}"#),
        (Fault::Command(1), r#"{"type":"command","data":1}"#),
        (Fault::Unsupported, r#"{"type":"unsupported"}"#),
        (Fault::Os(1450), r#"{"type":"os","data":1450}"#),
    ]);
}

#[test]
fn targets() {
    fixed_enum(&[
        (
            Target::RegistryValue {
                hive: Hive::CurrentUser,
                key: r"Software\X".into(),
                name: "N".into(),
            },
            r#"{"type":"registry_value","data":{"hive":"current_user","key":"Software\\X","name":"N"}}"#,
        ),
        (
            Target::HostsLine { line: 21 },
            r#"{"type":"hosts_line","data":{"line":21}}"#,
        ),
        (
            dns(),
            r#"{"type":"adapter_dns","data":{"adapter":"{A}","family":"v4"}}"#,
        ),
        (
            Target::Adapter {
                adapter: "{A}".into(),
            },
            r#"{"type":"adapter","data":{"adapter":"{A}"}}"#,
        ),
        (Target::WinHttpProxy, r#"{"type":"win_http_proxy"}"#),
        (Target::DnsCache, r#"{"type":"dns_cache"}"#),
        (Target::WinsockCatalog, r#"{"type":"winsock_catalog"}"#),
    ]);
}

#[test]
fn values() {
    fixed_enum(&[
        (Value::Absent, r#"{"type":"absent"}"#),
        (Value::Extended, r#"{"type":"extended"}"#),
        (
            Value::Registry {
                kind: 1,
                data: Bytes(vec![]),
            },
            r#"{"type":"registry","data":{"kind":1,"data":""}}"#,
        ),
        (
            Value::dword(1),
            r#"{"type":"registry","data":{"kind":4,"data":"01000000"}}"#,
        ),
        (
            Value::Line(Bytes(b"0.0.0.0 a".to_vec())),
            r#"{"type":"line","data":"302e302e302e302061"}"#,
        ),
        (
            Value::Servers("192.0.2.1,192.0.2.2".into()),
            r#"{"type":"servers","data":"192.0.2.1,192.0.2.2"}"#,
        ),
        (
            Value::Proxy {
                server: "192.0.2.1:8080".into(),
                bypass: None,
            },
            r#"{"type":"proxy","data":{"server":"192.0.2.1:8080","bypass":null}}"#,
        ),
        (
            Value::Proxy {
                server: "p".into(),
                bypass: Some(String::new()),
            },
            r#"{"type":"proxy","data":{"server":"p","bypass":""}}"#,
        ),
        (Value::AdapterUp, r#"{"type":"adapter_up"}"#),
        (Value::AdapterDown, r#"{"type":"adapter_down"}"#),
        (Value::Unknown, r#"{"type":"unknown"}"#),
        (Value::Done, r#"{"type":"done"}"#),
    ]);
}

#[test]
fn requests() {
    fixed_enum(&[
        (
            Request::Hello {
                protocol: 1,
                language: Language::Ru,
            },
            r#"{"type":"hello","data":{"protocol":1,"language":"ru"}}"#,
        ),
        (
            Request::Targets {
                entry: EntryId("adapter_restart".into()),
            },
            r#"{"type":"targets","data":{"entry":"adapter_restart"}}"#,
        ),
        (
            Request::Apply {
                plan: Plan {
                    steps: vec![
                        Step {
                            entry: EntryId("adapter_restart".into()),
                            token: Some(token()),
                            value: Value::Done,
                        },
                        Step {
                            entry: EntryId("winhttp_proxy_off".into()),
                            token: None,
                            value: Value::Absent,
                        },
                    ],
                },
            },
            concat!(
                r#"{"type":"apply","data":{"plan":{"steps":["#,
                r#"{"entry":"adapter_restart","token":{"worker":9,"number":2},"value":{"type":"done"}},"#,
                r#"{"entry":"winhttp_proxy_off","token":null,"value":{"type":"absent"}}]}}}"#
            ),
        ),
        (
            Request::Checked {
                change: ChangeId(4),
                verdict: Verdict::NotVerified,
            },
            r#"{"type":"checked","data":{"change":4,"verdict":"not_verified"}}"#,
        ),
        (
            Request::Cancel { request: 7 },
            r#"{"type":"cancel","data":{"request":7}}"#,
        ),
        (
            Request::Probe {
                probe: ProtectedProbe::DriveHealth,
            },
            r#"{"type":"probe","data":{"probe":"drive_health"}}"#,
        ),
        (
            Request::Settle {
                change: ChangeId(4),
                finish: true,
            },
            r#"{"type":"settle","data":{"change":4,"finish":true}}"#,
        ),
        (
            Request::Undo {
                session: SessionId(3),
                keep: vec![ChangeId(4)],
            },
            r#"{"type":"undo","data":{"session":3,"keep":[4]}}"#,
        ),
        (Request::Changes, r#"{"type":"changes"}"#),
    ]);
}

#[test]
fn replies() {
    fixed_enum(&[
        (
            Reply::Hello { protocol: 1 },
            r#"{"type":"hello","data":{"protocol":1}}"#,
        ),
        (Reply::Busy, r#"{"type":"busy"}"#),
        (
            Reply::Targets {
                offers: vec![Offer {
                    token: token(),
                    target: Target::HostsLine { line: 0 },
                    present: Value::Line(Bytes(vec![0xff])),
                }],
                left_out: 0,
                more: true,
            },
            concat!(
                r#"{"type":"targets","data":{"offers":[{"token":{"worker":9,"number":2},"#,
                r#""target":{"type":"hosts_line","data":{"line":0}},"#,
                r#""present":{"type":"line","data":"ff"}}],"left_out":0,"more":true}}"#
            ),
        ),
        (
            Reply::Progress { step: 0, of: 2 },
            r#"{"type":"progress","data":{"step":0,"of":2}}"#,
        ),
        (
            Reply::Probe {
                probe: ProtectedProbe::DriveHealth,
                answer: Answer::Data(serde_json::json!([1])),
            },
            r#"{"type":"probe","data":{"probe":"drive_health","answer":{"status":"data","data":[1]}}}"#,
        ),
        (
            Reply::Result {
                session: SessionId(3),
                change: ChangeId(4),
                state: State::Applied,
                fault: None,
            },
            r#"{"type":"result","data":{"session":3,"change":4,"state":"applied"}}"#,
        ),
        (
            Reply::Result {
                session: SessionId(3),
                change: ChangeId(4),
                state: State::NotApplied,
                fault: Some(Fault::AccessDenied),
            },
            r#"{"type":"result","data":{"session":3,"change":4,"state":"not_applied","fault":{"type":"access_denied"}}}"#,
        ),
        (
            Reply::Refused(Refusal {
                step: 1,
                reason: Reason::StaleToken,
            }),
            r#"{"type":"refused","data":{"step":1,"reason":{"type":"stale_token"}}}"#,
        ),
        (Reply::Declined, r#"{"type":"declined"}"#),
        (
            Reply::RecordLost { line: 7 },
            r#"{"type":"record_lost","data":{"line":7}}"#,
        ),
        (
            Reply::Question {
                change: ChangeId(4),
                target: Target::DnsCache,
                present: Value::AdapterDown,
            },
            r#"{"type":"question","data":{"change":4,"target":{"type":"dns_cache"},"present":{"type":"adapter_down"}}}"#,
        ),
        (
            Reply::UndoStopped {
                change: ChangeId(4),
                why: UndoStop::Present(Value::Absent),
            },
            r#"{"type":"undo_stopped","data":{"change":4,"why":{"type":"present","data":{"type":"absent"}}}}"#,
        ),
        (
            Reply::Failed(Failure::JournalWrite),
            r#"{"type":"failed","data":{"type":"journal_write"}}"#,
        ),
        (
            Reply::Changes {
                changes: vec![InEffect {
                    session: SessionId(3),
                    change: ChangeId(4),
                    entry: EntryId("hosts_line_off".into()),
                    target: Target::HostsLine { line: 0 },
                }],
            },
            concat!(
                r#"{"type":"changes","data":{"changes":[{"session":3,"change":4,"#,
                r#""entry":"hosts_line_off","target":{"type":"hosts_line","data":{"line":0}}}]}}"#
            ),
        ),
        (Reply::Finished, r#"{"type":"finished"}"#),
    ]);
}

#[test]
fn reasons() {
    fixed_enum(&[
        (Reason::EmptyPlan, r#"{"type":"empty_plan"}"#),
        (Reason::UnknownEntry, r#"{"type":"unknown_entry"}"#),
        (Reason::WrongScope, r#"{"type":"wrong_scope"}"#),
        (Reason::StaleToken, r#"{"type":"stale_token"}"#),
        (Reason::UnexpectedToken, r#"{"type":"unexpected_token"}"#),
        (
            Reason::ValueNotPermitted,
            r#"{"type":"value_not_permitted"}"#,
        ),
        (Reason::AlreadySet, r#"{"type":"already_set"}"#),
        (
            Reason::WouldLoseSettings,
            r#"{"type":"would_lose_settings"}"#,
        ),
        (Reason::SameTargetTwice, r#"{"type":"same_target_twice"}"#),
        (
            Reason::NotMet(Precondition::AddressIsAutomatic),
            r#"{"type":"not_met","data":"address_is_automatic"}"#,
        ),
        (Reason::Changed, r#"{"type":"changed"}"#),
        (Reason::StillRunning, r#"{"type":"still_running"}"#),
        (
            Reason::Unreadable(Fault::Gone),
            r#"{"type":"unreadable","data":{"type":"gone"}}"#,
        ),
    ]);
}

#[test]
fn failures() {
    fixed_enum(&[
        (
            Failure::Open {
                change: ChangeId(4),
                target: Target::DnsCache,
                fault: Fault::Gone,
            },
            r#"{"type":"open","data":{"change":4,"target":{"type":"dns_cache"},"fault":{"type":"gone"}}}"#,
        ),
        (
            Failure::JournalDamaged { line: 2 },
            r#"{"type":"journal_damaged","data":{"line":2}}"#,
        ),
        (
            Failure::JournalNewer { line: 2 },
            r#"{"type":"journal_newer","data":{"line":2}}"#,
        ),
        (Failure::JournalWrite, r#"{"type":"journal_write"}"#),
        (
            Failure::NotRecorded {
                change: ChangeId(4),
                state: State::Applied,
            },
            r#"{"type":"not_recorded","data":{"change":4,"state":"applied"}}"#,
        ),
        (Failure::NotWaiting, r#"{"type":"not_waiting"}"#),
        (Failure::RestartFirst, r#"{"type":"restart_first"}"#),
    ]);
    fixed_enum(&[
        (
            UndoStop::Present(Value::Absent),
            r#"{"type":"present","data":{"type":"absent"}}"#,
        ),
        (
            UndoStop::Fault(Fault::Gone),
            r#"{"type":"fault","data":{"type":"gone"}}"#,
        ),
        (UndoStop::JournalWrite, r#"{"type":"journal_write"}"#),
        (
            UndoStop::NotRecorded(State::Undone),
            r#"{"type":"not_recorded","data":"undone"}"#,
        ),
    ]);
    fixed_enum(&[(ProtectedProbe::DriveHealth, r#""drive_health""#)]);
}

/// Every way the journal can fail has an answer for the app.
#[test]
fn journal_errors_reach_the_app() {
    let change = ChangeId(4);
    let failed = |failure| Reply::Failed(failure);
    for (error, reply) in [
        (
            Error::Store(std::io::Error::other("full")),
            failed(Failure::JournalWrite),
        ),
        (
            Error::Journal(Problem::Damaged { line: 2 }),
            failed(Failure::JournalDamaged { line: 2 }),
        ),
        (
            Error::Journal(Problem::Newer { line: 2 }),
            failed(Failure::JournalNewer { line: 2 }),
        ),
        (
            Error::Refused(Reason::Changed),
            Reply::Refused(Refusal {
                step: 1,
                reason: Reason::Changed,
            }),
        ),
        (
            Error::Open {
                change,
                target: Target::DnsCache,
                fault: Fault::Gone,
            },
            failed(Failure::Open {
                change,
                target: Target::DnsCache,
                fault: Fault::Gone,
            }),
        ),
        (
            Error::Question {
                change,
                target: Target::DnsCache,
                present: Value::Absent,
            },
            Reply::Question {
                change,
                target: Target::DnsCache,
                present: Value::Absent,
            },
        ),
        (
            Error::NotRecorded {
                change,
                state: State::Applied,
            },
            failed(Failure::NotRecorded {
                change,
                state: State::Applied,
            }),
        ),
        (Error::NotWaiting, failed(Failure::NotWaiting)),
        (Error::RestartFirst, failed(Failure::RestartFirst)),
    ] {
        assert_eq!(error.reply(1), reply);
    }
}

#[test]
fn a_long_list_is_split_into_messages_that_fit() {
    let offer = |line: u32, length: usize| Offer {
        token: token(),
        target: Target::HostsLine { line },
        present: Value::Line(Bytes(vec![b'a'; length])),
    };
    let mut offers: Vec<Offer> = (0..20_000).map(|line| offer(line, 40)).collect();
    let expected = offers.clone();
    offers.insert(7000, offer(0, MAX_MESSAGE));
    assert_eq!(encode(&offers), None);

    let pages = target_pages(offers);
    assert!(pages.len() > 3);
    let mut seen = Vec::new();
    for (number, page) in pages.iter().enumerate() {
        let line = encode(page).unwrap();
        assert!(line.len() <= MAX_MESSAGE);
        assert_eq!(decode::<Reply>(&line).as_ref(), Some(page));
        let Reply::Targets {
            offers,
            left_out,
            more,
        } = page
        else {
            panic!("{page:?}");
        };
        assert_eq!((*left_out, *more), (1, number + 1 < pages.len()));
        seen.extend(offers.clone());
    }
    assert_eq!(seen, expected);
    assert_eq!(target_pages(vec![]).len(), 1);
}

#[test]
fn a_message_over_the_limit_is_neither_sent_nor_read() {
    let text = |length: usize| "a".repeat(length - 3);
    let longest = encode(&text(MAX_MESSAGE)).unwrap();
    assert_eq!(longest.len(), MAX_MESSAGE);
    assert_eq!(decode(&longest), Some(text(MAX_MESSAGE)));
    assert_eq!(encode(&text(MAX_MESSAGE + 1)), None);

    let mut longer = b" ".to_vec();
    longer.extend(&longest);
    assert_eq!(decode::<String>(&longer), None);
    assert_eq!(decode::<String>(b"\"cut\""), None);
    assert_eq!(decode::<String>(b"\"whole\"\n"), Some("whole".into()));
}

#[test]
fn journal_records() {
    fixed(&[(
        Record {
            schema: SCHEMA,
            change: ChangeId(4),
            session: SessionId(3),
            boot: BootId("b".into()),
            user_sid: "S-1-5-21-1-2-3-1001".into(),
            entry: EntryId("adapter_dns_automatic".into()),
            target: dns(),
            old: Value::Servers("192.0.2.1".into()),
            new: Value::Absent,
            state: State::Prepared,
        },
        concat!(
            r#"{"schema":1,"change":4,"session":3,"boot":"b","user_sid":"S-1-5-21-1-2-3-1001","#,
            r#""entry":"adapter_dns_automatic","#,
            r#""target":{"type":"adapter_dns","data":{"adapter":"{A}","family":"v4"}},"#,
            r#""old":{"type":"servers","data":"192.0.2.1"},"new":{"type":"absent"},"state":"prepared"}"#
        ),
    )]);
    fixed_enum(&[
        (State::Prepared, r#""prepared""#),
        (State::Applied, r#""applied""#),
        (State::NotApplied, r#""not_applied""#),
        (State::Unclear, r#""unclear""#),
        (State::Verified, r#""verified""#),
        (State::NotVerified, r#""not_verified""#),
        (State::NeedsRestart, r#""needs_restart""#),
        (State::UndoPrepared, r#""undo_prepared""#),
        (State::Undone, r#""undone""#),
    ]);
}

#[test]
fn a_request_with_anything_extra_is_refused() {
    let good = r#"{"type":"cancel","data":{"request":1}}"#;
    assert!(serde_json::from_str::<Request>(good).is_ok());
    for bad in [
        r#"{"type":"cancel","data":{"request":1},"path":"x"}"#,
        r#"{"type":"probe","data":{"probe":"read_file"}}"#,
        r#"{"type":"run","data":{"command":"x"}}"#,
        r#"{"type":"hello","data":{"protocol":1,"language":"ru","path":"x"}}"#,
        r#"{"type":"apply","data":{"plan":{"steps":[],"force":true}}}"#,
        r#"{"type":"apply","data":{"plan":{"steps":[{"entry":"a","token":null,"value":{"type":"absent"},"key":"x"}]}}}"#,
        r#"{"type":"apply","data":{"plan":{"steps":[{"entry":"a","token":null,"value":{"type":"line","data":"0"}}]}}}"#,
        r#"{"type":"apply","data":{"plan":{"steps":[{"entry":"a","token":null,"value":{"type":"line","data":"+1"}}]}}}"#,
    ] {
        assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
    }
}
