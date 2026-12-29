//! The model engine: `llama-server` as a child of the app. ARCHITECTURE "Engine" describes the whole.

pub mod gpu;
pub mod http;
mod process;
pub mod talk;

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use gpu::{Card, InUse};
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
    /// A graphics card that has passed its check. Without one the processor does the work.
    pub card: Option<Card>,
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
    /// The card has failed in use.
    no_card: AtomicBool,
    /// How many `Held` there are.
    held: AtomicU32,
    /// How many there have been. A question compares it with the number at its start, so it also hears of a
    /// stop that has come and gone since.
    stops: AtomicU64,
    kept: Mutex<Option<Kept>>,
}

struct Kept {
    /// Dropped before the note that the card is in use.
    running: Running,
    _card: Option<InUse>,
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
            no_card: AtomicBool::new(false),
            held: AtomicU32::new(0),
            stops: AtomicU64::new(0),
            kept: Mutex::new(None),
        }))
    }

    /// Whether it was given a card that has passed.
    pub fn has_card(&self) -> bool {
        self.0.setup.card.is_some()
    }

    /// Waits for the answer, never longer than the limits. A second question meanwhile is `Busy`.
    pub fn ask(&self, request: &Request) -> Result<Reply, EngineFault> {
        self.ask_unless(request, &|| false)
    }

    /// The same, and it ends with `Stopped` once `stopped` says so. That one must not wait for the engine.
    pub fn ask_unless(
        &self,
        request: &Request,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Reply, EngineFault> {
        let before = self.0.stops.load(Ordering::Acquire);
        if self.0.asking.swap(true, Ordering::AcqRel) {
            return Err(EngineFault::Busy);
        }
        let answer = if stopped() {
            Err(EngineFault::Stopped)
        } else {
            self.ask_alone(request, &|| {
                stopped()
                    || self.0.held.load(Ordering::Acquire) > 0
                    || self.0.stops.load(Ordering::Acquire) != before
            })
        };
        self.0.asking.store(false, Ordering::Release);
        answer
    }

    /// What a card cannot do the processor does, and the card is out until its driver changes.
    fn ask_alone(
        &self,
        request: &Request,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Reply, EngineFault> {
        let is_out = self.0.no_card.load(Ordering::Acquire);
        let Some(card) = self.0.setup.card.as_ref().filter(|_| !is_out) else {
            return self.ask_on(None, request, stopped);
        };
        match self.ask_on(Some(card), request, stopped) {
            Err(
                EngineFault::Died
                | EngineFault::Silent
                | EngineFault::Garbled
                | EngineFault::NotStarted,
            ) => {
                // Its process is gone by now, as after every such fault.
                self.0.no_card.store(true, Ordering::Release);
                card.failed();
                self.ask_on(None, request, stopped)
            }
            answer => answer,
        }
    }

    fn ask_on(
        &self,
        card: Option<&Card>,
        request: &Request,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Reply, EngineFault> {
        let limits = self.0.setup.limits;
        let mut place = self.0.kept();
        // While it is held not even a process that ends at once may start.
        if stopped() {
            return Err(EngineFault::Stopped);
        }
        let mut kept = place.take();
        if !kept.as_mut().is_some_and(|kept| kept.running.is_alive()) {
            // One that has died is out of the way before the next one starts.
            drop(kept.take());
            let in_use = card.map(Card::begin).transpose();
            let in_use = in_use.map_err(|_| EngineFault::NotStarted)?;
            let id = card.map(|card| card.id.as_str());
            let running = Running::start(&self.0.setup, id, stopped)?;
            kept = Some(self.keep(running, in_use)?);
        }
        let Some(mut kept) = kept else {
            return Err(EngineFault::NotStarted);
        };
        let answer = kept.running.ask(request, limits.answer, stopped);
        kept.used = Instant::now();
        // After any other fault nobody knows what it is doing. Dropping `kept` ends it.
        if matches!(answer, Ok(_) | Err(EngineFault::Refused(_))) {
            *place = Some(kept);
        }
        answer
    }

    fn keep(&self, running: Running, card: Option<InUse>) -> Result<Kept, EngineFault> {
        let (here, gone) = channel();
        let shared = Arc::downgrade(&self.0);
        let idle = self.0.setup.limits.idle;
        thread::Builder::new()
            .name("engine idle".into())
            .spawn(move || end_when_idle(&shared, &gone, idle))
            .map_err(|_| EngineFault::NotStarted)?;
        Ok(Kept {
            running,
            _card: card,
            used: Instant::now(),
            _here: here,
        })
    }

    /// For "cancel". A question under way ends with `Stopped`, the next one starts the engine again, so a
    /// whole `talk` has its own way to be stopped. When this returns, the process is gone and its memory is
    /// free.
    pub fn stop(&self) {
        drop(self.hold());
    }

    /// The same before a heavy system repair: until the value is dropped, every question is `Stopped` and
    /// nothing starts.
    #[must_use = "dropping it lets the engine start again"]
    pub fn hold(&self) -> Held {
        self.0.held.fetch_add(1, Ordering::AcqRel);
        self.0.stops.fetch_add(1, Ordering::AcqRel);
        let held = Held(Arc::clone(&self.0));
        self.0.kept().take();
        held
    }
}

/// Keeps the engine from starting. It owns its part, so it can go to the thread of the repair.
pub struct Held(Arc<Shared>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.held.fetch_sub(1, Ordering::AcqRel);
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
