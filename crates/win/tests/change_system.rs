//! The entries of the system on a real Windows, each through the pipe: list, apply, undo.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test stops at the first surprise"
)]

mod change_support;
mod worker_support;

use std::{
    fs, io,
    net::{TcpStream, ToSocketAddrs},
    os::windows::{
        fs::{OpenOptionsExt, symlink_file},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
    time::Duration,
};

use change_support::{
    App, AtEnd, FOREIGN, Loopback, hosts, hosts_with, ipv4_dns, ipv6_dns, output, set_dns,
    set_encrypted_dns, set_profile_dns,
};
use mend_core::{
    contract::{
        Bytes, EntryId, Failure, Fault, IpFamily, Offer, Plan, Precondition, Reason, Refusal,
        Reply, Request, Step, Target, UndoStop, Value, Verdict,
    },
    journal::{ChangeId, SessionId, State, Store},
    machine::Machine,
};
use mend_win::{
    change::{BOOT_KEY, Pc, System},
    worker::folder::Folder,
};
use windows_sys::Win32::{
    Foundation::ERROR_USER_MAPPED_FILE,
    System::Memory::{
        CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
        PAGE_READONLY, UnmapViewOfFile,
    },
};
use worker_support::{
    Place, alone, disposable,
    pc_support::{hosts_folder, winhttp_proxy},
    run, with_consent,
};

const LIMIT: Duration = Duration::from_mins(1);

fn refused(reason: Reason) -> Vec<Reply> {
    vec![Reply::Refused(Refusal { step: 0, reason })]
}

/// The reply to a plan whose target has changed since the question: nothing was even recorded.
fn too_late() -> Vec<Reply> {
    let mut replies = vec![Reply::Progress { step: 0, of: 1 }];
    replies.extend(refused(Reason::Changed));
    replies
}

/// A folder that does not exist, so there is no copy of the hosts file to compare with.
const NO_COPIES: &str = "none";

fn read(target: &Target) -> Result<Value, Fault> {
    Pc::<System>::look(NO_COPIES.as_ref()).read(target)
}

#[test]
fn the_journal_file_keeps_what_was_flushed_and_sets_aside_the_rest() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    let open = || {
        let folder = Folder::open(&place.base()).unwrap().unwrap();
        let journal = folder.journal().unwrap();
        (folder, journal)
    };
    let (folder, mut journal) = open();
    let path = folder.path().to_owned();
    assert_eq!(journal.read().unwrap(), b"");
    journal.append(b"one\n").unwrap();
    journal.append(b"two\ntor").unwrap();
    assert_eq!(journal.read().unwrap(), b"one\ntwo\ntor");
    drop((folder, journal));

    let (_folder, mut journal) = open();
    journal.set_aside(b"tor").unwrap();
    journal.truncate(8).unwrap();
    journal.append(b"three\n").unwrap();
    assert_eq!(journal.read().unwrap(), b"one\ntwo\nthree\n");
    journal.set_aside(b"n").unwrap();
    assert_eq!(fs::read(path.join("damaged")).unwrap(), b"torn");
}

#[test]
fn a_lost_record_is_told_once() {
    if !disposable() {
        return;
    }
    let place = Place::new();
    assert_eq!(App::new(&place).news(), []);
    let folder = place.base().join("OxiMend");
    fs::write(folder.join("journal"), "no record\n").unwrap();
    assert_eq!(App::new(&place).news(), [Reply::RecordLost { line: 0 }]);
    assert_eq!(App::new(&place).news(), []);
    assert_eq!(fs::read(folder.join("damaged")).unwrap(), b"no record\n");
}

#[test]
fn the_name_of_this_start_of_windows_lives_in_memory_only() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    drop(App::new(&place));
    let key = format!(r"HKLM\{BOOT_KEY}");
    let name = output("reg", &["query", &key, "/v", "Id"]);
    assert!(name.contains("REG_SZ"), "{name}");
    drop(App::new(&place));
    assert_eq!(output("reg", &["query", &key, "/v", "Id"]), name);
    // Windows keeps a volatile key out of the file of the hive, so a lasting one cannot live in it.
    let child = output("reg", &["add", &format!(r"{key}\lasting"), "/f"]);
    assert!(child.contains("volatile"), "{child}");
}

/// Everything about the file but its content.
fn hosts_facts() -> String {
    let path = hosts();
    let path = path.to_str().unwrap();
    [
        output("icacls", &[path]),
        output("attrib", &[path]),
        output("cmd", &["/c", "dir", "/q", "/r", "/tc", path]),
    ]
    .concat()
    .lines()
    .filter(|line| !line.contains("bytes"))
    .collect()
}

#[test]
fn a_hosts_line_comes_back_byte_for_byte() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let _hosts = hosts_with(b"");
    let place = Place::new();
    let mut app = App::new(&place);
    for (text, lines) in [
        (
            &b"# ours\r\n192.0.2.1 a.example\r\n\r\n\t192.0.2.2  b.example # why\r\n"[..],
            &[1, 3][..],
        ),
        (
            b"192.0.2.1 a.example\n192.0.2.2 b.example\r\n192.0.2.3 c.example",
            &[0, 1, 2],
        ),
        // A mark of UTF-8 stays the start of the file. Bytes that are no UTF-8 stay as they are.
        (
            b"\xef\xbb\xbf192.0.2.1 a.example\n# \xcf\xf0\xe8\n192.0.2.2 b.example #\xcf\xf0\r\n",
            &[0, 2],
        ),
        (b"# nothing to switch off\n\n", &[]),
        (b"", &[]),
    ] {
        fs::write(hosts(), text).unwrap();
        let facts = hosts_facts();
        let offers = app.offers("hosts_line_off");
        let numbers: Vec<u32> = offers
            .iter()
            .map(|offer| match offer.target {
                Target::HostsLine { line } => line,
                _ => panic!("{offer:?}"),
            })
            .collect();
        assert_eq!(numbers, lines);
        for offer in &offers {
            let Value::Line(Bytes(line)) = &offer.present else {
                panic!("{offer:?}")
            };
            let done = app.applied("hosts_line_off", Some(offer));
            // Two bytes more, right before the line.
            let changed = fs::read(hosts()).unwrap();
            let at = changed.windows(line.len()).position(|w| w == line).unwrap();
            assert_eq!(&changed[at - 2..at], b"# ");
            assert_eq!([&changed[..at - 2], &changed[at..]].concat(), text);
            app.undone(done);
            assert_eq!(fs::read(hosts()).unwrap(), text);
        }
        assert_eq!(hosts_facts(), facts);
    }
    let shown = app.shown.lock().unwrap();
    assert_eq!(
        shown[0],
        "Switch off a line of the hosts file: 192.0.2.1 a.example Can be undone."
    );
    assert_eq!(
        shown[1],
        "Put back a line of the hosts file: 192.0.2.1 a.example"
    );
}

#[test]
fn a_hosts_file_of_another_kind_is_left_alone() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let _hosts = hosts_with(b"\xff\xfe1\0.\0");
    let line = Target::HostsLine { line: 0 };
    assert_eq!(read(&line), Err(Fault::Unsupported));
    fs::write(hosts(), "192.0.2.1 a.example\n").unwrap();
    assert!(matches!(read(&line), Ok(Value::Line(_))));
    assert_eq!(read(&Target::HostsLine { line: 1 }), Ok(Value::Absent));

    // The registry sends Windows to another folder, as malware does.
    let folder = hosts_folder();
    folder.put_text(r"%SystemRoot%\Temp");
    assert_eq!(read(&line), Err(Fault::Unsupported));
    drop(folder);
    assert!(matches!(read(&line), Ok(Value::Line(_))));

    // A link would lead an administrator's write to wherever its owner likes.
    let real = hosts().with_file_name("hosts.oximend");
    fs::rename(hosts(), &real).unwrap();
    symlink_file(&real, hosts()).unwrap();
    let linked = read(&line);
    fs::remove_file(hosts()).unwrap();
    fs::rename(&real, hosts()).unwrap();
    assert_eq!(linked, Err(Fault::Unsupported));
}

/// Whoever made the file read-only gets the reason, and no question whose answer would not count.
#[test]
fn a_hosts_file_that_cannot_be_written_is_refused_before_the_question() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let _hosts = hosts_with(b"192.0.2.1 a.example\r\n");
    let place = Place::new();
    let mut app = App::new(&place);
    let entry = "hosts_line_off";
    let protect = |on: bool| {
        run(
            "attrib",
            &[if on { "+R" } else { "-R" }, hosts().to_str().unwrap()],
        );
    };
    let _writable = AtEnd(|| protect(false));
    let offers = app.offers(entry);
    protect(true);
    let no = refused(Reason::NotMet(Precondition::HostsIsWritable));
    assert_eq!(app.apply(entry, Some(&offers[0])), no);
    assert_eq!(app.asked(), 0);

    protect(false);
    let (session, change) = app.applied(entry, Some(&offers[0]));
    protect(true);
    let why = UndoStop::Fault(Fault::AccessDenied);
    assert_eq!(app.undo(session), [Reply::UndoStopped { change, why }]);
    assert_eq!(app.asked(), 1);
    protect(false);
    app.undone((session, change));

    // The mark would make it larger than what can be read back for the undo.
    let mut large = b"192.0.2.1 a.example\r\n#".to_vec();
    large.resize(16 << 20, b'x');
    fs::write(hosts(), &large).unwrap();
    let offers = app.offers(entry);
    let asked = app.asked();
    assert_eq!(
        app.apply(entry, Some(&offers[0])),
        refused(Reason::Unreadable(Fault::Unsupported))
    );
    assert_eq!(app.asked(), asked);
    assert!(fs::read(hosts()).unwrap() == large);
}

/// A view of a file in memory. Windows does not let anybody shorten the file meanwhile.
struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl View {
    fn new(path: &Path) -> Self {
        let file = fs::File::open(path).unwrap();
        // SAFETY: an open file, no name, and the size of the file. The view outlives the section handle,
        // which is closed once.
        unsafe {
            let section = CreateFileMappingW(
                file.as_raw_handle(),
                ptr::null(),
                PAGE_READONLY,
                0,
                0,
                ptr::null(),
            );
            assert!(!section.is_null(), "{}", io::Error::last_os_error());
            let section = OwnedHandle::from_raw_handle(section);
            let view = MapViewOfFile(section.as_raw_handle(), FILE_MAP_READ, 0, 0, 0);
            assert!(!view.Value.is_null(), "{}", io::Error::last_os_error());
            Self(view)
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: a view of ours that is not used again.
        unsafe { UnmapViewOfFile(self.0) };
    }
}

#[test]
fn a_write_that_fails_half_way_is_taken_back() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let text = b"192.0.2.1 a.example\r\n192.0.2.2 b.example\r\n";
    let _hosts = hosts_with(text);
    let place = Place::new();
    let mut app = App::new(&place);
    let offers = app.offers("hosts_line_off");
    let (session, change) = app.applied("hosts_line_off", Some(&offers[0]));
    let changed = fs::read(hosts()).unwrap();

    // The undo writes the shorter text and then cannot end the file behind it.
    let view = View::new(&hosts());
    let why = UndoStop::Fault(Fault::Os(ERROR_USER_MAPPED_FILE));
    assert_eq!(app.undo(session), [Reply::UndoStopped { change, why }]);
    drop(view);
    assert_eq!(fs::read(hosts()).unwrap(), changed);
    let copies = fs::read_dir(place.base().join(r"OxiMend\backups")).unwrap();
    assert_eq!(copies.count(), 0);
    app.undone((session, change));
    assert_eq!(fs::read(hosts()).unwrap(), text);
}

#[test]
fn a_hosts_file_that_somebody_else_changes_is_not_overwritten() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let _hosts = hosts_with(b"192.0.2.1 a.example\r\n");
    let place = Place::new();
    let mut app = App::new(&place);
    let theirs = "192.0.2.9 theirs.example\r\n192.0.2.1 a.example\r\n";

    // While the question is on the screen.
    let offers = app.offers("hosts_line_off");
    app.meddle(move || fs::write(hosts(), theirs).unwrap());
    assert_eq!(app.apply("hosts_line_off", Some(&offers[0])), too_late());
    assert_eq!(fs::read_to_string(hosts()).unwrap(), theirs);

    // Before the undo.
    let offers = app.offers("hosts_line_off");
    let (session, change) = app.applied("hosts_line_off", Some(&offers[0]));
    fs::write(hosts(), theirs.replace("theirs", "newer")).unwrap();
    let present = Value::Line(Bytes(b"192.0.2.9 newer.example".to_vec()));
    let why = UndoStop::Present(present.clone());
    assert_eq!(app.undo(session), [Reply::UndoStopped { change, why }]);
    let now = fs::read_to_string(hosts()).unwrap();
    assert_eq!(now, theirs.replace("theirs", "newer"));

    // In the last moment, and while an editor holds the file.
    with_consent(&Place::new().base(), |session, agreed| {
        let files = session.folder.backups();
        let mut pc = Pc::<System>::change(agreed, &files, ChangeId(0));
        let (line, new) = (
            Target::HostsLine { line: 0 },
            Value::Line(Bytes(b"#".to_vec())),
        );
        let old = Value::Line(Bytes(b"192.0.2.9 theirs.example".to_vec()));
        assert_eq!(pc.replace(&line, &old, &new), Ok(false));
        let held = fs::OpenOptions::new()
            .append(true)
            .share_mode(7)
            .open(hosts())
            .unwrap();
        assert_eq!(pc.replace(&line, &present, &new), Err(Fault::Os(32)));
        assert_eq!(fs::read_to_string(hosts()).unwrap(), now);
        drop(held);
        assert_eq!(pc.replace(&line, &present, &new), Ok(true));
    });
    assert!(fs::read(hosts()).unwrap().starts_with(b"#\r\n"));
}

fn dns_offers(app: &mut App, guid: &str) -> Vec<Offer> {
    let mut offers = app.offers("adapter_dns_automatic");
    offers.retain(
        |offer| matches!(&offer.target, Target::AdapterDns { adapter, .. } if adapter == guid),
    );
    offers
}

#[test]
fn dns_settings_that_no_record_can_hold_are_left_alone() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let loopback = Loopback::new();
    let guid = loopback.guid.as_str();
    let mut app = App::new(&place);
    let target = Target::AdapterDns {
        adapter: guid.into(),
        family: IpFamily::V4,
    };
    // Servers for one network only.
    set_dns(guid, IpFamily::V4, "192.0.2.1");
    set_profile_dns(guid, "192.0.2.3");
    assert_eq!(read(&target), Ok(Value::Extended));
    assert_eq!(dns_offers(&mut app, guid), []);
    set_profile_dns(guid, "");
    assert_eq!(dns_offers(&mut app, guid).len(), 1);
    // A server that is asked through HTTPS.
    set_encrypted_dns(guid, "192.0.2.1");
    assert_eq!(read(&target), Ok(Value::Extended));
    assert_eq!(dns_offers(&mut app, guid), []);
}

#[test]
fn dns_servers_of_an_adapter_come_back_as_they_were() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let loopback = Loopback::new();
    let guid = loopback.guid.as_str();
    let mut app = App::new(&place);
    let ours = |app: &mut App| dns_offers(app, guid);
    assert_eq!(ours(&mut app), []);

    for (servers, family, stored) in [
        (
            "192.0.2.1,192.0.2.2",
            IpFamily::V4,
            ipv4_dns as fn(&str) -> String,
        ),
        ("192.0.2.1 192.0.2.2", IpFamily::V4, ipv4_dns),
        ("2001:db8::1,2001:db8::2", IpFamily::V6, ipv6_dns),
    ] {
        let ipv6 = family == IpFamily::V6;
        let show = || {
            let version = if ipv6 { "ipv6" } else { "ipv4" };
            output("netsh", &["interface", version, "show", "dnsservers"])
        };
        let automatic = show();
        set_dns(guid, family, servers);
        let before = stored(guid);
        assert!(before.contains(servers), "{before}");
        let offers = ours(&mut app);
        assert_eq!(offers.len(), 1, "{offers:?}");
        assert_eq!(offers[0].present, Value::Servers(servers.into()));

        // An empty text does return the adapter to the servers of the network.
        let done = app.applied("adapter_dns_automatic", Some(&offers[0]));
        assert_eq!(show(), automatic);
        assert!(!stored(guid).contains(&servers[..9]));
        app.undone(done);
        assert_eq!(stored(guid), before);

        // Somebody else sets a server while the question is on the screen, and before the undo.
        let theirs = if ipv6 { "2001:db8::9" } else { "192.0.2.9" };
        let offers = ours(&mut app);
        let adapter = loopback.guid.clone();
        app.meddle(move || set_dns(&adapter, family, theirs));
        assert_eq!(
            app.apply("adapter_dns_automatic", Some(&offers[0])),
            too_late()
        );
        assert!(stored(guid).contains(theirs));
        let offers = ours(&mut app);
        let (session, change) = app.applied("adapter_dns_automatic", Some(&offers[0]));
        set_dns(guid, family, servers);
        let why = UndoStop::Present(Value::Servers(servers.into()));
        assert_eq!(app.undo(session), [Reply::UndoStopped { change, why }]);
        assert_eq!(stored(guid), before);
        set_dns(guid, family, "");
    }

    let target = Target::AdapterDns {
        adapter: guid.into(),
        family: IpFamily::V4,
    };
    set_dns(guid, IpFamily::V4, "192.0.2.1");
    // With an address set by hand there is nobody to ask for servers.
    let automatic = || is_automatic(&target);
    assert_eq!(automatic(), Ok(true));
    let offers = ours(&mut app);
    let name = alias(&app);
    run(
        "netsh",
        &[
            "interface",
            "ipv4",
            "set",
            "address",
            &name,
            "static",
            "192.0.2.50",
            "255.255.255.0",
        ],
    );
    assert_eq!(automatic(), Ok(false));
    assert_eq!(
        app.apply("adapter_dns_automatic", Some(&offers[0])),
        refused(Reason::NotMet(Precondition::AddressIsAutomatic))
    );
    let gone = Target::AdapterDns {
        adapter: "{00000000-0000-0000-0000-000000000001}".into(),
        family: IpFamily::V4,
    };
    assert_eq!(read(&gone), Err(Fault::Gone));
}

fn is_automatic(target: &Target) -> Result<bool, Fault> {
    Pc::<System>::look(NO_COPIES.as_ref()).holds(Precondition::AddressIsAutomatic, target)
}

#[test]
fn ipv6_is_automatic_only_when_nobody_set_it_and_does_not_hide_ipv4() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let loopback = Loopback::new();
    let guid = loopback.guid.as_str();
    let mut app = App::new(&place);
    let mut families = || {
        let offers = app.offers("adapter_dns_automatic").into_iter();
        let mut families: Vec<_> = offers
            .filter_map(|offer| match offer.target {
                Target::AdapterDns { adapter, family } if adapter == guid => Some(family),
                _ => None,
            })
            .collect();
        families.sort_by_key(|&family| family == IpFamily::V6);
        families
    };
    set_dns(guid, IpFamily::V4, "192.0.2.1");
    set_dns(guid, IpFamily::V6, "2001:db8::1");
    assert_eq!(families(), [IpFamily::V4, IpFamily::V6]);

    let name = loopback.name();
    let netsh = |arguments: &[&str]| {
        run("netsh", &[&["interface", "ipv6"], arguments].concat());
    };
    let ipv6 = Target::AdapterDns {
        adapter: guid.into(),
        family: IpFamily::V6,
    };
    // Windows listens to routers all the same when somebody sets an address.
    netsh(&["add", "address", &name, "2001:db8::50"]);
    assert_eq!(is_automatic(&ipv6), Ok(false));
    assert_eq!(families(), [IpFamily::V4]);
    netsh(&["delete", "address", &name, "2001:db8::50"]);
    assert_eq!(is_automatic(&ipv6), Ok(true));
    netsh(&["set", "interface", &name, "routerdiscovery=disabled"]);
    assert_eq!(is_automatic(&ipv6), Ok(false));
    netsh(&["set", "interface", &name, "routerdiscovery=enabled"]);
    assert_eq!(families(), [IpFamily::V4, IpFamily::V6]);

    // The box for IPv6 in the settings of the adapter.
    let script = format!(
        "Disable-NetAdapterBinding -Name '{name}' -ComponentID ms_tcpip6 -ErrorAction Stop"
    );
    run("powershell", &["-NoProfile", "-Command", &script]);
    assert_eq!(is_automatic(&ipv6), Err(Fault::Gone));
    assert_eq!(families(), [IpFamily::V4]);
}

/// The name of the adapter, as the dialog has shown it.
fn alias(app: &App) -> String {
    let shown = app.shown.lock().unwrap();
    let last = shown
        .iter()
        .rfind(|line| line.contains("DNS servers"))
        .unwrap();
    last.split(':').next().unwrap().into()
}

#[test]
fn an_adapter_is_restarted_and_one_that_is_off_stays_off() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let loopback = Loopback::new();
    let target = Target::Adapter {
        adapter: loopback.guid.clone(),
    };
    let mut app = App::new(&place);
    let ours = |app: &mut App| {
        let offers = app.offers("adapter_restart");
        offers.into_iter().find(|offer| offer.target == target)
    };
    let offer = ours(&mut app).unwrap();
    // An address that Windows keeps in memory only, for as long as the adapter is up.
    let address = "2001:db8::77";
    let name = loopback.name();
    run(
        "netsh",
        &[
            "interface",
            "ipv6",
            "add",
            "address",
            &name,
            address,
            "store=active",
        ],
    );
    let has_address =
        || output("netsh", &["interface", "ipv6", "show", "addresses"]).contains(address);
    assert!(has_address());
    let (session, _) = app.applied("adapter_restart", Some(&offer));
    assert!(!has_address(), "the adapter was never down");
    assert_eq!(read(&target), Ok(Value::AdapterUp));
    assert_eq!(app.undo(session), [], "an action has no undo");

    // Somebody switches it off while the question is on the screen.
    let id = loopback.device_id();
    let off = {
        let id = id.clone();
        move || run("pnputil", &["/disable-device", &id])
    };
    app.meddle(off.clone());
    assert_eq!(app.apply("adapter_restart", Some(&offer)), too_late());
    assert_eq!(read(&target), Ok(Value::AdapterDown));
    assert_eq!(
        app.apply("adapter_restart", Some(&offer)),
        refused(Reason::ValueNotPermitted)
    );
    assert_eq!(ours(&mut app), None);
    run("pnputil", &["/enable-device", &id]);
    assert_eq!(read(&target), Ok(Value::AdapterUp));
}

/// A cancel and a closed app both come while the first of two steps is at work.
#[test]
fn the_step_at_work_is_finished_and_the_next_one_never_starts() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let loopback = Loopback::new();
    for cancel in [true, false] {
        let place = Place::new();
        let mut app = App::new(&place);
        let mut offers = app.offers("adapter_restart");
        offers.retain(
            |offer| matches!(&offer.target, Target::Adapter { adapter } if *adapter == loopback.guid),
        );
        let step = |entry: &str, token| Step {
            entry: EntryId(entry.into()),
            token,
            value: Value::Done,
        };
        let steps = vec![
            step("adapter_restart", Some(offers[0].token)),
            step("dns_cache_flush", None),
        ];
        let plan = Plan { steps };
        let link = app.link();
        let canceller = link.canceller();
        let number = link.send(&Request::Apply { plan }, LIMIT).unwrap();
        let mut hear = || link.receive::<Reply>(LIMIT).unwrap();
        assert_eq!(hear(), Reply::Progress { step: 0, of: 2 });
        let done = Reply::Result {
            session: SessionId(0),
            change: ChangeId(0),
            state: State::Applied,
            fault: None,
        };
        if cancel {
            canceller.cancel(number, LIMIT).unwrap();
            assert_eq!(hear(), done);
            assert_eq!(hear(), Reply::Finished);
        }
        app.close();
        assert_eq!(App::new(&place).news(), [done]);
        let target = Target::Adapter {
            adapter: loopback.guid.clone(),
        };
        assert_eq!(read(&target), Ok(Value::AdapterUp));
    }
}

const WINHTTP: [&str; 2] = [
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Connections",
    r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Internet Settings\Connections",
];

/// The stored setting for programs of 64 and of 32 bits.
fn winhttp() -> [String; 2] {
    WINHTTP.map(|key| output("reg", &["query", key, "/v", "WinHttpSettings"]))
}

#[test]
fn the_winhttp_proxy_comes_back_as_it_was() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let stored = winhttp_proxy();
    let place = Place::new();
    let mut app = App::new(&place);
    let entry = "winhttp_proxy_off";
    run("netsh", &["winhttp", "reset", "proxy"]);
    let direct = winhttp();
    assert_eq!(app.apply(entry, None), refused(Reason::AlreadySet));
    for arguments in [
        // netsh takes the part before a "=" for the name of an argument, so this one is named.
        &[
            "proxy-server=http=a.example:80;https=b.example:81",
            "bypass-list=<local>;*.example",
        ][..],
        &["a.example:80"],
    ] {
        run("netsh", &[&["winhttp", "set", "proxy"], arguments].concat());
        let before = winhttp();
        assert_ne!(before, direct);
        let done = app.applied(entry, None);
        assert_eq!(winhttp(), direct);
        app.undone(done);
        assert_eq!(winhttp(), before);
    }

    let set = |server: &'static str| move || run("netsh", &["winhttp", "set", "proxy", server]);
    app.meddle(set("theirs.example:80"));
    assert_eq!(app.apply(entry, None), too_late());
    let theirs = Value::Proxy {
        server: "theirs.example:80".into(),
        bypass: None,
    };
    assert_eq!(read(&Target::WinHttpProxy), Ok(theirs.clone()));
    let (session, change) = app.applied(entry, None);
    set("theirs.example:80")();
    // Even the old value, set by somebody else, is not written over: it counts as put back.
    assert!(matches!(
        app.undo(session)[..],
        [Reply::Result {
            state: State::Undone,
            ..
        }]
    ));
    let (session, later) = app.applied(entry, None);
    assert_ne!(later, change);
    set("newer.example:80")();
    let stopped = app.undo(session);
    assert!(matches!(
        &stopped[..],
        [Reply::UndoStopped {
            why: UndoStop::Present(_),
            ..
        }]
    ));
    assert_ne!(winhttp()[0], direct[0]);

    // Nor flags that the documented call does not know, here the one for automatic detection.
    let plain = stored[0].now();
    let mut more = plain.clone();
    more.as_mut().unwrap().1[8] |= 8;
    for view in &stored {
        view.put(&more);
    }
    assert_eq!(read(&Target::WinHttpProxy), Ok(Value::Extended));
    assert_eq!(app.apply(entry, None), refused(Reason::WouldLoseSettings));
    assert_eq!(stored[0].now(), more);

    // Undo could not bring back two views that differ.
    stored[0].put(&plain);
    stored[1].put(&None);
    assert_eq!(read(&Target::WinHttpProxy), Ok(Value::Extended));
    assert_eq!(app.apply(entry, None), refused(Reason::WouldLoseSettings));
}

#[test]
fn the_dns_cache_is_emptied() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let mut app = App::new(&place);
    let cached = || output("ipconfig", &["/displaydns"]).contains("example.com");
    assert!(("example.com", 443).to_socket_addrs().unwrap().count() > 0);
    assert!(cached());
    let (session, _) = app.applied("dns_cache_flush", None);
    assert!(!cached());
    assert_eq!(app.undo(session), []);
}

#[test]
fn a_winsock_reset_removes_foreign_providers_at_once_and_wants_a_restart() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let mut app = App::new(&place);
    // The numbers of the entries and their order change.
    let catalog = || {
        let text = output("netsh", &["winsock", "show", "catalog"]);
        let mut lines: Vec<String> = text
            .lines()
            .filter(|line| !line.contains("Catalog Entry ID") && !line.contains("Entry Type"))
            .map(Into::into)
            .collect();
        lines.sort();
        lines.join("\n")
    };
    let before = catalog();
    let _provider = change_support::foreign_provider();
    assert!(catalog().contains(FOREIGN));

    let replies = app.apply("winsock_reset", None);
    let [
        Reply::Progress { .. },
        Reply::Result {
            change,
            state: State::NeedsRestart,
            ..
        },
    ] = replies[..]
    else {
        panic!("{replies:?}")
    };
    assert_eq!(catalog(), before);
    // A program that starts now connects without a restart. Those that run keep the old list.
    let status = output("curl.exe", &["-sI", "https://github.com"]);
    assert!(status.contains("200"), "{status}");
    drop(TcpStream::connect("github.com:443").unwrap());

    let verdict = Verdict::Verified;
    let checked = app.ask(&Request::Checked { change, verdict });
    assert_eq!(checked, [Reply::Failed(Failure::RestartFirst)]);
}
