//! The worker is killed around every record of the journal. The next one explains what it finds.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

mod change_support;
mod worker_support;

use std::{fs, io, path::Path, time::Duration};

use change_support::{App, Loopback, hosts, hosts_with, output, set_dns};
use mend_core::{
    catalogue,
    contract::{EntryId, Fault, IpFamily, Plan, Reply, Request, Scope, Step, Target, Value},
    journal::{BootId, ChangeId, Journal, SessionId, State, Store},
    machine::Machine,
    policy::{self, Tokens},
};
use mend_win::change::{JournalFile, Pc, Side, System};
use worker_support::{
    Peer, Place, alone, disposable, ends_within, kill, myself, obey, pc_support::winhttp_proxy,
    run, with_consent,
};

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| match order {
        ["cut", base, entry, adapter, point] => {
            cut(Path::new(base), entry, adapter, point);
            Ok("still alive".into())
        }
        _ => Err(io::ErrorKind::InvalidInput.into()),
    });
}

/// The real journal, in a process that is killed right before or right after one of its records.
struct Killer {
    file: JournalFile,
    records: u32,
    before: bool,
    at: u32,
}

impl Store for Killer {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        self.file.read()
    }

    fn set_aside(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.set_aside(bytes)
    }

    fn truncate(&mut self, length: usize) -> io::Result<()> {
        self.file.truncate(length)
    }

    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.records += 1;
        if self.records == self.at && self.before {
            kill(&myself());
        }
        self.file.append(line)?;
        if self.records == self.at {
            kill(&myself());
        }
        Ok(())
    }
}

/// Applies an entry and undoes it. `point` says at which record the process dies.
fn cut(base: &Path, entry: &str, adapter: &str, point: &str) {
    let (when, at) = point.split_once(' ').unwrap();
    with_consent(base, |session, agreed| {
        let store = Killer {
            file: session.folder.journal().unwrap(),
            records: 0,
            before: when == "before",
            at: at.parse().unwrap(),
        };
        let files = session.folder.backups();
        let mut journal = Journal::open(store, Scope::System, BootId("cut".into())).unwrap();
        let entry = catalogue::find(entry).unwrap();
        let (mut tokens, mut pc) = (Tokens::new(1), Pc::<System>::change(agreed, &files, CHANGE));
        let fixed = entry.target.fixed();
        let target = fixed
            .clone()
            .unwrap_or_else(|| target_of(entry.id, adapter));
        let value = entry.new_value(&pc.read(&target).unwrap()).unwrap();
        let token = fixed
            .is_none()
            .then(|| tokens.hand_out(entry, vec![target])[0].0);
        let steps = vec![Step {
            entry: EntryId(entry.id.into()),
            token,
            value,
        }];
        let changes = policy::check(&Plan { steps }, Scope::System, &tokens, &mut pc).unwrap();
        journal
            .apply(SESSION, "user", &changes[0], &mut pc)
            .unwrap();
        journal.undo(SESSION, &[], &mut pc);
    });
}

fn target_of(entry: &str, adapter: &str) -> Target {
    let adapter = adapter.into();
    match entry {
        "hosts_line_off" => Target::HostsLine { line: 0 },
        "adapter_dns_automatic" => Target::AdapterDns {
            adapter,
            family: IpFamily::V4,
        },
        _ => Target::Adapter { adapter },
    }
}

fn read(target: &Target) -> Result<Value, Fault> {
    // With no copy of the hosts file to compare with.
    System::read(target, Path::new("none"))
}

const CHANGE: ChangeId = ChangeId(0);
const SESSION: SessionId = SessionId(0);

fn became(state: State) -> Vec<Reply> {
    vec![Reply::Result {
        session: SESSION,
        change: CHANGE,
        state,
        fault: None,
    }]
}

#[test]
fn a_kill_around_any_record_is_explained() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let loopback = Loopback::new();
    let guid = loopback.guid.as_str();
    let _hosts = hosts_with(b"192.0.2.1 a.example\r\n");
    let _proxy = winhttp_proxy();
    run(
        "netsh",
        &["winhttp", "set", "proxy", "a.example:80", "<local>"],
    );
    set_dns(guid, IpFamily::V4, "192.0.2.1");

    for entry in [
        "hosts_line_off",
        "adapter_dns_automatic",
        "winhttp_proxy_off",
        "dns_cache_flush",
        "adapter_restart",
    ] {
        let known = catalogue::find(entry).unwrap();
        let target = known
            .target
            .fixed()
            .unwrap_or_else(|| target_of(entry, guid));
        let old = read(&target).unwrap();
        let new = known.new_value(&old).unwrap();
        // An action has nothing to read that tells whether it ran, and no undo.
        let action = !known.can_be_undone();
        for (point, holds, news) in [
            (
                "after 1",
                &old,
                became(if action {
                    State::Unclear
                } else {
                    State::NotApplied
                }),
            ),
            (
                "before 2",
                &new,
                became(if action {
                    State::Unclear
                } else {
                    State::Applied
                }),
            ),
            ("after 2", &new, became(State::Applied)),
            (
                "after 3",
                &new,
                vec![Reply::Question {
                    change: CHANGE,
                    target: target.clone(),
                    present: new.clone(),
                }],
            ),
            ("before 4", &old, became(State::Undone)),
            ("after 4", &old, vec![]),
        ] {
            if action && !["after 1", "before 2", "after 2"].contains(&point) {
                continue;
            }
            let place = Place::new();
            let worker = Peer::new(&place, None);
            let base = place.base();
            worker.tell(&["cut", base.to_str().unwrap(), entry, guid, point]);
            assert!(
                ends_within(&worker.process, Duration::from_mins(1)),
                "{entry} {point}"
            );
            let holds = if action { &old } else { holds };
            assert_eq!(read(&target).as_ref(), Ok(holds), "{entry} {point}");

            let mut app = App::new(&place);
            assert_eq!(app.news(), news, "{entry} {point}");
            // Finding out has changed nothing on the PC.
            assert_eq!(read(&target).as_ref(), Ok(holds), "{entry} {point}");
            if holds == &old {
                assert_eq!(app.undo(SESSION), [], "{entry} {point}");
            } else if point == "after 3" {
                let settle = Request::Settle {
                    change: CHANGE,
                    finish: true,
                };
                assert_eq!(app.ask(&settle), became(State::Undone), "{entry}");
                assert_eq!(app.shown.lock().unwrap().len(), 1, "{entry}");
            } else {
                app.undone((SESSION, CHANGE));
            }
            assert_eq!(read(&target).as_ref(), Ok(&old), "{entry} {point}");
            let copies = fs::read_dir(base.join(r"OxiMend\backups")).unwrap();
            assert_eq!(copies.count(), 0, "{entry} {point}");
        }
    }
    assert_eq!(fs::read(hosts()).unwrap(), b"192.0.2.1 a.example\r\n");
}

#[test]
fn an_adapter_left_off_in_the_middle_is_asked_about() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let loopback = Loopback::new();
    let target = Target::Adapter {
        adapter: loopback.guid.clone(),
    };
    let id = loopback.device_id();
    for finish in [true, false] {
        let place = Place::new();
        let worker = Peer::new(&place, None);
        let base = place.base();
        worker.tell(&[
            "cut",
            base.to_str().unwrap(),
            "adapter_restart",
            &loopback.guid,
            "after 1",
        ]);
        assert!(ends_within(&worker.process, Duration::from_mins(1)));
        // Where a kill between "off" and "on" would leave it.
        run("pnputil", &["/disable-device", &id]);

        let mut app = App::new(&place);
        let present = Value::AdapterDown;
        assert_eq!(
            app.news(),
            [Reply::Question {
                change: CHANGE,
                target: target.clone(),
                present: present.clone()
            }]
        );
        assert_eq!(read(&target), Ok(present));
        let state = if finish {
            State::Applied
        } else {
            State::Unclear
        };
        let settle = Request::Settle {
            change: CHANGE,
            finish,
        };
        assert_eq!(app.ask(&settle), became(state));
        let now = if finish {
            Value::AdapterUp
        } else {
            Value::AdapterDown
        };
        assert_eq!(read(&target), Ok(now));
        // Leaving everything as it is needs no question of the worker's own.
        assert_eq!(app.shown.lock().unwrap().len(), usize::from(finish));
        output("pnputil", &["/enable-device", &id]);
    }
}
