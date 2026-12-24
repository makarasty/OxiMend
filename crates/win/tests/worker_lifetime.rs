//! Consent, the idle limit, and what each side does when the other one dies.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

mod worker_support;

use std::{
    fs, io, panic,
    path::Path,
    process,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use mend_core::contract::{Language, PROTOCOL, Reply, Request};
use mend_win::worker::{
    account::current_user,
    client::Link,
    host::{self, Limits, Session, Start},
    message::{Trouble, Welcome},
    pipe::Event,
};
use serde::{Deserialize, Serialize};
use worker_support::{
    LAUNCHER_RIGHTS, Peer, Place, READY, disposable, ends_within, failure, given, myself, obey, say,
};

const LIMIT: Duration = Duration::from_secs(20);
const MOMENT: Duration = Duration::from_millis(500);
/// How soon a side has to be gone after the other one.
const SOON: Duration = Duration::from_secs(5);

/// Stands for the requests to come: one that takes time and one that needs consent.
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Job {
    Ping {},
    Slow {
        name: String,
    },
    Change {
        name: String,
    },
    /// Runs until it is cancelled.
    Long {},
    #[serde(skip_deserializing)]
    Unknown {},
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum News {
    Started {},
    Done {},
    Declined {},
    Cancelled {},
}

fn work(job: Job, session: &Session<'_>) -> io::Result<()> {
    let done = |name: &str| fs::write(session.folder.path().join(name), "");
    match job {
        Job::Slow { name } => {
            session.reply(&News::Started {})?;
            thread::sleep(Duration::from_millis(1500));
            done(&name)?;
        }
        Job::Change { name } => {
            if session.agreed(std::slice::from_ref(&name))?.is_none() {
                return session.reply(&News::Declined {});
            }
            done(&name)?;
        }
        Job::Long {} => {
            session.reply(&News::Started {})?;
            let started = Instant::now();
            while started.elapsed() < LIMIT {
                if session.cancelled() {
                    return session.reply(&News::Cancelled {});
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        Job::Ping {} | Job::Unknown {} => {}
    }
    session.reply(&News::Done {})
}

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| match order {
        ["host", pipe, app, user, base, connect] => {
            let start = Start {
                pipe: (*pipe).into(),
                app_pid: app.parse().unwrap(),
                user: (*user).into(),
            };
            let limits = Limits {
                connect: Duration::from_millis(connect.parse().unwrap()),
                ..Limits::default()
            };
            // Agrees at the worst moment: when the app is gone.
            let consent = |_, _: &[String], stop: &dyn Fn() -> bool| {
                say("asked");
                while !stop() {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(true)
            };
            let ended = host::run(&start, Path::new(base), limits, &consent, |_| Ok(work));
            process::exit(i32::from(ended.is_err()))
        }
        ["app", pipe, worker, point] => {
            let ended = act_as_app(pipe, worker, point).unwrap_err();
            say(&failure(&ended));
            process::exit(0)
        }
        _ => Err(io::ErrorKind::InvalidInput.into()),
    });
}

/// Goes as far as `point`, says so, and then waits for the worker. Ends with an error.
fn act_as_app(pipe: &str, worker: &str, point: &str) -> io::Result<()> {
    let start = Start {
        pipe: pipe.into(),
        app_pid: process::id(),
        user: current_user()?,
    };
    let worker = given(worker);
    if point == "nothing" {
        say("here");
        thread::sleep(LIMIT);
    }
    if point == "search" {
        say("here");
    }
    let mut link = Link::open(&start, &worker, LIMIT, Arc::new(Event::new()?))?;
    if point != "connected" {
        assert_eq!(link.hello(Language::En, LIMIT)?, READY);
    }
    if point == "job" {
        for name in ["first", "second"] {
            link.send(&Job::Slow { name: name.into() }, LIMIT)?;
        }
        assert_eq!(link.receive::<News>(LIMIT)?, News::Started {});
    }
    if point == "dialog" {
        link.send(
            &Job::Change {
                name: "change".into(),
            },
            LIMIT,
        )?;
    }
    say("here");
    loop {
        link.receive::<News>(LIMIT)?;
    }
}

/// Two processes that have reached `point`. The connection may take `connect` milliseconds.
fn both_at(place: &Place, point: &str, connect: u32) -> (Peer, Peer) {
    let (app, worker) = (Peer::new(place, None), Peer::new(place, None));
    let start = Start::new().unwrap();
    let handle = app.give(&worker.process, LAUNCHER_RIGHTS);
    if point != "search" {
        worker.tell(&[
            "host",
            &start.pipe,
            &app.pid.to_string(),
            &start.user,
            place.base().to_str().unwrap(),
            &connect.to_string(),
        ]);
    }
    app.tell(&["app", &start.pipe, &handle, point]);
    assert_eq!(app.hear(), "here");
    if point == "dialog" {
        assert_eq!(worker.hear(), "asked");
    }
    (app, worker)
}

#[test]
fn the_worker_ends_when_the_app_is_killed() {
    if !disposable() {
        return;
    }
    for (point, connect) in [
        ("nothing", 3000),
        ("connected", 20_000),
        ("ready", 20_000),
        ("dialog", 20_000),
    ] {
        let place = Place::new();
        let (app, worker) = both_at(&place, point, connect);
        assert!(!ends_within(&worker.process, MOMENT), "{point}: too early");
        app.kill();
        assert!(ends_within(&worker.process, SOON), "{point}");
        assert!(!place.base().join("OxiMend").join("change").exists());
    }
}

#[test]
fn a_change_in_progress_is_finished_and_the_next_one_is_not_started() {
    if !disposable() {
        return;
    }
    for killed in [true, false] {
        let place = Place::new();
        let (app, worker) = both_at(&place, "job", 20_000);
        if killed {
            app.kill();
            assert!(ends_within(&worker.process, SOON));
        } else {
            thread::sleep(SOON);
        }
        let folder = place.base().join("OxiMend");
        assert!(folder.join("first").exists());
        assert_eq!(folder.join("second").exists(), !killed);
    }
}

#[test]
fn the_app_notices_when_the_worker_is_killed() {
    if !disposable() {
        return;
    }
    for point in ["search", "connected", "ready", "job", "dialog"] {
        let place = Place::new();
        let (app, worker) = both_at(&place, point, 20_000);
        assert!(!ends_within(&app.process, MOMENT), "{point}: too early");
        worker.kill();
        assert!(ends_within(&app.process, SOON), "{point}");
        let expected = if point == "search" {
            "error Other"
        } else {
            "error UnexpectedEof"
        };
        assert_eq!(app.hear(), expected, "{point}");
    }
}

type Answer = fn(Language, &[String], &dyn Fn() -> bool) -> io::Result<bool>;

/// A worker on a thread of this process, and a connection to it that has said hello.
fn connected(
    place: &Place,
    idle: Duration,
    consent: Answer,
) -> (Link, thread::JoinHandle<io::Result<()>>) {
    let start = Start::new().unwrap();
    let worker = {
        let (start, base) = (start.clone(), place.base());
        let limits = Limits {
            idle,
            ..Limits::default()
        };
        thread::spawn(move || host::run(&start, &base, limits, &consent, |_| Ok(work)))
    };
    let stop = Arc::new(Event::new().unwrap());
    let mut link = Link::open(&start, &myself(), LIMIT, stop).unwrap();
    assert_eq!(link.hello(Language::En, LIMIT).unwrap(), READY);
    (link, worker)
}

fn ask(link: &mut Link, job: &Job) -> io::Result<News> {
    link.send(job, LIMIT)?;
    link.receive(LIMIT)
}

#[test]
fn an_idle_worker_leaves_and_a_busy_one_stays() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let idle = Duration::from_millis(1500);
    let (mut link, worker) = connected(&place, idle, |_, _, _| Ok(false));
    for _ in 0..5 {
        thread::sleep(MOMENT);
        assert_eq!(ask(&mut link, &Job::Ping {}).unwrap(), News::Done {});
    }
    let silent = Instant::now();
    let error = link.receive::<News>(LIMIT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert!(silent.elapsed() > MOMENT && silent.elapsed() < SOON);
    worker.join().unwrap().unwrap();
}

#[test]
fn nothing_changes_without_consent() {
    static ASKED: AtomicU32 = AtomicU32::new(0);
    if !disposable() {
        return;
    }
    let place = Place::new();
    let folder = place.base().join("OxiMend");
    // Agrees to one change only, and sees which one it is asked about.
    let (mut link, worker) = connected(&place, LIMIT, |_, changes, _| {
        ASKED.fetch_add(1, Ordering::Relaxed);
        Ok(changes == ["wanted"])
    });
    for (name, news) in [("unwanted", News::Declined {}), ("wanted", News::Done {})] {
        assert_eq!(
            ask(&mut link, &Job::Change { name: name.into() }).unwrap(),
            news
        );
        assert_eq!(folder.join(name).exists(), name == "wanted");
    }
    assert_eq!(ASKED.load(Ordering::Relaxed), 2);
    drop(link);
    worker.join().unwrap().unwrap();

    // A dialog that cannot be shown is not a yes either.
    let (mut link, worker) = connected(&place, LIMIT, |_, _, _| Err(io::ErrorKind::Other.into()));
    ask(
        &mut link,
        &Job::Change {
            name: "other".into(),
        },
    )
    .unwrap_err();
    assert!(worker.join().unwrap().is_err());
    assert!(!folder.join("other").exists());
}

#[test]
fn an_unknown_request_closes_the_connection() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let (mut link, worker) = connected(&place, LIMIT, |_, _, _| Ok(false));
    assert_eq!(ask(&mut link, &Job::Ping {}).unwrap(), News::Done {});
    let error = ask(&mut link, &Job::Unknown {}).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    let ended = worker.join().unwrap().unwrap_err();
    assert_eq!(ended.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn an_app_of_another_version_is_told_so() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let start = Start::new().unwrap();
    let worker = {
        let (start, base) = (start.clone(), place.base());
        let never: Answer = |_, _, _| Ok(false);
        thread::spawn(move || host::run(&start, &base, Limits::default(), &never, |_| Ok(work)))
    };
    let stop = Arc::new(Event::new().unwrap());
    let mut link = Link::open(&start, &myself(), LIMIT, stop).unwrap();
    let hello = Request::Hello {
        protocol: PROTOCOL + 1,
        language: Language::En,
    };
    // As plain JSON: the link sends no greeting of another version.
    link.send(&serde_json::to_value(&hello).unwrap(), LIMIT)
        .unwrap();
    // The same number as from a worker that is ready, but this one leaves.
    assert_eq!(link.receive::<Welcome>(LIMIT).unwrap(), READY);
    let error = link.receive::<Reply>(LIMIT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    worker.join().unwrap().unwrap();
    assert!(!place.base().join("OxiMend").exists());
}

#[test]
fn an_app_that_floods_the_worker_is_cut_off() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let (mut link, worker) = connected(&place, LIMIT, |_, _, _| Ok(false));
    let slow = Job::Slow {
        name: "slow".into(),
    };
    assert_eq!(ask(&mut link, &slow).unwrap(), News::Started {});
    for _ in 0..20 {
        link.send(&Job::Ping {}, LIMIT).unwrap();
    }
    let ended = worker.join().unwrap().unwrap_err();
    assert_eq!(ended.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn a_cancel_reaches_the_running_request_and_spares_the_next_one() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    // Agrees at once, except to one change, where only a cancel ends the question.
    let (mut link, worker) = connected(&place, LIMIT, |_, changes, stop| {
        while changes == ["asked"] && !stop() {
            thread::sleep(Duration::from_millis(10));
        }
        Ok(true)
    });
    let canceller = link.canceller();

    // The worker does not count these two, so they may not take a number here.
    let hello = Request::Hello {
        protocol: PROTOCOL,
        language: Language::En,
    };
    for uncounted in [hello, Request::Cancel { request: 1 }] {
        let error = link.send(&uncounted, LIMIT).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    // From another thread, while this one waits for the reply.
    let running = link.send(&Job::Long {}, LIMIT).unwrap();
    assert_eq!(running, 1);
    assert_eq!(link.receive::<News>(LIMIT).unwrap(), News::Started {});
    thread::scope(|scope| {
        scope.spawn(|| {
            // Requests that are over or still to come do not matter to the running one.
            canceller.cancel(running - 1, LIMIT).unwrap();
            canceller.cancel(running + 1, LIMIT).unwrap();
            thread::sleep(MOMENT);
            canceller.cancel(running, LIMIT).unwrap();
        });
        let started = Instant::now();
        assert_eq!(link.receive::<News>(LIMIT).unwrap(), News::Cancelled {});
        assert!(started.elapsed() >= MOMENT / 2);
    });

    // Each by its own number, the second while it still waits for its turn.
    let change = |name: &str| Job::Change { name: name.into() };
    let first = link.send(&Job::Long {}, LIMIT).unwrap();
    let second = link.send(&Job::Long {}, LIMIT).unwrap();
    link.send(&change("wanted"), LIMIT).unwrap();
    assert_eq!(first, running + 1, "the early cancel above named this one");
    canceller.cancel(second, LIMIT).unwrap();
    assert_eq!(link.receive::<News>(LIMIT).unwrap(), News::Started {});
    let error = link.receive::<News>(MOMENT).unwrap_err();
    assert_eq!(
        error.kind(),
        io::ErrorKind::TimedOut,
        "the first one runs on"
    );
    canceller.cancel(first, LIMIT).unwrap();
    for news in [
        News::Cancelled {},
        News::Started {},
        News::Cancelled {},
        News::Done {},
    ] {
        assert_eq!(link.receive::<News>(LIMIT).unwrap(), news);
    }

    let asked = link.send(&change("asked"), LIMIT).unwrap();
    thread::sleep(MOMENT);
    canceller.cancel(asked, LIMIT).unwrap();
    assert_eq!(link.receive::<News>(LIMIT).unwrap(), News::Declined {});
    let folder = place.base().join("OxiMend");
    assert!(folder.join("wanted").exists() && !folder.join("asked").exists());

    // The canceller alone does not keep the worker.
    drop(link);
    worker.join().unwrap().unwrap();
    let error = canceller.cancel(asked, LIMIT).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
}

#[test]
fn a_panic_in_a_request_ends_the_worker() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let start = Start::new().unwrap();
    let worker = {
        let (start, base) = (start.clone(), place.base());
        let never: Answer = |_, _, _| Ok(false);
        thread::spawn(move || {
            host::run(&start, &base, Limits::default(), &never, |_| {
                // Like a panic, without the report: reading the symbols for it took a slow runner longer than
                // LIMIT, and the pipe stays open until then.
                Ok(|_: Job, _: &Session<'_>| panic::resume_unwind(Box::new("on purpose")))
            })
        })
    };
    let stop = Arc::new(Event::new().unwrap());
    let mut link = Link::open(&start, &myself(), LIMIT, stop).unwrap();
    assert_eq!(link.hello(Language::En, LIMIT).unwrap(), READY);
    let error = ask(&mut link, &Job::Ping {}).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert!(worker.join().is_err());
}

#[test]
fn the_app_learns_that_another_program_holds_the_folder() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let squat = place.base().join("OxiMend");
    fs::create_dir(&squat).unwrap();
    let held = fs::File::create(squat.join("file")).unwrap();
    for (expected, held) in [
        (Welcome::Trouble(Trouble::FolderHeld {}), Some(held)),
        (READY, None),
    ] {
        let start = Start::new().unwrap();
        let worker = {
            let (start, base) = (start.clone(), place.base());
            let never: Answer = |_, _, _| Ok(false);
            thread::spawn(move || host::run(&start, &base, Limits::default(), &never, |_| Ok(work)))
        };
        let stop = Arc::new(Event::new().unwrap());
        let mut link = Link::open(&start, &myself(), LIMIT, stop).unwrap();
        assert_eq!(link.hello(Language::En, LIMIT).unwrap(), expected);
        drop(link);
        assert_eq!(worker.join().unwrap().is_err(), held.is_some());
    }
}
