//! Probes: they read the PC and change nothing.

mod connect;
pub(crate) mod devices;
pub mod drive;
pub mod events;
pub mod network;
pub mod passport;
mod reg;
pub mod startup;
pub mod throttle;

use std::{
    os::windows::io::AsRawHandle,
    sync::{
        Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use mend_core::probe::{Answer, Limits, Refusal};
use windows_sys::Win32::{
    Foundation::GetLastError,
    System::{
        Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode},
        IO::CancelSynchronousIo,
    },
};

/// Reads still running, late ones included.
static RUNNING: Mutex<Vec<Read>> = Mutex::new(Vec::new());
/// More at once is a mistake of the caller, not a slow PC.
const MOST_RUNNING: usize = 64;

#[derive(Clone, PartialEq)]
struct Read {
    source: String,
    until: Instant,
}

fn running() -> MutexGuard<'static, Vec<Read>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes a read off the list when its thread ends.
struct Entry(Read);

impl Entry {
    /// Refuses a source whose last read is past its limit and still runs: a dying disk asked again
    /// and again must not fill the process with stuck threads, nor keep other probes from running.
    fn new(source: String, until: Instant) -> Result<Self, Refusal> {
        let mut running = running();
        let now = Instant::now();
        if running
            .iter()
            .any(|read| read.source == source && read.until < now)
        {
            return Err(Refusal::Failed("the last read of it still hangs".into()));
        }
        if running.len() >= MOST_RUNNING {
            return Err(Refusal::Failed("too many reads at once".into()));
        }
        let read = Read { source, until };
        running.push(read.clone());
        Ok(Self(read))
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut running = running();
        if let Some(own) = running.iter().position(|read| *read == self.0) {
            running.swap_remove(own);
        }
    }
}

/// What a read has left. A read that collects a list looks at it between items.
#[derive(Clone, Copy)]
pub struct Budget {
    until: Instant,
    pub items: usize,
}

impl Budget {
    pub fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }

    /// The limits of a read started by this one.
    pub fn limits(&self) -> Limits {
        Limits {
            time: self.left(),
            items: self.items,
        }
    }
}

/// A read under way.
pub struct Pending<T> {
    /// The answer and when it was ready.
    answer: Receiver<(Instant, Answer<T>)>,
    until: Instant,
    thread: Option<JoinHandle<()>>,
}

impl<T> Pending<T> {
    pub fn wait(self) -> Answer<T> {
        let left = self.until.saturating_duration_since(Instant::now());
        match self.answer.recv_timeout(left) {
            // Whoever waits for several reads may come late to one that was in time, or to one that
            // was not.
            Ok((ready, answer)) if ready <= self.until => answer,
            Ok(_) => Answer::Timeout,
            Err(RecvTimeoutError::Timeout) => {
                if let Some(thread) = &self.thread {
                    // SAFETY: the handle is open as long as `thread` lives. The call only marks a
                    // read of that thread as cancelled. A driver may ignore it.
                    unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
                }
                Answer::Timeout
            }
            Err(RecvTimeoutError::Disconnected) => Answer::Failed("the read broke off".into()),
        }
    }
}

/// Starts `read` on its own thread. `source` names what it reads, so that a source that hangs is not
/// asked again. It stays in this process and may name a device.
pub fn start<T, R>(
    source: impl Into<String>,
    limits: Limits,
    read: impl FnOnce(Budget) -> R + Send + 'static,
) -> Pending<T>
where
    T: Send + 'static,
    R: Into<Answer<T>>,
{
    let now = Instant::now();
    let until = now + limits.time;
    let (send, answer) = sync_channel(1);
    let mut pending = Pending {
        answer,
        until,
        thread: None,
    };
    // A tenth is kept back so that a list cut by time still arrives.
    let budget = Budget {
        until: now + limits.time.mul_f32(0.9),
        items: limits.items,
    };
    let entry = match Entry::new(source.into(), until) {
        Ok(entry) => entry,
        Err(refusal) => {
            let _ = send.send((now, refusal.into()));
            return pending;
        }
    };
    let on_error = send.clone();
    let spawned = thread::Builder::new().name("probe".into()).spawn(move || {
        let _entry = entry;
        // SAFETY: changes only this thread; the old mode is not asked for. Without it a drive
        // with no medium could stop the read with a message box.
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut()) };
        let answer = read(budget).into();
        let _ = send.send((Instant::now(), answer));
    });
    match spawned {
        Ok(thread) => pending.thread = Some(thread),
        Err(error) => {
            let _ = on_error.send((now, Answer::Failed(format!("no thread: {error}"))));
        }
    }
    pending
}

/// Runs one probe and waits for it, never longer than its limit.
pub fn run<T, R>(
    source: impl Into<String>,
    limits: Limits,
    read: impl FnOnce(Budget) -> R + Send + 'static,
) -> Answer<T>
where
    T: Send + 'static,
    R: Into<Answer<T>>,
{
    start(source, limits, read).wait()
}

pub(crate) fn last_code() -> u32 {
    // SAFETY: reads a number kept for this thread.
    unsafe { GetLastError() }
}

fn last_error(call: &str) -> Refusal {
    Refusal::from_win32(call, last_code())
}

/// For calls that return their error instead of setting it.
fn check(call: &str, code: u32) -> Result<(), Refusal> {
    if code == 0 {
        Ok(())
    } else {
        Err(Refusal::from_win32(call, code))
    }
}

/// Turns "there is no such value" into `None`. A refusal stays a refusal.
fn optional<T>(result: Result<T, Refusal>) -> Result<Option<T>, Refusal> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Refusal::Unsupported) => Ok(None),
        Err(refusal) => Err(refusal),
    }
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// # Safety
/// `text` is null or points to a zero-terminated string that stays valid during the call.
unsafe fn from_wide(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: the caller promises a terminating zero, so every read up to it is inside the string.
    unsafe {
        let mut length = 0;
        while *text.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
    }
}

/// The size of a struct as Windows wants it. Every caller passes a struct of a few hundred bytes.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Win32 structs are far below 4 GB"
)]
pub(crate) const fn size_u32<T>() -> u32 {
    size_of::<T>() as u32
}
