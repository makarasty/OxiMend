//! Probes: they read the PC and change nothing.

mod connect;
mod devices;
pub mod drive;
pub mod events;
pub mod network;
pub mod passport;
mod reg;
pub mod startup;
pub mod throttle;

use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use mend_core::probe::{Answer, Limits, Refusal};
use windows_sys::Win32::{
    Foundation::GetLastError,
    System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode},
};

/// Reads still running, late ones included. A dying disk asked again and again must not fill the
/// process with stuck threads.
static RUNNING: AtomicUsize = AtomicUsize::new(0);
const MOST_RUNNING: usize = 64;

struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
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
}

/// A read under way.
pub struct Pending<T> {
    answer: Receiver<Answer<T>>,
    until: Instant,
}

impl<T> Pending<T> {
    pub fn wait(self) -> Answer<T> {
        let left = self.until.saturating_duration_since(Instant::now());
        match self.answer.recv_timeout(left) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => Answer::Timeout,
            Err(RecvTimeoutError::Disconnected) => Answer::Failed("the read broke off".into()),
        }
    }
}

/// Starts `read` on its own thread. Windows calls cannot be stopped from outside, so a late one is
/// left behind and its answer dropped; the caller has its `Timeout` by then.
pub fn start<T, R>(limits: Limits, read: impl FnOnce(Budget) -> R + Send + 'static) -> Pending<T>
where
    T: Send + 'static,
    R: Into<Answer<T>>,
{
    let now = Instant::now();
    let (send, answer) = sync_channel(1);
    let pending = Pending {
        answer,
        until: now + limits.time,
    };
    // A tenth is kept back so that a list cut by time still arrives.
    let budget = Budget {
        until: now + limits.time.mul_f32(0.9),
        items: limits.items,
    };
    let running = Running;
    if RUNNING.fetch_add(1, Ordering::Relaxed) >= MOST_RUNNING {
        let _ = send.send(Answer::Failed("too many reads are stuck".into()));
        return pending;
    }
    let on_error = send.clone();
    let spawned = thread::Builder::new().name("probe".into()).spawn(move || {
        let _running = running;
        // SAFETY: changes only this thread; the old mode is not asked for. Without it a drive
        // with no medium could stop the read with a message box.
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut()) };
        let _ = send.send(read(budget).into());
    });
    if let Err(error) = spawned {
        let _ = on_error.send(Answer::Failed(format!("no thread: {error}")));
    }
    pending
}

/// Runs one probe and waits for it, never longer than its limit.
pub fn run<T, R>(limits: Limits, read: impl FnOnce(Budget) -> R + Send + 'static) -> Answer<T>
where
    T: Send + 'static,
    R: Into<Answer<T>>,
{
    start(limits, read).wait()
}

fn last_code() -> u32 {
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

fn wide(text: &str) -> Vec<u16> {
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
const fn size_u32<T>() -> u32 {
    size_of::<T>() as u32
}
