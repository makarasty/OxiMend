//! The protected folder against a second user: squatting, writing, reading and links.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

mod worker_support;

use std::{
    env,
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Command,
    ptr,
};

use mend_core::journal::Store;
use mend_win::worker::{
    account::current_user,
    folder::{Folder, Target},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        DACL_SECURITY_INFORMATION, SetKernelObjectSecurity,
    },
    Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, WRITE_DAC},
    System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
        PAGE_READWRITE, UnmapViewOfFile,
    },
};
use worker_support::{Peer, Place, User, disposable, obey, run, with_consent};

const DENIED: &str = "error PermissionDenied";
const ADMINISTRATORS: &str = "*S-1-5-32-544";
const ONLY_US: [&str; 4] = [
    "/inheritance:r",
    "/grant:r",
    "*S-1-5-18:(OI)(CI)F",
    "*S-1-5-32-544:(OI)(CI)F",
];

#[test]
#[ignore = "the second process of the tests here"]
fn peer() {
    // What this process keeps open from one order to the next.
    let mut held = None;
    let mut view = None;
    obey(|order| {
        match order {
            ["write", path] => fs::write(path, "theirs")?,
            ["read", path] => return fs::read_to_string(path),
            ["mkdir", path] => fs::create_dir(path)?,
            ["remove", path] => fs::remove_dir_all(path)?,
            ["rename", from, to] => fs::rename(from, to)?,
            ["junction", link, target] => junction(link, target)?,
            ["icacls", arguments @ ..] => run("icacls", arguments),
            ["hold", path] => held = Some(OpenOptions::new().read(true).share_mode(0).open(path)?),
            ["hold rights", path] => {
                held = Some(OpenOptions::new().access_mode(WRITE_DAC).open(path)?);
            }
            ["use rights"] => open_to_everybody(held.as_ref().unwrap())?,
            ["map", path] => {
                view = Some(View::new(
                    &OpenOptions::new().read(true).write(true).open(path)?,
                )?);
            }
            ["release"] => (held, view) = (None, None),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        Ok("ok".into())
    });
}

fn junction(link: &str, target: &str) -> io::Result<()> {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J", link, target])
        .output()?;
    if made.status.success() {
        Ok(())
    } else {
        Err(io::Error::other("mklink failed"))
    }
}

fn open_to_everybody(file: &File) -> io::Result<()> {
    let text: Vec<u16> = "D:(A;;FA;;;WD)\0".encode_utf16().collect();
    let mut descriptor = ptr::null_mut();
    // SAFETY: a zero-terminated text, live pointers, and a descriptor that is freed after its use.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            ptr::null_mut(),
        ) != 0
            && SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION, descriptor)
                != 0
    };
    let error = io::Error::last_os_error();
    // SAFETY: null or allocated by the conversion.
    unsafe { LocalFree(descriptor) };
    if ok { Ok(()) } else { Err(error) }
}

/// A file mapped for writing. It stays writable after every handle is closed.
struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl View {
    fn new(file: &File) -> io::Result<Self> {
        // SAFETY: an open file, no attributes and no name. The section handle is closed right away;
        // the view keeps the section.
        let view = unsafe {
            let section = CreateFileMappingW(
                file.as_raw_handle(),
                ptr::null(),
                PAGE_READWRITE,
                0,
                0,
                ptr::null(),
            );
            if section.is_null() {
                return Err(io::Error::last_os_error());
            }
            let section = OwnedHandle::from_raw_handle(section);
            MapViewOfFile(section.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 0)
        };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(view))
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: a view of ours that is not used again.
        unsafe { UnmapViewOfFile(self.0) };
    }
}

/// Sends an order whose arguments are paths.
fn ask(peer: &Peer, verb: &str, paths: &[&Path]) -> String {
    let mut order = vec![verb];
    order.extend(paths.iter().map(|path| path.to_str().unwrap()));
    peer.ask(&order)
}

fn icacls(path: &Path, arguments: &[&str]) {
    let mut all = vec![path.to_str().unwrap()];
    all.extend(arguments);
    run("icacls", &all);
}

/// Takes one file into quarantine, with the consent of a user who agrees to everything.
fn take(place: &Place, file: &Path, name: &str) -> io::Result<PathBuf> {
    with_consent(&place.base(), |session, agreed| {
        session.folder.quarantine(agreed, Target::open(file)?, name)
    })
}

fn in_quarantine(place: &Place) -> usize {
    let folder = place.base().join("OxiMend").join("quarantine");
    fs::read_dir(folder).unwrap().count()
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
fn another_user_gets_nothing() {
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
    folder.journal().unwrap().append(b"record\n").unwrap();

    for (verb, path) in [
        ("write", root.join("new")),
        ("write", root.join("backups").join("new")),
        ("write", root.join("quarantine").join("new")),
        ("write", journal.clone()),
        ("mkdir", root.join("new")),
        ("read", backup.clone()),
        ("read", root.join("lock")),
        ("read", journal.clone()),
        ("hold", journal.clone()),
        ("hold", root.join("lock")),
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
    assert_eq!(ask(&stranger, "hold", &[&own.join("file")]), "ok");
    assert!(fs::read(own.join("file")).is_err(), "it keeps others out");
    assert_eq!(stranger.ask(&["release"]), "ok");
    assert_eq!(ask(&stranger, "rename", &[&own, &elsewhere]), "ok");
    assert_eq!(ask(&stranger, "remove", &[&elsewhere]), "ok");
    assert_eq!(fs::read_to_string(&backup).unwrap(), "old value");
    fs::write(root.join("new"), "ours").unwrap();

    // No worker runs now, and the next one can still start.
    drop(folder);
    assert_eq!(ask(&stranger, "hold", &[&journal]), DENIED);
    let mut own = open(&place).journal().unwrap();
    own.append(b"more\n").unwrap();
    assert_eq!(fs::read_to_string(&journal).unwrap(), "record\nmore\n");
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
    let owner = format!("*{}:(OI)(CI)F", user.sid);
    let path = squat.to_str().unwrap();
    let order = ["icacls", path, "/inheritance:r", "/grant:r", &owner];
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
    let held = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&squat)
        .unwrap();
    let error = Folder::open(&place.base()).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(fs::read_dir(place.base()).unwrap().count(), 1);
    drop(held);
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 1);
}

#[test]
fn a_folder_with_a_good_list_and_a_wrong_owner_is_moved_aside() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let squat = place.base().join("OxiMend");
    assert_eq!(ask(&stranger, "mkdir", &[&squat]), "ok");
    let mut order = vec!["icacls", squat.to_str().unwrap()];
    order.extend(ONLY_US);
    assert_eq!(stranger.ask(&order), "ok");
    assert_eq!(ask(&stranger, "write", &[&squat.join("file")]), DENIED);
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 1);

    // The same list under the right owner.
    let place = Place::new();
    let ours = place.base().join("OxiMend");
    fs::create_dir(&ours).unwrap();
    icacls(&ours, &ONLY_US);
    icacls(&ours, &["/setowner", ADMINISTRATORS]);
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 0);
}

#[test]
fn a_folder_with_a_file_held_open_is_reported() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let squat = place.base().join("OxiMend");
    assert_eq!(ask(&stranger, "mkdir", &[&squat]), "ok");
    assert_eq!(ask(&stranger, "write", &[&squat.join("file")]), "ok");
    assert_eq!(ask(&stranger, "hold", &[&squat.join("file")]), "ok");
    let error = Folder::open(&place.base()).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(set_aside(&place).len(), 0);
    assert_eq!(stranger.ask(&["release"]), "ok");
    drop(open(&place));
    assert_eq!(set_aside(&place).len(), 1);
}

/// Spoils one thing inside the folder in every way that counts, and repairs it each time.
fn check_child(name: &str) {
    if !disposable() {
        return;
    }
    let place = Place::new();
    drop(open(&place));
    let child = place.base().join("OxiMend").join(name);
    let refused = |why: &str| {
        let found = Folder::open(&place.base()).err().map(|e| e.kind());
        assert_eq!(found, Some(io::ErrorKind::PermissionDenied), "{why}");
    };

    icacls(&child, &["/grant", "*S-1-5-32-545:W"]);
    refused("others may write");
    icacls(&child, &["/remove:g", "*S-1-5-32-545"]);
    drop(open(&place));

    let me = format!("*{}", current_user().unwrap());
    icacls(&child, &["/setowner", &me]);
    refused("a wrong owner");
    icacls(&child, &["/setowner", ADMINISTRATORS]);
    drop(open(&place));

    let elsewhere = place.base().join("elsewhere");
    if child.is_dir() {
        let kept = place.base().join("kept");
        fs::create_dir(&elsewhere).unwrap();
        icacls(&elsewhere, &ONLY_US);
        icacls(&elsewhere, &["/setowner", ADMINISTRATORS]);
        fs::rename(&child, &kept).unwrap();
        junction(child.to_str().unwrap(), elsewhere.to_str().unwrap()).unwrap();
        refused("a junction");
        fs::remove_dir(&child).unwrap();
        fs::rename(&kept, &child).unwrap();
    } else {
        fs::hard_link(&child, &elsewhere).unwrap();
        refused("a second name");
        fs::remove_file(&elsewhere).unwrap();
    }
    drop(open(&place));
}

#[test]
fn the_backups_are_checked() {
    check_child("backups");
}

#[test]
fn the_quarantine_is_checked() {
    check_child("quarantine");
}

#[test]
fn the_file_for_damaged_records_is_checked() {
    check_child("damaged");
}

#[test]
fn the_journal_is_checked() {
    check_child("journal");
}

#[test]
fn the_lock_is_checked() {
    check_child("lock");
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
                // The listing itself may show an old time for a folder that is held open.
                let facts = fs::metadata(entry.path()).unwrap();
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
fn quarantine_takes_a_file_away_from_an_owner_who_keeps_a_handle() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let file = place.base().join("file");
    let path = file.to_str().unwrap();

    // What the handle is good for: it opens a file that has become ours.
    assert_eq!(ask(&stranger, "write", &[&file]), "ok");
    assert_eq!(stranger.ask(&["hold rights", path]), "ok");
    icacls(&file, &["/setowner", ADMINISTRATORS]);
    icacls(&file, &["/inheritance:r", "/grant:r", "*S-1-5-32-544:F"]);
    assert_eq!(ask(&stranger, "read", &[&file]), DENIED);
    assert_eq!(stranger.ask(&["use rights"]), "ok");
    assert_eq!(ask(&stranger, "read", &[&file]), "theirs");
    assert_eq!(stranger.ask(&["release"]), "ok");
    fs::remove_file(&file).unwrap();

    assert_eq!(ask(&stranger, "write", &[&file]), "ok");
    assert_eq!(stranger.ask(&["hold rights", path]), "ok");
    assert!(take(&place, &file, "..\\file").is_err());
    assert!(file.exists());
    let taken = take(&place, &file, "1").unwrap();
    assert!(!file.exists());
    stranger.ask(&["use rights"]);
    assert_eq!(ask(&stranger, "read", &[&taken]), DENIED);
    assert_eq!(ask(&stranger, "write", &[&taken]), DENIED);
    assert_eq!(fs::read(&taken).unwrap(), b"theirs");
}

#[test]
fn a_file_that_cannot_be_deleted_stays_and_leaves_no_copy() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
    let file = place.base().join("file");
    assert_eq!(ask(&stranger, "write", &[&file]), "ok");
    assert_eq!(ask(&stranger, "map", &[&file]), "ok");

    assert!(take(&place, &file, "1").is_err());
    assert_eq!(fs::read(&file).unwrap(), b"theirs");
    assert_eq!(in_quarantine(&place), 0);

    assert_eq!(stranger.ask(&["release"]), "ok");
    take(&place, &file, "1").unwrap();
    assert!(!file.exists());
    assert_eq!(in_quarantine(&place), 1);
}

#[test]
fn quarantine_overwrites_nothing_and_loses_no_stream() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let (one, two) = (place.base().join("one"), place.base().join("two"));
    fs::write(&one, "one").unwrap();
    fs::write(&two, "two").unwrap();
    let taken = take(&place, &one, "1").unwrap();
    let error = take(&place, &two, "1").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&taken).unwrap(), b"one");
    assert_eq!(fs::read(&two).unwrap(), b"two");

    let stream = place.base().join("two:more");
    fs::write(&stream, "more").unwrap();
    let error = take(&place, &two, "2").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read(&stream).unwrap(), b"more");
    fs::remove_file(&stream).unwrap();
    take(&place, &two, "2").unwrap();
}

#[test]
fn quarantine_reaches_other_volumes_and_read_only_files() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    // The runner builds on D:, and ProgramData is on C:.
    let exe = env::current_exe().unwrap();
    let file = exe.with_file_name(format!("oximend-{}", worker_support::unique()));
    assert_ne!(
        file.components().next(),
        place.0.components().next(),
        "one volume proves nothing"
    );
    fs::write(&file, "far").unwrap();
    let mut rights = fs::metadata(&file).unwrap().permissions();
    rights.set_readonly(true);
    fs::set_permissions(&file, rights).unwrap();
    let taken = take(&place, &file, "1").unwrap();
    assert!(!file.exists());
    assert_eq!(fs::read(&taken).unwrap(), b"far");
}

#[test]
fn a_path_with_a_zero_in_it_is_refused() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let file = place.base().join("file");
    fs::write(&file, "").unwrap();
    let mut longer = file.clone().into_os_string();
    longer.push("\0.txt");
    let error = Target::open(Path::new(&longer)).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(Target::open(&file).is_ok());
}

#[test]
fn a_link_anywhere_in_the_path_does_not_redirect_a_move() {
    if !disposable() {
        return;
    }
    let (place, user) = (Place::new(), User::new());
    let stranger = Peer::new(&place, Some(&user));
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
        take(&place, &file, name).unwrap();
        assert!(!file.exists());
    }
}
