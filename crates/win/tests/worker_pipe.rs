//! Limits of the pipe. Both ends live in this process, and nothing in Windows is changed.
#![cfg(windows)]
#![allow(clippy::unwrap_used, reason = "a test stops at the first surprise")]

use std::{
    fs::{File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr, thread,
    time::{Duration, Instant},
};

use mend_win::worker::{
    account::current_user,
    host::Start,
    message::{Language, Opening, Request},
    pipe::{Event, MAX_LINE, Pipe, parse, read_line, send},
};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        GetTokenInformation, RevertToSelf, SECURITY_ATTRIBUTES, SecurityIdentification,
        SecurityImpersonation, TOKEN_QUERY, TokenImpersonationLevel,
    },
    Storage::FileSystem::{FILE_ALL_ACCESS, PIPE_ACCESS_DUPLEX},
    System::{
        Pipes::{CreateNamedPipeW, ImpersonateNamedPipeClient},
        Threading::{GetCurrentThread, OpenThreadToken},
    },
};

const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(200);

fn pair() -> (Pipe, Pipe, Event) {
    let name = Start::new().unwrap().pipe;
    let server = Pipe::create(&name, &current_user().unwrap()).unwrap();
    let client = Pipe::connect(&name).unwrap();
    let stop = Event::new().unwrap();
    server.accept(LONG, &stop).unwrap();
    (server, client, stop)
}

#[test]
fn a_silent_side_does_not_hold_a_read() {
    let (server, client, stop) = pair();
    let mut kept = Vec::new();
    let started = Instant::now();
    let error = read_line(&server, &mut kept, SHORT, &stop).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert!(started.elapsed() >= SHORT / 2 && started.elapsed() < LONG / 2);

    send(&client, &1, LONG, &stop).unwrap();
    let line = read_line(&server, &mut kept, SHORT, &stop).unwrap();
    assert_eq!(line.unwrap(), b"1");
}

#[test]
fn a_side_that_does_not_read_does_not_hold_a_write() {
    let (server, client, stop) = pair();
    let big = "x".repeat(MAX_LINE / 2);
    let error = send(&server, &big, SHORT, &stop).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);

    let (server2, client2, stop2) = pair();
    thread::scope(|scope| {
        scope.spawn(|| send(&server2, &big, LONG, &stop2).unwrap());
        let line = read_line(&client2, &mut Vec::new(), LONG, &stop2).unwrap();
        assert_eq!(line.unwrap().len(), big.len() + 2);
    });
    drop(client);
}

#[test]
fn another_thread_can_stop_a_wait() {
    let (server, _client, stop) = pair();
    let started = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(SHORT);
            stop.set();
        });
        let error = read_line(&server, &mut Vec::new(), LONG, &stop).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Interrupted);
    });
    assert!(started.elapsed() >= SHORT && started.elapsed() < LONG / 2);
}

#[test]
fn a_line_may_be_one_mebibyte_and_not_a_byte_more() {
    for (length, fits) in [(MAX_LINE, true), (MAX_LINE + 1, false)] {
        let (server, client, stop) = pair();
        // A JSON string has two quotes around it.
        let text = "x".repeat(length - 2);
        thread::scope(|scope| {
            scope.spawn(|| {
                let sent = send(&client, &text, LONG, &stop);
                assert_eq!(sent.is_ok(), fits, "our own side keeps to the limit too");
                if !fits {
                    // Two halves without a line feed between them: a sender that ignores the limit.
                    raw(&client, &text, &stop);
                }
            });
            let read = read_line(&server, &mut Vec::new(), LONG, &stop);
            stop.set();
            match read {
                Ok(line) => assert!(fits && line.unwrap().len() == length),
                Err(e) => assert!(!fits && e.kind() == ErrorKind::InvalidData, "{e}"),
            }
        });
    }
}

/// Sends more than a line may hold, through the public door: the line feed comes last.
fn raw(client: &Pipe, text: &str, stop: &Event) {
    // The reader gives up on the way, so the end of this write does not matter.
    let _ = client.write(format!("\"{text}\"\n").as_bytes(), LONG, stop);
}

#[test]
fn a_closed_side_ends_the_reading() {
    let (server, client, stop) = pair();
    send(&client, &1, LONG, &stop).unwrap();
    drop(client);
    let mut kept = Vec::new();
    // What was sent before the end still arrives.
    assert!(
        read_line(&server, &mut kept, LONG, &stop)
            .unwrap()
            .is_some()
    );
    assert!(
        read_line(&server, &mut kept, LONG, &stop)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_pipe_name_that_is_taken_is_refused() {
    let (user, name) = (current_user().unwrap(), Start::new().unwrap().pipe);
    let first = Pipe::create(&name, &user).unwrap();
    assert!(Pipe::create(&name, &user).is_err());
    drop(first);
    Pipe::create(&name, &user).unwrap();
}

#[test]
fn unknown_messages_are_refused() {
    assert_eq!(
        parse::<Request>(br#"{"type":"ping"}"#).unwrap(),
        Request::Ping {}
    );
    assert_eq!(
        parse::<Opening>(br#"{"type":"hello","protocol":1,"language":"ru"}"#).unwrap(),
        Opening::Hello {
            protocol: 1,
            language: Language::Ru
        }
    );
    for bad in [
        &br#"{"type":"run"}"#[..],
        br#"{"type":"ping","command":"x"}"#,
        br#"{"type":"ping"}{"type":"ping"}"#,
        b"ping",
        b"",
        b"\xff",
    ] {
        let error = parse::<Request>(bad).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
    assert!(parse::<Opening>(br#"{"type":"hello","protocol":1,"language":"xx"}"#).is_err());
}

/// Rights of the app on the pipe.
const APP: u32 = 0x12_019b;

fn local(name: &str) -> String {
    format!(r"\\.\pipe\OxiMend-{name}")
}

/// A pipe like that of the worker, without the flags that these tests are about.
fn plain_server(name: &str, instances: u32, rights: u32) -> io::Result<File> {
    let user = current_user().unwrap();
    let wide = |text: String| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let sddl = wide(format!(
        "D:P(A;;{rights:#x};;;{user})(A;;FA;;;SY)S:(ML;;NWNR;;;ME)"
    ));
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: 24,
        ..SECURITY_ATTRIBUTES::default()
    };
    // SAFETY: zero-terminated strings and live structs; the descriptor is freed after its last use.
    let pipe = unsafe {
        let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut attributes.lpSecurityDescriptor,
            ptr::null_mut(),
        );
        assert!(ok != 0, "{}", io::Error::last_os_error());
        let pipe = CreateNamedPipeW(
            wide(local(name)).as_ptr(),
            PIPE_ACCESS_DUPLEX,
            0,
            instances,
            1024,
            1024,
            0,
            &raw const attributes,
        );
        let error = io::Error::last_os_error();
        LocalFree(attributes.lpSecurityDescriptor);
        if pipe == INVALID_HANDLE_VALUE {
            return Err(error);
        }
        OwnedHandle::from_raw_handle(pipe)
    };
    Ok(pipe.into())
}

/// How far a server may act as the client that has written to it.
fn level_at(mut server: &File) -> i32 {
    server.read_exact(&mut [0]).unwrap();
    let (mut token, mut level, mut length) = (ptr::null_mut(), 0, 0);
    // SAFETY: the thread is itself again before anything else happens; live out pointers.
    unsafe {
        assert!(ImpersonateNamedPipeClient(server.as_raw_handle()) != 0);
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &raw mut token);
        assert!(RevertToSelf() != 0);
        assert!(opened != 0);
        let token = OwnedHandle::from_raw_handle(token);
        let ok = GetTokenInformation(
            token.as_raw_handle(),
            TokenImpersonationLevel,
            (&raw mut level).cast(),
            4,
            &raw mut length,
        );
        assert!(ok != 0, "{}", io::Error::last_os_error());
    }
    level
}

#[test]
fn a_server_can_identify_the_app_but_not_act_as_it() {
    let name = Start::new().unwrap().pipe;
    let server = plain_server(&name, 1, APP).unwrap();
    let app = Pipe::connect(&name).unwrap();
    send(&app, &1, LONG, &Event::new().unwrap()).unwrap();
    assert_eq!(level_at(&server), SecurityIdentification);
    drop((app, server));

    // What a client gives away that does not ask for less.
    let server = plain_server(&name, 1, APP).unwrap();
    let mut careless = open(&local(&name)).unwrap();
    careless.write_all(b"1").unwrap();
    assert_eq!(level_at(&server), SecurityImpersonation);
}

fn open(path: &str) -> io::Result<File> {
    OpenOptions::new().access_mode(APP).open(path)
}

#[test]
fn the_pipe_cannot_be_opened_through_the_network() {
    let user = current_user().unwrap();
    let name = Start::new().unwrap().pipe;
    let remote = format!(r"\\localhost\pipe\OxiMend-{name}");
    let ours = Pipe::create(&name, &user).unwrap();
    assert!(open(&remote).is_err());
    open(&local(&name)).unwrap();
    drop(ours);

    let _open_to_the_network = plain_server(&name, 1, APP).unwrap();
    open(&remote).unwrap();
}

#[test]
fn a_pipe_that_somebody_made_first_is_not_joined() {
    let user = current_user().unwrap();
    let name = Start::new().unwrap().pipe;
    let squatter = plain_server(&name, 255, FILE_ALL_ACCESS).unwrap();
    // Without the flag we would get an end of the same pipe, whatever number we ask for.
    drop(plain_server(&name, 1, APP).unwrap());
    assert!(Pipe::create(&name, &user).is_err());
    drop(squatter);
    Pipe::create(&name, &user).unwrap();
}
