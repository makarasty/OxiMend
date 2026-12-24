//! The user's own proxy settings, changed by the app itself.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test stops at the first surprise"
)]

mod change_support;
mod worker_support;

use std::{
    cell::{Cell, RefCell},
    io, panic,
    path::Path,
    ptr,
};

use change_support::{AtEnd, output};
use mend_core::{
    contract::{
        EntryId, Language, Plan, Precondition, Reason, Refusal, Reply, Request, Step, UndoStop,
        Value,
    },
    journal::{SessionId, State},
};
use mend_win::change::{Desk, User, Window};
use windows_sys::Win32::Networking::WinInet::{
    INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_PER_CONN_AUTOCONFIG_URL,
    INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_OPTIONW,
    INTERNET_PER_CONN_OPTIONW_0, INTERNET_PER_CONN_PROXY_SERVER, InternetQueryOptionW,
    InternetSetOptionW, PROXY_TYPE_AUTO_DETECT, PROXY_TYPE_AUTO_PROXY_URL, PROXY_TYPE_DIRECT,
    PROXY_TYPE_PROXY,
};
use worker_support::{
    Place, alone, disposable,
    pc_support::{INTERNET_SETTINGS, Saved, user_proxy},
    wide,
};

/// The registry value with its type, or what `reg` says when it is missing.
fn stored(name: &str) -> String {
    let key = format!(r"HKCU\{INTERNET_SETTINGS}");
    output("reg", &["query", &key, "/v", name])
}

/// One value of the proxy settings, written past Windows. It comes back when this is dropped.
fn setting(name: &str) -> Saved {
    Saved::user(INTERNET_SETTINGS, name)
}

/// The kinds of proxy that programs of Windows use now.
fn in_use() -> u32 {
    let mut option = INTERNET_PER_CONN_OPTIONW {
        dwOption: INTERNET_PER_CONN_FLAGS,
        Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: 0 },
    };
    let mut size = u32::try_from(size_of::<INTERNET_PER_CONN_OPTION_LISTW>()).unwrap();
    let mut list = INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size,
        pszConnection: ptr::null_mut(),
        dwOptionCount: 1,
        dwOptionError: 0,
        pOptions: &raw mut option,
    };
    // SAFETY: a live list with one live option; the answer to this one is a number.
    unsafe {
        let ok = InternetQueryOptionW(
            ptr::null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            (&raw mut list).cast(),
            &raw mut size,
        );
        assert!(ok != 0, "{}", io::Error::last_os_error());
        option.Value.dwValue
    }
}

/// What the settings page of Windows does.
fn set(flags: u32) {
    let (mut server, mut script) = (wide("127.0.0.1:9"), wide("http://127.0.0.1:9/x.pac"));
    let mut options = [
        (
            INTERNET_PER_CONN_FLAGS,
            INTERNET_PER_CONN_OPTIONW_0 { dwValue: flags },
        ),
        (
            INTERNET_PER_CONN_PROXY_SERVER,
            INTERNET_PER_CONN_OPTIONW_0 {
                pszValue: server.as_mut_ptr(),
            },
        ),
        (
            INTERNET_PER_CONN_AUTOCONFIG_URL,
            INTERNET_PER_CONN_OPTIONW_0 {
                pszValue: script.as_mut_ptr(),
            },
        ),
    ]
    .map(|(option, value)| INTERNET_PER_CONN_OPTIONW {
        dwOption: option,
        Value: value,
    });
    let size = u32::try_from(size_of::<INTERNET_PER_CONN_OPTION_LISTW>()).unwrap();
    let list = INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: size,
        pszConnection: ptr::null_mut(),
        dwOptionCount: 3,
        dwOptionError: 0,
        pOptions: options.as_mut_ptr(),
    };
    // SAFETY: the list, its options and the texts outlive the call.
    let ok = unsafe {
        InternetSetOptionW(
            ptr::null(),
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            (&raw const list).cast(),
            size,
        )
    };
    assert!(ok != 0, "{}", io::Error::last_os_error());
}

/// The app with its own desk. The user agrees to everything.
struct App {
    desk: Desk<User>,
}

fn with_window<T>(during: &dyn Fn(), act: impl FnOnce(&Window<'_>) -> T) -> (T, Vec<Reply>) {
    let replies = RefCell::new(Vec::new());
    let result = act(&Window {
        language: Language::En,
        consent: &|_, _, _| {
            during();
            Ok(true)
        },
        reply: &|reply| {
            replies.borrow_mut().push(reply.clone());
            Ok(())
        },
        stop: &|| false,
    });
    (result, replies.into_inner())
}

impl App {
    fn new(base: &Path) -> (Self, Vec<Reply>) {
        let (desk, news) = with_window(&|| {}, |window| Desk::for_user(base, window).unwrap());
        (
            Self {
                desk: desk.unwrap(),
            },
            news,
        )
    }

    fn ask(&mut self, request: Request, during: &dyn Fn()) -> Vec<Reply> {
        let (done, mut replies) = with_window(during, |window| self.desk.handle(request, window));
        done.unwrap();
        assert_eq!(replies.pop(), Some(Reply::Finished));
        replies
    }

    fn apply(&mut self, entry: &str, during: &dyn Fn()) -> Vec<Reply> {
        let value = if entry == "user_proxy_off" {
            Value::dword(0)
        } else {
            Value::Absent
        };
        let step = Step {
            entry: EntryId(entry.into()),
            token: None,
            value,
        };
        self.ask(
            Request::Apply {
                plan: Plan { steps: vec![step] },
            },
            during,
        )
    }

    fn applied(&mut self, entry: &str) -> SessionId {
        let replies = self.apply(entry, &|| {});
        let [
            Reply::Progress { .. },
            Reply::Result {
                session,
                state: State::Applied,
                ..
            },
        ] = replies[..]
        else {
            panic!("{replies:?}")
        };
        session
    }

    fn undo(&mut self, session: SessionId) -> Vec<Reply> {
        self.ask(
            Request::Undo {
                session,
                keep: vec![],
            },
            &|| {},
        )
    }
}

#[test]
fn proxy_settings_go_out_of_use_and_come_back() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    let (mut app, news) = App::new(&place.base());
    assert_eq!(news, []);
    assert!(place.base().join(r"OxiMend\journal").exists());

    let (proxy, script) = (PROXY_TYPE_PROXY, PROXY_TYPE_AUTO_PROXY_URL);
    for others in [
        PROXY_TYPE_DIRECT,
        PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_DETECT,
    ] {
        for (entry, name, flag) in [
            ("user_proxy_off", "ProxyEnable", proxy),
            ("user_proxy_script_off", "AutoConfigURL", script),
        ] {
            set(others | proxy | script);
            let old = stored(name);
            let session = app.applied(entry);
            assert_ne!(stored(name), old);
            assert_eq!(in_use(), (others | proxy | script) & !flag, "{entry}");
            let undone = app.undo(session);
            assert!(
                matches!(
                    undone[..],
                    [Reply::Result {
                        state: State::Undone,
                        ..
                    }]
                ),
                "{undone:?}"
            );
            assert_eq!(stored(name), old);
            assert_eq!(in_use(), others | proxy | script, "{entry}");
        }
    }

    // A bare write reaches only programs that read the registry themselves.
    let switch = setting("ProxyEnable");
    switch.put_number(0);
    let connections = format!(r"HKCU\{INTERNET_SETTINGS}\Connections");
    let kept = || {
        let text = output(
            "reg",
            &["query", &connections, "/v", "DefaultConnectionSettings"],
        );
        let data = text.split_whitespace().last().unwrap().to_owned();
        u8::from_str_radix(&data[16..18], 16).unwrap()
    };
    assert_ne!(u32::from(kept()) & proxy, 0);
    switch.put_number(1);
    app.applied("user_proxy_off");
    assert_eq!(u32::from(kept()) & proxy, 0);
}

#[test]
fn a_user_setting_is_checked_like_one_of_the_system() {
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\CurrentVersion\Internet Settings";
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    let base = place.base();
    let (mut app, _) = App::new(&base);
    let refused = |reason| Reply::Refused(Refusal { step: 0, reason });
    let (entry, all) = (
        "user_proxy_script_off",
        PROXY_TYPE_DIRECT | PROXY_TYPE_AUTO_PROXY_URL,
    );
    set(all);

    let script = setting("AutoConfigURL");
    let theirs = || script.put_text("http://theirs.example/");
    let late = app.apply(entry, &theirs);
    assert_eq!(late.last(), Some(&refused(Reason::Changed)));
    assert!(stored("AutoConfigURL").contains("theirs.example"));
    let session = app.applied(entry);
    script.put_text("http://newer.example/");
    let stopped = app.undo(session);
    assert!(matches!(
        &stopped[..],
        [Reply::UndoStopped {
            why: UndoStop::Present(_),
            ..
        }]
    ));
    assert!(stored("AutoConfigURL").contains("newer.example"));

    // The system is none of its business.
    let foreign = app.apply("winhttp_proxy_off", &|| panic!("asked"));
    assert_eq!(foreign, [refused(Reason::WrongScope)]);

    let policy = Saved::machine(POLICY, "ProxySettingsPerUser");
    policy.put_number(0);
    let asked = Cell::new(false);
    let managed = app.apply(entry, &|| asked.set(true));
    assert_eq!(
        managed,
        [refused(Reason::NotMet(Precondition::ProxyIsPerUser))]
    );
    assert!(!asked.get());
}

#[test]
fn the_switch_does_not_turn_on_a_server_that_somebody_set_meanwhile() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    let base = place.base();
    let (mut app, _) = App::new(&base);
    set(PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY);
    let session = app.applied("user_proxy_off");
    let off = stored("ProxyEnable");
    for name in ["ProxyServer", "ProxyOverride"] {
        let theirs = setting(name);
        theirs.put_text("theirs.example:80");
        let undo = Request::Undo {
            session,
            keep: vec![],
        };
        // Not even a question: nothing could come of a yes.
        let stopped = app.ask(undo, &|| panic!("asked"));
        assert!(
            matches!(
                &stopped[..],
                [Reply::UndoStopped {
                    why: UndoStop::Present(Value::Extended),
                    ..
                }]
            ),
            "{stopped:?}"
        );
        assert_eq!(stored("ProxyEnable"), off);
    }
    // While the question is on the screen.
    let theirs = setting("ProxyServer");
    let undo = Request::Undo {
        session,
        keep: vec![],
    };
    let stopped = app.ask(undo, &|| theirs.put_text("theirs.example:80"));
    assert!(matches!(&stopped[..], [Reply::UndoStopped { .. }]));
    assert_eq!(stored("ProxyEnable"), off);
    drop(theirs);
    // With the server from before, also in a later run of the app, the switch comes back.
    drop(app);
    let (mut app, _) = App::new(&base);
    let undone = app.undo(session);
    assert!(
        matches!(
            undone[..],
            [Reply::Result {
                state: State::Undone,
                ..
            }]
        ),
        "{undone:?}"
    );
    assert_ne!(stored("ProxyEnable"), off);
}

/// The newer change is undone, so nothing in the journal stands between the older one and the switch.
#[test]
fn an_older_undo_does_not_turn_on_the_server_of_a_newer_change() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    let (mut app, _) = App::new(&place.base());
    let (switch, server) = (setting("ProxyEnable"), setting("ProxyServer"));
    switch.put_number(1);
    server.put_text("ours.example:80");
    let older = app.applied("user_proxy_off");
    switch.put_number(1);
    server.put_text("theirs.example:80");
    let newer = app.applied("user_proxy_off");
    let undone = app.undo(newer);
    assert!(
        matches!(
            undone[..],
            [Reply::Result {
                state: State::Undone,
                ..
            }]
        ),
        "{undone:?}"
    );
    switch.put_number(0);
    let off = switch.now();

    let stopped = app.undo(older);
    assert_eq!(switch.now(), off, "{stopped:?}");
    assert!(
        matches!(
            &stopped[..],
            [Reply::UndoStopped {
                why: UndoStop::Present(Value::Extended),
                ..
            }]
        ),
        "{stopped:?}"
    );
}

/// For the helper of these tests: a guard that could not read the old value would delete it.
#[test]
fn a_value_that_cannot_be_read_is_not_put_back() {
    const KEY: &str = r"Software\OxiMend-test";
    if !disposable() {
        return;
    }
    let _gone = AtEnd(|| drop(output("reg", &["delete", &format!(r"HKCU\{KEY}"), "/f"])));
    let large = Saved::user(KEY, "large");
    // More than the helper reads.
    large.put(&Some((3, vec![1; 70_000])));
    assert!(panic::catch_unwind(|| Saved::user(KEY, "large")).is_err());
    let left = output("reg", &["query", &format!(r"HKCU\{KEY}"), "/v", "large"]);
    assert!(left.contains("REG_BINARY"), "{}", left.len());
}

#[test]
fn one_window_at_a_time_writes_the_journal() {
    if !disposable() {
        return;
    }
    let _alone = alone();
    let place = Place::new();
    let _back = user_proxy();
    set(PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY);
    let base = place.base();
    let (mut app, _) = App::new(&base);
    app.applied("user_proxy_off");
    let (second, _) = with_window(&|| {}, |window| {
        Desk::for_user(&base, window).unwrap().is_none()
    });
    assert!(second);
    drop(app);
    let (_, news) = App::new(&base);
    assert!(
        matches!(
            news[..],
            [Reply::Result {
                state: State::Applied,
                ..
            }]
        ),
        "{news:?}"
    );
}
