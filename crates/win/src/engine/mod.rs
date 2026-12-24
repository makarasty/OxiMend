//! The model engine: `llama-server` as a child of the app. ARCHITECTURE "Engine" describes the whole.

pub mod http;
mod process;
pub mod talk;

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use mend_core::agent::{
    prompt::{Reply, Request},
    session::EngineFault,
};
use process::Running;

pub struct Setup {
    /// `llama-server.exe`, installed with the app.
    pub program: PathBuf,
    pub model: PathBuf,
    /// Free memory without which the engine is not started.
    pub needs_bytes: u64,
    pub limits: Limits,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// From the start until the model is loaded.
    pub ready: Duration,
    pub answer: Duration,
    /// Without a question for so long, the engine ends.
    pub idle: Duration,
}

impl Default for Limits {
    /// The first two are guesses until a real engine has run on a slow PC.
    fn default() -> Self {
        Self {
            ready: Duration::from_mins(2),
            answer: Duration::from_mins(2),
            idle: Duration::from_mins(5),
        }
    }
}

/// Starts the engine with the first question and again after it has ended. Dropping it ends the engine.
pub struct Engine(Arc<Shared>);

struct Shared {
    setup: Setup,
    asking: AtomicBool,
    /// How many callers of `stop` wait for the engine to be gone.
    stops: AtomicU32,
    kept: Mutex<Option<Kept>>,
}

struct Kept {
    running: Running,
    used: Instant,
    /// Never used: when it is dropped, the thread that waits for the idle time ends.
    _here: Sender<()>,
}

impl Shared {
    fn kept(&self) -> MutexGuard<'_, Option<Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Engine {
    pub fn new(setup: Setup) -> Self {
        Self(Arc::new(Shared {
            setup,
            asking: AtomicBool::new(false),
            stops: AtomicU32::new(0),
            kept: Mutex::new(None),
        }))
    }

    /// Waits for the answer, never longer than the limits. A second question meanwhile is `Busy`.
    pub fn ask(&self, request: &Request) -> Result<Reply, EngineFault> {
        if self.0.asking.swap(true, Ordering::AcqRel) {
            return Err(EngineFault::Busy);
        }
        let answer = self.ask_alone(request);
        self.0.asking.store(false, Ordering::Release);
        answer
    }

    fn ask_alone(&self, request: &Request) -> Result<Reply, EngineFault> {
        let limits = self.0.setup.limits;
        let stopped = || self.0.stops.load(Ordering::Acquire) > 0;
        let mut place = self.0.kept();
        let mut kept = place.take();
        if !kept.as_mut().is_some_and(|kept| kept.running.is_alive()) {
            // One that has died is out of the way before the next one starts.
            drop(kept.take());
            let running = Running::start(&self.0.setup, &stopped)?;
            kept = Some(self.keep(running)?);
        }
        let Some(mut kept) = kept else {
            return Err(EngineFault::NotStarted);
        };
        let answer = kept.running.ask(request, limits.answer, &stopped);
        kept.used = Instant::now();
        // After any other fault nobody knows what it is doing. Dropping `kept` ends it.
        if matches!(answer, Ok(_) | Err(EngineFault::Refused(_))) {
            *place = Some(kept);
        }
        answer
    }

    fn keep(&self, running: Running) -> Result<Kept, EngineFault> {
        let (here, gone) = channel();
        let shared = Arc::downgrade(&self.0);
        let idle = self.0.setup.limits.idle;
        thread::Builder::new()
            .name("engine idle".into())
            .spawn(move || end_when_idle(&shared, &gone, idle))
            .map_err(|_| EngineFault::NotStarted)?;
        Ok(Kept {
            running,
            used: Instant::now(),
            _here: here,
        })
    }

    /// For "cancel" and before a heavy system repair. A question under way ends with `Stopped`. When this
    /// returns, the process is gone and its memory is free.
    pub fn stop(&self) {
        self.0.stops.fetch_add(1, Ordering::AcqRel);
        self.0.kept().take();
        self.0.stops.fetch_sub(1, Ordering::AcqRel);
    }
}

fn end_when_idle(shared: &Weak<Shared>, gone: &Receiver<()>, idle: Duration) {
    // The first look comes after the whole time: until the first answer the engine is not in its place.
    let mut left = idle;
    while gone.recv_timeout(left) == Err(RecvTimeoutError::Timeout) {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let mut place = shared.kept();
        // While a question is asked the lock is held, so by now it has been answered or the engine is gone.
        if gone.try_recv() == Err(TryRecvError::Disconnected) {
            return;
        }
        let Some(kept) = place.as_ref() else {
            return;
        };
        left = idle.saturating_sub(kept.used.elapsed());
        if left.is_zero() {
            place.take();
            return;
        }
    }
}
