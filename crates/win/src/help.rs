//! The help with a trouble that a person describes, for a window: the agent of `mend_core::agent` on this PC.
//! ARCHITECTURE "Agent" describes the whole.
//!
//! - Two threads. "help" has the one session and takes it from the words to an end with `engine::talk`. "model"
//!   has the file of the model. A download takes an hour on a slow line, and a question must not wait for it.
//! - `Help::say` never waits. Whatever can be stopped gets a number when it is said, and a stop counts for all
//!   numbers so far. So a stop reaches a question that has not begun yet and never the one after it.
//! - Every question ends with exactly one `Ended` or `Stopped`. The window waits for it before the next one.
//! - A check runs on a thread of its own with the limits of its probes. After a stop nobody waits for it. What it
//!   has brought is told at once, as code reads it: a person follows the checks and does not wait for the end.
//! - A graphics card is tried when nobody waits: after the download, and after a question is over while no
//!   verdict is known. Whatever the person says next ends the trial, and it is made again later.
//! - Without an engine or a model the session hears that the engine did not start, and code goes on alone.
//! - The session lies in `question.json` while it lasts, because it holds the words of the person: a stop,
//!   `Forget`, a new question and the end of the window delete it. What an app that died has left is told at the
//!   next start. Nothing here writes a log.
//! - Nothing here changes the PC. A change is an end like any other, and the repair decides again by itself.

use std::{
    fmt,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use mend_core::{
    agent::{
        look::{Check, Looked, Notice, Outcome, Seen},
        model::{Lack, Model, for_ram},
        session::{Ended, Next, Session, Words},
    },
    probe::{
        Answer, Limits,
        events::{Channel, DEFAULT_LEVELS},
        passport::Memory,
    },
    repair::{Facts, Reach},
};

use crate::{
    engine::{
        self, Engine,
        gpu::{self, Known},
        talk::{load, talk},
    },
    model::{Fault, Progress, Store},
    probe::{drive, events, passport, startup, throttle},
    repair::facts,
};

pub struct Setup {
    /// The user's `LocalAppData` folder.
    pub base: PathBuf,
    /// `llama-server.exe`. The app works without it.
    pub engine: PathBuf,
}

/// What the window says.
#[derive(Clone, PartialEq, Eq)]
pub enum Say {
    /// A new question. It takes the place of the one before.
    Ask(String),
    /// More about the present one.
    More(String),
    /// Go on with the one that `Event::Left` has told of.
    GoOn,
    /// The person has done what the answer said, and the trouble is still there.
    DidNotHelp,
    Cancel,
    /// The question is over, and nothing of it stays.
    Forget,
    /// Tell the state of the model again: programs were closed or files deleted since.
    LookAtModel,
    FetchModel,
    StopFetch,
    RemoveModel,
}

/// Without the words of the person.
impl fmt::Debug for Say {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ask(_) => "Ask",
            Self::More(_) => "More",
            Self::GoOn => "GoOn",
            Self::DidNotHelp => "DidNotHelp",
            Self::Cancel => "Cancel",
            Self::Forget => "Forget",
            Self::LookAtModel => "LookAtModel",
            Self::FetchModel => "FetchModel",
            Self::StopFetch => "StopFetch",
            Self::RemoveModel => "RemoveModel",
        })
    }
}

/// What the window hears.
#[derive(Debug)]
pub enum Event {
    Model(ModelState),
    /// This is being looked at.
    Looking(Check),
    /// The check that was told last is made, or an app that died had made it for the question that goes on.
    /// Without its log, which may hold anything.
    Looked {
        check: Check,
        /// That of `Seen`.
        status: String,
        outcome: Outcome,
        notices: Vec<Notice>,
        /// Of a check of the network that has a clear result.
        reach: Option<Reach>,
    },
    /// The model is asked. Without one the next event follows at once.
    Thinking,
    Ended(Ended),
    /// The question was stopped and is forgotten.
    Stopped,
    /// An app that died has left this question. It waits for `GoOn` or `Forget`.
    Left(Words),
}

impl From<&Seen> for Event {
    fn from(seen: &Seen) -> Self {
        Self::Looked {
            check: seen.check,
            status: seen.status.clone(),
            outcome: seen.outcome,
            notices: seen.notices.clone(),
            reach: seen.reach(),
        }
    }
}

#[derive(Debug, Default)]
pub enum ModelState {
    /// This copy of the app has no engine, or the memory of the PC could not be read: there is nothing to offer.
    #[default]
    None,
    Missing {
        model: &'static Model,
        /// Bytes of an earlier try.
        here: u64,
        lack: Option<Lack>,
    },
    Fetching {
        model: &'static Model,
        here: u64,
    },
    Checking,
    /// The model is here, and the processor and the graphics card are compared with it. A question ends that.
    Trying(&'static Model),
    Ready(&'static Model),
    /// The file could not be fetched or removed.
    Fault(Fault),
}

/// As long as the repair of the network waits. There the reason stands.
const LIMITS: Limits = Limits {
    time: facts::LIMITS.time,
    items: 256,
};
/// How long a stop may wait for a check.
const STEP: Duration = Duration::from_millis(100);
/// Between two reports of a download. Each one draws the window.
const REPORT: Duration = Duration::from_millis(250);

type Tell = Arc<dyn Fn(Event) + Send + Sync>;
type Look = Arc<dyn Fn(Check) -> Looked + Send + Sync>;

/// Gives numbers to what can be stopped.
#[derive(Default)]
struct Turns {
    last: AtomicU64,
    stopped: AtomicU64,
}

impl Turns {
    fn next(&self) -> u64 {
        self.last.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn stop(&self) {
        self.stopped
            .store(self.last.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    fn is_stopped(&self, turn: u64) -> bool {
        self.stopped.load(Ordering::SeqCst) >= turn
    }

    fn is_last(&self, turn: u64) -> bool {
        self.last.load(Ordering::SeqCst) == turn
    }
}

#[derive(Default)]
struct Shared {
    questions: Turns,
    fetches: Turns,
    /// Kept from one question to the next, because loading the model takes the most time.
    engine: Mutex<Option<Arc<Engine>>>,
    /// Held while a card is tried. That engine is none of the above, and it has the file of the model open.
    trial: Mutex<()>,
}

impl Shared {
    fn trial(&self) -> MutexGuard<'_, ()> {
        self.trial.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn engine(&self) -> MutexGuard<'_, Option<Arc<Engine>>> {
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// For the thread of the questions, each with its turn.
enum Order {
    Say(u64, Say),
    /// The model has just arrived.
    TryCard(u64),
    /// The window has closed. The other thread has a sender too and may be busy with the disk for a while, and
    /// the words of the person must not wait for it.
    End,
}

/// Its functions never wait. Dropping it stops everything and forgets the question.
pub struct Help {
    questions: Sender<Order>,
    files: Sender<(u64, Say)>,
    shared: Arc<Shared>,
}

impl Help {
    /// What does not fit the moment is ignored or ends with `Stopped`.
    pub fn say(&self, say: Say) {
        let shared = &self.shared;
        match say {
            Say::Cancel => shared.questions.stop(),
            Say::StopFetch => shared.fetches.stop(),
            Say::LookAtModel | Say::FetchModel | Say::RemoveModel => {
                let _ = self.files.send((shared.fetches.next(), say));
            }
            Say::Ask(_) | Say::More(_) | Say::GoOn | Say::DidNotHelp | Say::Forget => {
                let order = Order::Say(shared.questions.next(), say);
                let _ = self.questions.send(order);
            }
        }
    }
}

impl Drop for Help {
    fn drop(&mut self) {
        self.shared.questions.stop();
        self.shared.fetches.stop();
        let _ = self.questions.send(Order::End);
    }
}

/// What a question needs of the PC. The tests bring their own.
struct Tools {
    look: Look,
    /// `None` while there is no engine or no model.
    engine: Box<dyn Fn() -> Option<engine::Setup> + Send>,
    /// `None` when there is nothing to try.
    card: Box<dyn Fn() -> Option<CardTrial> + Send>,
}

type UntilStopped = dyn FnOnce(&dyn Fn() -> bool);

/// Takes about a minute, unless it is stopped.
struct CardTrial {
    model: &'static Model,
    run: Box<UntilStopped>,
}

/// Starts both threads. `tell` runs on them, so it only passes the event on.
pub fn start(setup: Setup, tell: impl Fn(Event) + Send + Sync + 'static) -> io::Result<Help> {
    let file = ModelFile {
        store: Store::new(&setup.base),
        base: setup.base.clone(),
        engine: setup.engine,
    };
    let whole = {
        let (base, engine) = (setup.base.clone(), file.engine.clone());
        move || {
            let model = for_ram(memory().data()?.total_bytes);
            let setup = engine::Setup {
                program: engine.clone(),
                model: Store::new(&base).whole(model)?,
                needs_bytes: model.needs_bytes,
                card: None,
                limits: engine::Limits::default(),
            };
            Some((model, setup))
        }
    };
    let tools = Tools {
        look: Arc::new(look),
        engine: Box::new({
            let (whole, base) = (whole.clone(), setup.base.clone());
            move || {
                let (model, mut setup) = whole()?;
                if let Known::Use(card) = gpu::known(&base, model) {
                    setup.card = Some(card);
                }
                Some(setup)
            }
        }),
        card: Box::new({
            let base = setup.base.clone();
            move || {
                let (model, setup) = whole()?;
                let base = base.clone();
                (gpu::known(&base, model) == Known::Unchecked).then(|| CardTrial {
                    model,
                    // The verdict is on the disk, and the next engine asks for it.
                    run: Box::new(move |stopped| {
                        gpu::check(&base, model, &setup, stopped);
                    }),
                })
            }
        }),
    };
    start_with(&setup.base, tools, file, tell)
}

fn start_with(
    base: &Path,
    tools: Tools,
    file: ModelFile,
    tell: impl Fn(Event) + Send + Sync + 'static,
) -> io::Result<Help> {
    let tell: Tell = Arc::new(tell);
    let shared = Arc::new(Shared::default());
    let (questions, asked) = channel();
    let (files, wanted) = channel();
    let help = Help {
        questions: questions.clone(),
        files,
        shared: Arc::clone(&shared),
    };
    let desk = Desk {
        place: Place::new(base),
        tools,
        tell: Arc::clone(&tell),
        shared: Arc::clone(&shared),
        session: None,
        tried_card: false,
    };
    thread::Builder::new()
        .name("help".into())
        .spawn(move || desk.run(&asked))?;
    thread::Builder::new()
        .name("model".into())
        .spawn(move || file.run(&wanted, &questions, &tell, &shared))?;
    Ok(help)
}

/// Where the session lies.
struct Place {
    file: PathBuf,
    /// Held as long as this app lives: a second window must neither take the question of the first one for
    /// one that was left, nor write over it.
    _lock: Option<File>,
}

impl Place {
    fn new(base: &Path) -> Self {
        let folder = base.join("OxiMend");
        // When it cannot be made, the session is not written down, and the help goes on.
        let _ = fs::create_dir_all(&folder);
        let path = folder.join("question.lock");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path);
        let lock = lock.ok().filter(|lock| lock.try_lock().is_ok());
        Self {
            file: match lock {
                Some(_) => folder.join("question.json"),
                // Nothing can lie below a file, so a second window writes nothing down.
                None => path.join("none"),
            },
            _lock: lock,
        }
    }

    fn clear(&self) {
        // Mostly there is none.
        let _ = fs::remove_file(&self.file);
    }
}

/// The thread of the questions.
struct Desk {
    place: Place,
    tools: Tools,
    tell: Tell,
    shared: Arc<Shared>,
    session: Option<Session>,
    /// Once for each start of the app is enough: too little memory now is too little in a minute.
    tried_card: bool,
}

impl Desk {
    fn run(mut self, asked: &Receiver<Order>) {
        self.session = load(&self.place.file)
            // The person has seen this end, or was about to: asking again is easier than explaining it.
            .filter(|session| !matches!(session.next(), Next::Ended(_)));
        match &self.session {
            Some(session) => (self.tell)(Event::Left(session.complaint().clone())),
            None => self.place.clear(),
        }
        for order in asked {
            let (turn, say) = match order {
                Order::Say(turn, say) => (turn, say),
                Order::TryCard(turn) => {
                    self.try_card(turn);
                    continue;
                }
                Order::End => break,
            };
            match (say, &mut self.session) {
                (Say::Ask(words), session) => *session = Some(Session::new(&words)),
                (Say::More(words), Some(session)) => session.more(&words),
                (Say::DidNotHelp, Some(session)) => session.pc_changed(),
                // The answer will rest on them, and this window has not heard of them.
                (Say::GoOn, Some(session)) => session
                    .seen()
                    .iter()
                    .for_each(|seen| (self.tell)(seen.into())),
                (Say::Forget, _) => {
                    self.forget();
                    self.try_card(turn);
                    continue;
                }
                _ => {}
            }
            self.answer(turn);
        }
        self.forget();
        // The window waits for this thread and then ends the app. Only an engine that has ended before gives its card
        // the verdict back, and without it the card would be tried anew after the next question.
        let engine = self.shared.engine().take();
        if let Some(engine) = engine {
            engine.stop();
        }
    }

    fn forget(&mut self) {
        self.session = None;
        self.place.clear();
    }

    /// Until the person says something, which has a later turn.
    fn try_card(&mut self, turn: u64) {
        let shared = Arc::clone(&self.shared);
        let stopped = || shared.questions.is_stopped(turn) || !shared.questions.is_last(turn);
        let _trial = shared.trial();
        if self.tried_card || stopped() {
            return;
        }
        // While a card is in use its verdict is off the disk, which looks like none.
        if shared.engine().as_ref().is_some_and(|it| it.has_card()) {
            return;
        }
        let Some(trial) = (self.tools.card)() else {
            return;
        };
        // Both would need the memory.
        let engine = shared.engine().take();
        if let Some(engine) = engine {
            engine.stop();
        }
        (self.tell)(Event::Model(ModelState::Trying(trial.model)));
        (trial.run)(&stopped);
        self.tried_card = !stopped();
        (self.tell)(Event::Model(ModelState::Ready(trial.model)));
    }

    fn answer(&mut self, turn: u64) {
        let shared = Arc::clone(&self.shared);
        let stopped = || shared.questions.is_stopped(turn);
        let ended = self.session.as_mut().and_then(|session| {
            let engine = engine(&self.tools, &shared);
            let mut look = |check| {
                (self.tell)(Event::Looking(check));
                let looked = look_until(&self.tools.look, check, &stopped);
                if !stopped() {
                    (self.tell)((&looked.read()).into());
                }
                looked
            };
            let asks = || (self.tell)(Event::Thinking);
            // A session that could not be written down only does not outlive the app.
            talk(
                session,
                &self.place.file,
                &engine,
                &stopped,
                &asks,
                &mut look,
            )
            .ended
        });
        if let Some(ended) = ended.filter(|_| !stopped()) {
            (self.tell)(Event::Ended(ended));
        } else {
            self.forget();
            (self.tell)(Event::Stopped);
        }
    }
}

/// The engine of this moment: the model may have come or gone since the last question.
fn engine(tools: &Tools, shared: &Shared) -> Arc<Engine> {
    let mut kept = shared.engine();
    if let Some(engine) = &*kept {
        return Arc::clone(engine);
    }
    if let Some(setup) = (tools.engine)() {
        return Arc::clone(kept.insert(Arc::new(Engine::new(setup))));
    }
    // No such program: every question fails at once with `NotStarted`.
    Arc::new(Engine::new(engine::Setup {
        program: PathBuf::new(),
        model: PathBuf::new(),
        needs_bytes: 0,
        card: None,
        limits: engine::Limits::default(),
    }))
}

/// Makes a check and returns at a stop, whatever a silent drive does.
fn look_until(look: &Look, check: Check, stopped: &dyn Fn() -> bool) -> Looked {
    let (done, looked) = channel();
    let look = Arc::clone(look);
    let _ = thread::Builder::new()
        .name("check".into())
        .spawn(move || done.send(look(check)));
    loop {
        match looked.recv_timeout(STEP) {
            Ok(looked) => return looked,
            Err(RecvTimeoutError::Timeout) if !stopped() => {}
            // The answer to another check ends the talk, see `talk::Talked`.
            Err(_) if check == Check::Memory => return Looked::DiskSpace(Answer::Timeout),
            Err(_) => return Looked::Memory(Answer::Timeout),
        }
    }
}

fn look(check: Check) -> Looked {
    let log = |channel| events::by_level(LIMITS, channel, &DEFAULT_LEVELS);
    match check {
        Check::Network => Looked::Network(Box::new(network())),
        Check::Drives => Looked::Drives(drive::drives(LIMITS)),
        Check::DiskSpace => Looked::DiskSpace(passport::disks(LIMITS)),
        Check::Memory => Looked::Memory(memory()),
        Check::Graphics => Looked::Graphics(passport::gpus(LIMITS)),
        Check::HardwareEvents => Looked::HardwareEvents(events::hardware(LIMITS), now()),
        Check::Processor => Looked::Processor(
            Box::new(throttle::throttle(LIMITS)),
            passport::power_plan(LIMITS),
        ),
        Check::Startup => Looked::Startup(startup::startup(LIMITS)),
        Check::SystemLog => Looked::SystemLog(log(Channel::System), now()),
        Check::ApplicationLog => Looked::ApplicationLog(log(Channel::Application), now()),
    }
}

fn network() -> Facts {
    let mut facts = Facts::unread();
    let (tell, told) = channel();
    // Each read has its own limit, and after the last one the channel is closed.
    facts::start(move |fact| drop(tell.send(fact)));
    for fact in told {
        facts.take(fact);
    }
    facts
}

fn memory() -> Answer<Memory> {
    passport::memory(LIMITS)
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0))
}

/// The thread of the model file.
struct ModelFile {
    store: Store,
    base: PathBuf,
    engine: PathBuf,
}

impl ModelFile {
    fn run(
        self,
        wanted: &Receiver<(u64, Say)>,
        questions: &Sender<Order>,
        tell: &Tell,
        shared: &Shared,
    ) {
        tell(Event::Model(self.state()));
        for (turn, say) in wanted {
            let fetches = say == Say::FetchModel;
            let state = match say {
                Say::FetchModel => self.fetch(tell, &|| shared.fetches.is_stopped(turn)),
                Say::RemoveModel => {
                    // A later turn ends a trial. Windows deletes no file that an engine has open, so until
                    // it is gone nothing starts on it.
                    shared.questions.next();
                    let _trial = shared.trial();
                    let mut kept = shared.engine();
                    let engine = kept.take();
                    let _held = engine.as_deref().map(Engine::hold);
                    let removed = self.store.remove();
                    removed.map_or_else(
                        |error| ModelState::Fault(Fault::Disk(error)),
                        |()| self.state(),
                    )
                }
                _ => self.state(),
            };
            let arrived = fetches && matches!(state, ModelState::Ready(_));
            tell(Event::Model(state));
            if arrived {
                let _ = questions.send(Order::TryCard(shared.questions.next()));
            }
        }
    }

    fn state(&self) -> ModelState {
        let memory = memory();
        let Some(memory) = memory.data().filter(|_| self.engine.is_file()) else {
            return ModelState::None;
        };
        let model = for_ram(memory.total_bytes);
        if self.store.whole(model).is_some() {
            return ModelState::Ready(model);
        }
        let here = self.store.here(model);
        ModelState::Missing {
            model,
            here,
            lack: model.lack(memory.free_bytes, self.free_disk(), here),
        }
    }

    /// On the drive of the model. When nobody knows it, the download itself will tell of a full one.
    fn free_disk(&self) -> u64 {
        let disks = passport::disks(LIMITS);
        let mut disks = disks.data().into_iter().flatten();
        let own = disks.find(|disk| self.base.starts_with(&disk.root));
        own.and_then(|disk| disk.space.data())
            .map_or(u64::MAX, |space| space.free_bytes)
    }

    /// Returns the state after it. The person may have agreed long after the offer was made, so whether there is
    /// room is asked again.
    fn fetch(&self, tell: &Tell, stopped: &dyn Fn() -> bool) -> ModelState {
        let state = self.state();
        let ModelState::Missing {
            model,
            here,
            lack: None,
        } = state
        else {
            return state;
        };
        tell(Event::Model(ModelState::Fetching { model, here }));
        let mut last = Instant::now();
        let mut heard = |progress| match progress {
            Progress::Checking => tell(Event::Model(ModelState::Checking)),
            Progress::Here(here) if last.elapsed() >= REPORT => {
                last = Instant::now();
                tell(Event::Model(ModelState::Fetching { model, here }));
            }
            Progress::Here(_) => {}
        };
        match self.store.fetch(model, stopped, &mut heard) {
            Ok(_) | Err(Fault::Stopped) => self.state(),
            Err(fault) => ModelState::Fault(fault),
        }
    }
}

#[cfg(test)]
mod tests;
