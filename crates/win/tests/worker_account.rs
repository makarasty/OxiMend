//! The checks at both ends of the pipe, with the app and the worker under different accounts.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

mod worker_support;

use std::{
    io,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use mend_win::worker::{
    account::{current_user, is_account},
    client::Link,
    host::{self, Limits, Start, check_client},
    message::{Language, Reply, Request, Welcome},
    pipe::{Event, Pipe, read_line, send},
};
use worker_support::{LAUNCHER_RIGHTS, Peer, Place, User, disposable, given, myself, obey};

const LIMIT: Duration = Duration::from_secs(20);

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| match order {
        ["talk", pipe, worker] => {
            let start = Start {
                pipe: (*pipe).into(),
                app_pid: std::process::id(),
                user: current_user()?,
            };
            let mut link = Link::open(&start, &given(worker), LIMIT, Arc::new(Event::new()?))?;
            let welcome = link.hello(Language::En, LIMIT)?;
            link.send(&Request::Ping {}, LIMIT)?;
            let reply: Reply = link.receive(LIMIT)?;
            Ok(format!("{welcome:?} {reply:?}"))
        }
        ["knock", pipe] => {
            let pipe = Pipe::connect(pipe)?;
            send(&pipe, &"knock", LIMIT, &Event::new()?)?;
            // Closing now would throw the line away before it is read.
            thread::sleep(Duration::from_secs(5));
            Ok("in".into())
        }
        _ => Err(io::ErrorKind::InvalidInput.into()),
    });
}

fn limits() -> Limits {
    Limits {
        connect: LIMIT,
        ..Limits::default()
    }
}

/// Serves one app from this process, which stands for the worker of another administrator.
fn serve(place: &Place, start: &Start) -> thread::JoinHandle<io::Result<()>> {
    let (base, start) = (place.base(), start.clone());
    thread::spawn(move || {
        host::run(
            &start,
            &base,
            limits(),
            &|_, _, _| Ok(false),
            |Request::Ping {}, session| session.reply(&Reply::Pong {}),
        )
    })
}

fn start_for(peer: &Peer, user: &User) -> Start {
    Start {
        app_pid: peer.pid,
        user: user.sid.clone(),
        ..Start::new().unwrap()
    }
}

#[test]
fn an_app_and_a_worker_under_different_accounts_accept_each_other() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    assert_ne!(user.sid, current_user().unwrap());
    let app = Peer::new(&place, Some(&user));
    let start = start_for(&app, &user);
    let worker = serve(&place, &start);
    let handle = app.give(&myself(), LAUNCHER_RIGHTS);

    let answer = app.ask(&["talk", &start.pipe, &handle]);

    assert_eq!(answer, "Ready Pong");
    app.kill();
    worker.join().unwrap().unwrap();
}

#[test]
fn the_app_refuses_a_pipe_of_another_process() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let app = Peer::new(&place, Some(&user));
    let other = Peer::new(&place, None);
    let start = start_for(&app, &user);
    let worker = serve(&place, &start);
    let handle = app.give(&other.process, LAUNCHER_RIGHTS);

    let answer = app.ask(&["talk", &start.pipe, &handle]);

    assert_eq!(answer, "error PermissionDenied");
    assert!(worker.join().unwrap().is_err());
}

#[test]
fn another_user_cannot_open_the_pipe() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let me = current_user().unwrap();
    let mine = Start::new().unwrap();
    let _pipe = Pipe::create(&mine.pipe, &me).unwrap();
    assert_eq!(
        stranger.ask(&["knock", &mine.pipe]),
        "error PermissionDenied"
    );
    Pipe::connect(&mine.pipe).expect("the account in the access list gets in");

    // The other way round: an administrator who is not on the list stays out as well.
    let theirs = Start::new().unwrap();
    let _pipe = Pipe::create(&theirs.pipe, &user.sid).unwrap();
    let error = Pipe::connect(&theirs.pipe).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(stranger.ask(&["knock", &theirs.pipe]), "in");
}

#[test]
fn the_worker_refuses_a_wrong_process_and_a_wrong_account() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let app = Peer::new(&place, Some(&user));
    let right = start_for(&app, &user);
    let pipe = Pipe::create(&right.pipe, &user.sid).unwrap();
    app.tell(&["knock", &right.pipe]);
    let stop = Event::new().unwrap();
    pipe.accept(LIMIT, &stop).unwrap();
    read_line(&pipe, &mut Vec::new(), LIMIT, &stop).unwrap();

    check_client(&pipe, &right).unwrap();
    let wrong_process = Start {
        app_pid: std::process::id(),
        ..right.clone()
    };
    let wrong_account = Start {
        user: current_user().unwrap(),
        ..right
    };
    for wrong in [wrong_process, wrong_account] {
        let error = check_client(&pipe, &wrong).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}

#[test]
fn the_worker_starts_nothing_for_a_wrong_process() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let other = Peer::new(&place, None);
    let folder = place.base().join("OxiMend");
    let greet = |start: &Start| {
        let stop = Arc::new(Event::new().unwrap());
        Link::open(start, &myself(), LIMIT, stop)
            .unwrap()
            .hello(Language::En, LIMIT)
    };

    // We connect, the worker was started for the other process.
    let theirs = Start {
        app_pid: other.pid,
        ..Start::new().unwrap()
    };
    let worker = serve(&place, &theirs);
    assert!(greet(&theirs).is_err());
    let error = worker.join().unwrap().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

    // The other way round, still under the right account.
    let ours = Start::new().unwrap();
    let worker = serve(&place, &ours);
    let handle = other.give(&myself(), LAUNCHER_RIGHTS);
    let answer = other.ask(&["talk", &ours.pipe, &handle]);
    assert!(answer.starts_with("error "), "{answer}");
    let error = worker.join().unwrap().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(!folder.exists());

    let ours = Start::new().unwrap();
    let worker = serve(&place, &ours);
    assert_eq!(greet(&ours).unwrap(), Welcome::Ready {});
    worker.join().unwrap().unwrap();
    assert!(folder.exists());
}

#[test]
fn a_worker_without_an_app_leaves() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let started = Instant::now();
    let ended = host::run(
        &Start::new().unwrap(),
        &place.base(),
        Limits {
            connect: Duration::from_millis(300),
            ..Limits::default()
        },
        &|_, _, _| Ok(false),
        |Request::Ping {}, _| Ok(()),
    );
    assert_eq!(ended.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn only_the_expected_arguments_are_accepted() {
    let good = Start::new().unwrap();
    let parse = |line: &str| Start::parse(line.split(' ').map(Into::into));
    assert_eq!(parse(&good.to_string()), Some(good.clone()));
    let (pipe, user) = (&good.pipe, &good.user);
    for bad in [
        format!("{pipe} 1"),
        format!("{pipe} 1 {user} --yes"),
        format!("{pipe} x {user}"),
        format!("{pipe} 1 WD"),
        format!("{pipe} 1 S-1-1-0"),
        format!("..\\{} 1 {user}", &pipe[3..]),
    ] {
        assert_eq!(parse(&bad), None, "{bad}");
    }
    assert!(is_account("S-1-12-1-1-2-3-4"));
    assert!(!is_account("S-1-5-21-1)(A;;GA;;;WD"));
}
