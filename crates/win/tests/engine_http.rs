//! HTTP to a server on this PC that may do anything. Touches nothing but the loopback.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers of a test"
)]

use std::{
    cell::Cell,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use mend_win::engine::http::{Answer, Fault, Until, exchange};

const LONG: Duration = Duration::from_secs(20);

/// Serves one connection with `serve`, which gets it after the whole request has come.
fn server(serve: impl FnOnce(TcpStream) + Send + 'static) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n{}") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        serve(stream);
    });
    address
}

fn ask(server: SocketAddr, limit: Duration) -> Result<Answer, Fault> {
    let until = Until {
        late: Instant::now() + limit,
        stopped: &|| false,
    };
    exchange(server, "key", "/path", Some("{}"), &until)
}

fn replies(text: &'static [u8]) -> Result<Answer, Fault> {
    ask(
        server(move |mut stream| stream.write_all(text).unwrap()),
        LONG,
    )
}

#[test]
fn the_request_is_whole_and_the_answer_is_read_by_its_length() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let served = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n{}") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        // In pieces, with a pause inside the head and inside the body, and with more than it promised.
        for part in [
            "HTTP/1.1 503 Ser",
            "vice Unavailable\r\ncontent-LENGTH:  5\r\n\r\nhe",
            "llo, and more",
        ] {
            stream.write_all(part.as_bytes()).unwrap();
            thread::sleep(Duration::from_millis(30));
        }
        String::from_utf8(request).unwrap()
    });
    let answer = ask(address, LONG).unwrap();
    assert_eq!((answer.status, &*answer.body), (503, &b"hello"[..]));
    let request = served.join().unwrap();
    assert!(request.starts_with("POST /path HTTP/1.1\r\n"), "{request}");
    for line in [
        "Authorization: Bearer key",
        "Content-Length: 2",
        "Connection: close",
    ] {
        assert!(request.contains(&format!("\r\n{line}\r\n")), "{line}");
    }
}

#[test]
fn a_long_answer_arrives_whole() {
    let body = "x".repeat(1 << 20);
    let expected = body.clone();
    let address = server(move |mut stream| {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        stream.write_all((head + &body).as_bytes()).unwrap();
    });
    assert_eq!(ask(address, LONG).unwrap().body, expected.as_bytes());
}

#[test]
fn what_is_not_an_answer_is_a_fault() {
    let cases: [(&[u8], Fault); 11] = [
        (b"", Fault::Closed),
        (b"HTTP/1.1 200 OK\r\nContent-Le", Fault::Closed),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhalf",
            Fault::Closed,
        ),
        (b"HTTP/1.1 200 OK\r\n\r\nno length", Fault::Garbled),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            Fault::Garbled,
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            Fault::Garbled,
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            Fault::Garbled,
        ),
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\n",
            Fault::Garbled,
        ),
        (
            b"HTTP/1.1 two OK\r\nContent-Length: 0\r\n\r\n",
            Fault::Garbled,
        ),
        (b"SSH-2.0-test\r\n\r\n", Fault::Garbled),
        (b"\xff\xfe\r\n\r\n", Fault::Garbled),
    ];
    for (text, fault) in cases {
        let shown = String::from_utf8_lossy(text);
        assert_eq!(replies(text), Err(fault), "{shown}");
    }
    let endless = server(|mut stream| while stream.write_all(&[b'x'; 4096]).is_ok() {});
    assert_eq!(ask(endless, LONG), Err(Fault::Garbled));
}

#[test]
fn a_silent_server_costs_only_the_limit() {
    let address = server(|stream| {
        thread::sleep(Duration::from_secs(5));
        drop(stream);
    });
    let started = Instant::now();
    assert_eq!(ask(address, Duration::from_millis(300)), Err(Fault::Late));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_question_can_be_stopped() {
    let address = server(|stream| {
        thread::sleep(Duration::from_secs(5));
        drop(stream);
    });
    let started = Instant::now();
    let looks = Cell::new(0);
    let until = Until {
        late: started + LONG,
        stopped: &|| {
            looks.set(looks.get() + 1);
            looks.get() > 10
        },
    };
    let answer = exchange(address, "key", "/path", Some("{}"), &until);
    assert_eq!(answer, Err(Fault::Stopped));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_closed_port_answers_soon() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let started = Instant::now();
    assert_eq!(ask(address, LONG), Err(Fault::NotThere));
    assert!(started.elapsed() < Duration::from_secs(2));
}
