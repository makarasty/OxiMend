//! Alone in its binary: the rules hold for the whole process and cannot be taken back.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

mod worker_support;

use std::{fs, io, process::Command};

use mend_win::worker::harden;
use worker_support::{Peer, Place, User, disposable, obey};

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| {
        let ["junction", link, target] = order else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        junction(link, target);
        Ok("ok".into())
    });
}

fn junction(link: &str, target: &str) {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J", link, target])
        .output()
        .unwrap();
    assert!(made.status.success());
}

#[test]
fn a_junction_of_an_ordinary_user_is_not_followed() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let base = place.base();
    let (target, theirs, ours) = (base.join("target"), base.join("theirs"), base.join("ours"));
    fs::create_dir(&target).unwrap();
    fs::write(target.join("file"), "").unwrap();
    let [to, from] = [&target, &theirs].map(|path| path.to_str().unwrap());
    assert_eq!(stranger.ask(&["junction", from, to]), "ok");
    junction(ours.to_str().unwrap(), to);
    fs::read(theirs.join("file")).unwrap();
    fs::read(ours.join("file")).unwrap();

    harden::apply().unwrap();
    assert!(fs::read(theirs.join("file")).is_err());
    fs::read(ours.join("file")).unwrap();
}
