//! The protected folder against a second user: squatting, writing, reading and links.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

mod worker_support;

use std::{
    fs, io,
    io::Write,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use mend_win::worker::folder::{Folder, Target};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
use worker_support::{Peer, Place, User, disposable, obey, run};

const DENIED: &str = "error PermissionDenied";

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    obey(|order| {
        match order {
            ["write", path] => fs::write(path, "theirs")?,
            ["read", path] => return fs::read_to_string(path),
            ["mkdir", path] => fs::create_dir(path)?,
            ["remove", path] => fs::remove_dir_all(path)?,
            ["rename", from, to] => fs::rename(from, to)?,
            ["junction", link, target] => {
                let made = Command::new("cmd")
                    .args(["/c", "mklink", "/J", link, target])
                    .output()?;
                if !made.status.success() {
                    return Err(io::Error::other("mklink failed"));
                }
            }
            ["keep-to", path, user] => {
                let owner = format!("*{user}:(OI)(CI)F");
                run("icacls", &[path, "/inheritance:r", "/grant:r", &owner]);
            }
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        Ok("ok".into())
    });
}

/// Sends an order whose arguments are paths.
fn ask(peer: &Peer, verb: &str, paths: &[&Path]) -> String {
    let paths: Vec<_> = paths.iter().map(|p| p.to_str().unwrap()).collect();
    peer.ask(&format!("{verb} {}", paths.join(" ")))
}

fn open(place: &Place) -> Folder {
    Folder::open(&place.base()).unwrap().unwrap()
}

fn set_aside(place: &Place) -> Vec<PathBuf> {
    fs::read_dir(place.base())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("OxiMend.untrusted-"))
        .collect()
}

#[test]
fn another_user_reads_the_journal_and_nothing_else() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let folder = open(&place);
    let root = folder.path();
    let backup = root.join("backups").join("value");
    let journal = root.join("journal");
    fs::write(&backup, "old value").unwrap();
    folder.journal().write_all(b"record\n").unwrap();

    for (verb, path) in [
        ("write", root.join("new")),
        ("write", root.join("backups").join("new")),
        ("write", root.join("quarantine").join("new")),
        ("write", journal.clone()),
        ("mkdir", root.join("new")),
        ("read", backup.clone()),
        ("read", root.join("lock")),
        ("remove", root.to_owned()),
    ] {
        assert_eq!(ask(&stranger, verb, &[&path]), DENIED, "{verb} {path:?}");
    }
    let elsewhere = place.base().join("elsewhere");
    assert_eq!(ask(&stranger, "rename", &[root, &elsewhere]), DENIED);

    // The same user, the same verbs, one folder up.
    let own = place.base().join("own");
    assert_eq!(ask(&stranger, "mkdir", &[&own]), "ok");
    assert_eq!(ask(&stranger, "write", &[&own.join("file")]), "ok");
    assert_eq!(ask(&stranger, "read", &[&own.join("file")]), "theirs");
    assert_eq!(ask(&stranger, "rename", &[&own, &elsewhere]), "ok");
    assert_eq!(ask(&stranger, "remove", &[&elsewhere]), "ok");
    assert_eq!(ask(&stranger, "read", &[&journal]), "record\n");
    assert_eq!(fs::read_to_string(&backup).unwrap(), "old value");
    fs::write(root.join("new"), "ours").unwrap();
}

#[test]
fn a_folder_that_somebody_made_first_is_moved_aside() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let squat = place.base().join("OxiMend");
    assert_eq!(ask(&stranger, "mkdir", &[&squat]), "ok");
    assert_eq!(ask(&stranger, "write", &[&squat.join("journal")]), "ok");

    let folder = open(&place);
    assert_eq!(fs::read(folder.path().join("journal")).unwrap(), b"");
    let aside = set_aside(&place);
    assert_eq!(aside.len(), 1);
    assert_eq!(fs::read(aside[0].join("journal")).unwrap(), b"theirs");
    assert_eq!(ask(&stranger, "write", &[&squat.join("journal")]), DENIED);

    // Our own folder stays, with what is in it.
    fs::write(folder.path().join("mark"), "").unwrap();
    drop(folder);
    assert!(open(&place).path().join("mark").exists());
    assert_eq!(set_aside(&place).len(), 1);
}

#[test]
fn a_folder_that_shuts_administrators_out_is_moved_aside() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let squat = place.base().join("OxiMend");
    assert_eq!(ask(&stranger, "mkdir", &[&squat]), "ok");
    let order = format!("keep-to {} {}", squat.display(), user.sid);
    assert_eq!(stranger.ask(&order), "ok");
    assert!(
        fs::write(squat.join("x"), "").is_err(),
        "or this test proves nothing"
    );

    let folder = open(&place);
    assert_eq!(set_aside(&place).len(), 1);
    assert!(folder.path().join("backups").exists());

    // Give it back to administrators, so the place can be removed.
    let aside = set_aside(&place).remove(0);
    run("takeown", &["/f", aside.to_str().unwrap()]);
    run("icacls", &[aside.to_str().unwrap(), "/reset"]);
}

#[test]
fn a_junction_in_place_of_the_folder_is_not_followed() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let elsewhere = place.base().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let squat = place.base().join("OxiMend");
    assert_eq!(ask(&stranger, "junction", &[&squat, &elsewhere]), "ok");
    fs::write(squat.join("probe"), "").unwrap();
    assert!(elsewhere.join("probe").exists(), "the junction works");

    let folder = open(&place);
    assert!(folder.path().join("journal").exists());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 1);
    assert_eq!(set_aside(&place).len(), 1);
}

#[test]
fn a_folder_of_ours_that_others_may_change_is_moved_aside() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    // Inherits the right of every user to write.
    fs::create_dir(place.base().join("OxiMend")).unwrap();
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 1);
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 1);
}

#[test]
fn a_folder_that_cannot_be_moved_is_not_used() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let squat = place.base().join("OxiMend");
    fs::create_dir(&squat).unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&squat)
        .unwrap();
    assert!(Folder::open(&place.base()).is_err());
    assert_eq!(fs::read_dir(place.base()).unwrap().count(), 1);
    drop(held);
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 1);
}

#[test]
fn a_second_worker_changes_nothing() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let first = open(&place);
    let picture = || {
        let mut all = Vec::new();
        let mut folders = vec![place.base()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let facts = entry.metadata().unwrap();
                if facts.is_dir() {
                    folders.push(entry.path());
                }
                all.push((entry.path(), facts.len(), facts.modified().unwrap()));
            }
        }
        all.sort();
        all
    };
    let before = picture();
    assert!(before.len() >= 5, "{before:?}");
    assert!(Folder::open(&place.base()).unwrap().is_none());
    assert_eq!(picture(), before);
    drop(first);
    assert!(Folder::open(&place.base()).unwrap().is_some());
}

#[test]
fn quarantine_takes_a_file_away_from_its_owner() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let folder = open(&place);
    let file = place.base().join("file");
    assert_eq!(ask(&stranger, "write", &[&file]), "ok");

    let target = Target::open(&file).unwrap();
    assert!(folder.quarantine(&target, "..\\file").is_err());
    let taken = folder.quarantine(&target, "1").unwrap();
    drop(target);

    assert!(!file.exists());
    assert_eq!(fs::read(&taken).unwrap(), b"theirs");
    assert_eq!(ask(&stranger, "read", &[&taken]), DENIED);
    assert_eq!(ask(&stranger, "write", &[&taken]), DENIED);
}

#[test]
fn a_link_anywhere_in_the_path_does_not_redirect_a_move() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let folder = open(&place);
    let base = place.base();
    let victim = base.join("victim");
    fs::create_dir_all(victim.join("sub")).unwrap();
    for file in [victim.join("file"), victim.join("sub").join("file")] {
        fs::write(file, "precious").unwrap();
    }
    let link = base.join("link");
    assert_eq!(ask(&stranger, "junction", &[&link, &victim]), "ok");

    let refused = |path: &Path| {
        assert!(path.exists(), "{path:?} leads nowhere");
        let error = Target::open(path).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{path:?}");
    };
    // The last folder, one further up, and the end of the path.
    refused(&link.join("file"));
    refused(&link.join("sub").join("file"));
    refused(&link);
    refused(&victim);
    let second_name = base.join("second-name");
    fs::hard_link(victim.join("file"), &second_name).unwrap();
    refused(&second_name);
    fs::remove_file(second_name).unwrap();
    assert!(victim.join("file").exists() && victim.join("sub").join("file").exists());

    // The same files by their real path.
    for (name, file) in [
        ("1", victim.join("file")),
        ("2", victim.join("sub").join("file")),
    ] {
        folder
            .quarantine(&Target::open(&file).unwrap(), name)
            .unwrap();
        assert!(!file.exists());
    }
}
