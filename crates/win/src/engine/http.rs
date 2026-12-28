//! HTTP/1.1 to one server on this PC: one request, one answer, then the connection closes. DECISIONS D21 has
//! the reasons and the numbers.

use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};

/// More than any answer the app asks for.
const MOST_HEAD: usize = 16 << 10;
const MOST_BODY: usize = 1 << 20;
/// A closed port of this PC does not refuse at once: Windows tries it again for two seconds.
const CONNECT: Duration = Duration::from_millis(250);
/// How often a silent connection is looked at. A model needs seconds for an answer.
const PAUSE: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Nobody listens there.
    NotThere,
    /// The other side closed before its answer was whole.
    Closed,
    Late,
    Stopped,
    /// Not HTTP as `llama-server` speaks it, or too long.
    Garbled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

/// When to give up.
pub struct Until<'a> {
    pub late: Instant,
    pub stopped: &'a dyn Fn() -> bool,
}

impl Until<'_> {
    pub fn check(&self) -> Result<(), Fault> {
        if (self.stopped)() {
            Err(Fault::Stopped)
        } else if Instant::now() >= self.late {
            Err(Fault::Late)
        } else {
            Ok(())
        }
    }
}

/// Sends `json` with POST, or a GET without it. Closing the connection early is how `llama-server` learns
/// that nobody waits any more.
pub fn exchange(
    server: SocketAddr,
    key: &str,
    path: &str,
    json: Option<&str>,
    until: &Until<'_>,
) -> Result<Answer, Fault> {
    until.check()?;
    let mut stream = TcpStream::connect_timeout(&server, CONNECT).map_err(|_| Fault::NotThere)?;
    // With a time limit on the socket itself, Windows may lose data at the limit. So nothing here blocks.
    stream.set_nonblocking(true).map_err(|_| Fault::Closed)?;
    let body = json.unwrap_or_default();
    let method = if json.is_some() { "POST" } else { "GET" };
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {server}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    send(&mut stream, request.as_bytes(), until)?;

    let mut bytes = Vec::new();
    let (status, start, length) = loop {
        if let Some(end) = bytes.windows(4).position(|four| four == b"\r\n\r\n") {
            let (status, length) = head(&bytes[..end]).ok_or(Fault::Garbled)?;
            break (status, end + 4, length);
        }
        if bytes.len() > MOST_HEAD {
            return Err(Fault::Garbled);
        }
        receive(&mut stream, &mut bytes, until)?;
    };
    if length > MOST_BODY {
        return Err(Fault::Garbled);
    }
    while bytes.len() < start + length {
        receive(&mut stream, &mut bytes, until)?;
    }
    let body = bytes[start..start + length].to_vec();
    Ok(Answer { status, body })
}

/// Status and length of the body. An answer without a length, such as a chunked one, is not read: the engine
/// sends those only for a stream, which nobody asks for.
fn head(head: &[u8]) -> Option<(u16, usize)> {
    let head = std::str::from_utf8(head).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.splitn(3, ' ');
    first.next()?.strip_prefix("HTTP/1.")?;
    let status = first.next()?.parse().ok()?;
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim().parse().ok()?;
            // Two different lengths are a trick or a fault.
            if length.is_some_and(|other| other != value) {
                return None;
            }
            length = Some(value);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return None;
        }
    }
    Some((status, length?))
}

fn send(stream: &mut TcpStream, mut bytes: &[u8], until: &Until<'_>) -> Result<(), Fault> {
    while !bytes.is_empty() {
        until.check()?;
        match stream.write(bytes) {
            Ok(0) => return Err(Fault::Closed),
            Ok(sent) => bytes = &bytes[sent..],
            Err(error) => wait(&error)?,
        }
    }
    Ok(())
}

fn receive(stream: &mut TcpStream, bytes: &mut Vec<u8>, until: &Until<'_>) -> Result<(), Fault> {
    let mut part = [0; 4096];
    loop {
        until.check()?;
        match stream.read(&mut part) {
            Ok(0) => return Err(Fault::Closed),
            Ok(read) => {
                bytes.extend_from_slice(&part[..read]);
                return Ok(());
            }
            Err(error) => wait(&error)?,
        }
    }
}

fn wait(error: &std::io::Error) -> Result<(), Fault> {
    match error.kind() {
        ErrorKind::WouldBlock => {
            thread::sleep(PAUSE);
            Ok(())
        }
        ErrorKind::Interrupted => Ok(()),
        _ => Err(Fault::Closed),
    }
}
