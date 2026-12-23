//! The worker's side: let the right app in, take the lock, answer until the app is gone or idle.

use std::{
    cell::Cell,
    ffi::OsString,
    fmt, io,
    marker::PhantomData,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};

use super::{
    account::{current_user, is_account},
    folder::Folder,
    message::{Control, Language, Opening, PROTOCOL, Welcome},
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

/// Shows the changes and returns whether the user agreed. It has to give up when the function it gets
/// returns true: the app is gone or has cancelled.
pub type Consent = dyn Fn(Language, &[String], &dyn Fn() -> bool) -> io::Result<bool>;

/// Proof that the user agreed. Every change and every undo asks for it, and only `Session::agreed`
/// makes one.
pub struct Agreed<'a>(PhantomData<&'a ()>);

/// What a request handler works with.
pub struct Session<'a> {
    pub folder: Folder,
    pipe: &'a Pipe,
    gone: &'a Event,
    /// Number of the running request, counted from 1.
    request: Cell<u64>,
    cancelled: &'a AtomicU64,
    consent: &'a Consent,
    language: Language,
    write: Duration,
}

impl Session<'_> {
    pub fn reply<R: Serialize>(&self, reply: &R) -> io::Result<()> {
        send(self.pipe, reply, self.write, self.gone)
    }

    /// Asks the user. `None` is a no, whoever it came from.
    pub fn agreed(&self, changes: &[String]) -> io::Result<Option<Agreed<'_>>> {
        let stop = || self.app_gone() || self.cancelled();
        let yes = (self.consent)(self.language, changes, &stop)?;
        Ok((yes && !stop()).then_some(Agreed(PhantomData)))
    }

    /// The app has cancelled this request. Stop where that is safe and say so in the reply.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) >= self.request.get()
    }

    /// Finish the change at hand, start nothing new.
    pub fn app_gone(&self) -> bool {
        self.gone.is_set()
    }
}

/// Sets the event when dropped, after a panic too: the other thread waits for it.
struct SetAtEnd<'a>(&'a Event);

impl Drop for SetAtEnd<'_> {
    fn drop(&mut self) {
        self.0.set();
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
            answer(&if e.kind() == io::ErrorKind::ResourceBusy {
                Welcome::FolderHeld {}
            } else {
                Welcome::Failed {
                    error: e.to_string(),
                }
            })?;
            return Err(e);
        }
    };
    answer(&Welcome::Ready {})?;

    let cancelled = AtomicU64::new(0);
    let session = Session {
        folder,
        pipe: &pipe,
        gone: &gone,
        request: Cell::new(0),
        cancelled: &cancelled,
        consent,
        language,
        write: limits.write,
    };
    let (requests, queue) = mpsc::sync_channel(QUEUE);
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            // Dropped last: the work then ends now instead of after the idle time.
            let requests = requests;
            let _gone = SetAtEnd(&gone);
            read_requests(&pipe, kept, &gone, &requests, &cancelled)
        });
        let worked = {
            let _gone = SetAtEnd(&gone);
            work(&queue, limits.idle, &session, handle)
        };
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

/// Runs beside the work, so a closed app and a cancel are noticed at once.
fn read_requests<Q: DeserializeOwned>(
    pipe: &Pipe,
    mut kept: Vec<u8>,
    gone: &Event,
    requests: &SyncSender<(u64, Q)>,
    cancelled: &AtomicU64,
) -> io::Result<()> {
    let mut received = 0;
    loop {
        match read_line(pipe, &mut kept, Duration::MAX, gone) {
            Ok(Some(line)) => {
                if let Ok(Control::Cancel {}) = parse(&line) {
                    // By number, so it reaches a request that still waits and spares the next one.
                    cancelled.store(received, Ordering::Relaxed);
                    continue;
                }
                received += 1;
                if requests.try_send((received, parse(&line)?)).is_err() {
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
    queue: &Receiver<(u64, Q)>,
    idle: Duration,
    session: &Session<'_>,
    mut handle: impl FnMut(Q, &Session<'_>) -> io::Result<()>,
) -> io::Result<()> {
    while let Ok((number, request)) = queue.recv_timeout(idle) {
        if session.app_gone() {
            break;
        }
        session.request.set(number);
        handle(request, session)?;
    }
    Ok(())
}
