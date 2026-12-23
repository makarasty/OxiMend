//! The worker's side: let the right app in, take the lock, answer until the app is gone or idle.

use std::{
    ffi::OsString,
    fmt, io,
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};

use super::{
    account::{current_user, is_account},
    folder::Folder,
    message::{Language, Opening, PROTOCOL, Welcome},
    pipe::{Event, Pipe, parse, read_line, send},
    random, refused,
};

/// Requests that may wait while one runs. An app that sends more is not ours.
const QUEUE: usize = 16;

/// What the app passes to the worker it launches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub pipe: String,
    pub app_pid: u32,
    pub user: String,
}

impl Start {
    /// For a worker that serves this process.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            pipe: format!("{:032x}", random()?),
            app_pid: std::process::id(),
            user: current_user()?,
        })
    }

    /// `None` unless there are exactly the three expected arguments.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Self> {
        let args: Vec<String> = args
            .into_iter()
            .map(OsString::into_string)
            .collect::<Result<_, _>>()
            .ok()?;
        let [pipe, app_pid, user] = <[String; 3]>::try_from(args).ok()?;
        let name_ok = pipe.len() == 32 && pipe.bytes().all(|b| b.is_ascii_hexdigit());
        (name_ok && is_account(&user)).then_some(Self {
            pipe,
            app_pid: app_pid.parse().ok()?,
            user,
        })
    }
}

/// The command line. No part can hold a space or a quote.
impl fmt::Display for Start {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.pipe, self.app_pid, self.user)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// From the start of the worker to the app's connection.
    pub connect: Duration,
    /// From the connection to the first line.
    pub hello: Duration,
    /// Between requests.
    pub idle: Duration,
    /// For the app to take one reply.
    pub write: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(30),
            hello: Duration::from_secs(10),
            idle: Duration::from_mins(5),
            write: Duration::from_secs(10),
        }
    }
}

/// Shows the changes and returns whether the user agreed. It has to give up when the event is set:
/// the app is gone.
pub type Consent = dyn Fn(Language, &[String], &Event) -> io::Result<bool>;

/// What a request handler works with.
pub struct Session<'a> {
    pub folder: Folder,
    pipe: &'a Pipe,
    gone: &'a Event,
    consent: &'a Consent,
    language: Language,
    write: Duration,
}

impl Session<'_> {
    pub fn reply<R: Serialize>(&self, reply: &R) -> io::Result<()> {
        send(self.pipe, reply, self.write, self.gone)
    }

    /// Every change and every undo goes through here first.
    pub fn agreed(&self, changes: &[String]) -> io::Result<bool> {
        Ok((self.consent)(self.language, changes, self.gone)? && !self.app_gone())
    }

    /// Finish the change at hand, start nothing new.
    pub fn app_gone(&self) -> bool {
        self.gone.is_set()
    }
}

/// Serves one app from its connection to its end. `base` is the `ProgramData` folder.
pub fn run<Q: DeserializeOwned + Send>(
    start: &Start,
    base: &Path,
    limits: Limits,
    consent: &Consent,
    handle: impl FnMut(Q, &Session<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let pipe = Pipe::create(&start.pipe, &start.user)?;
    let gone = Event::new()?;
    pipe.accept(limits.connect, &gone)?;
    let mut kept = Vec::new();
    let first =
        read_line(&pipe, &mut kept, limits.hello, &gone)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    check_client(&pipe, start)?;
    let Opening::Hello { protocol, language } = parse(&first)?;
    let answer = |welcome: &Welcome| send(&pipe, welcome, limits.write, &gone);
    if protocol != PROTOCOL {
        return answer(&Welcome::WrongProtocol { protocol: PROTOCOL });
    }
    let folder = match Folder::open(base) {
        Ok(Some(folder)) => folder,
        Ok(None) => return answer(&Welcome::Busy {}),
        Err(e) => {
            answer(&Welcome::Failed {
                error: e.to_string(),
            })?;
            return Err(e);
        }
    };
    answer(&Welcome::Ready {})?;

    let session = Session {
        folder,
        pipe: &pipe,
        gone: &gone,
        consent,
        language,
        write: limits.write,
    };
    let (requests, queue) = mpsc::sync_channel(QUEUE);
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let ended = read_requests(&pipe, kept, &gone, &requests);
            gone.set();
            // Lets the work end now instead of after the idle time.
            drop(requests);
            ended
        });
        let worked = work(&queue, limits.idle, &session, handle);
        gone.set();
        let ended = reader
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the reader panicked")));
        // A broken request explains more than the reply that failed because of it.
        ended.and(worked)
    })
}

/// The app has to be the process that launched us, under the account it named.
pub fn check_client(pipe: &Pipe, start: &Start) -> io::Result<()> {
    if pipe.client_pid()? != start.app_pid {
        return Err(refused("the pipe was opened by another process"));
    }
    if pipe.client_user()? != start.user {
        return Err(refused("the pipe was opened by another account"));
    }
    Ok(())
}

/// Runs beside the work, so a closed app is noticed at once.
fn read_requests<Q: DeserializeOwned>(
    pipe: &Pipe,
    mut kept: Vec<u8>,
    gone: &Event,
    requests: &SyncSender<Q>,
) -> io::Result<()> {
    loop {
        match read_line(pipe, &mut kept, Duration::MAX, gone) {
            Ok(Some(line)) => {
                if requests.try_send(parse(&line)?).is_err() {
                    return Err(refused("too many requests"));
                }
            }
            Ok(None) => return Ok(()),
            // The work is over.
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}

fn work<Q>(
    queue: &Receiver<Q>,
    idle: Duration,
    session: &Session<'_>,
    mut handle: impl FnMut(Q, &Session<'_>) -> io::Result<()>,
) -> io::Result<()> {
    while let Ok(request) = queue.recv_timeout(idle) {
        if session.app_gone() {
            break;
        }
        handle(request, session)?;
    }
    Ok(())
}
