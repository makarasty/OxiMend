//! The guided repair of the network on this PC, for a window that is shown later. The rules are in
//! `mend_core::repair`; ARCHITECTURE "Network repair" describes the whole.

pub(crate) mod facts;
mod run;

use std::{
    io,
    os::windows::io::OwnedHandle,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
    thread,
    time::Duration,
};

use mend_core::{
    catalogue::Entry,
    contract::{EntryId, Fault, InEffect, Language, Reason, Scope, Target, UndoStop, Value},
    journal::{ChangeId, SessionId, State},
    repair::{Fact, Finding, Fix, Helped, Reach},
};

use crate::worker::{client::Canceller, host::Start};

/// Starts the worker for this app and returns its process. It may take as long as the UAC prompt.
pub type Launch = dyn Fn(&Start) -> io::Result<OwnedHandle> + Send;

pub struct Setup {
    /// The user's `LocalAppData` folder.
    pub base: PathBuf,
    pub language: Language,
    /// `worker::client::launch` with the path of the worker.
    pub launch: Box<Launch>,
}

/// What the window hears, in this order for each repair: facts, `Found`, `Offer`, the change, facts
/// again, `Checked`. Everything is a value. The words are the window's own.
#[derive(Debug)]
pub enum Event {
    /// One answer of the present look at the network.
    Fact(Fact),
    /// All answers are in, and this is what they mean.
    Found {
        reach: Reach,
        findings: Vec<Finding>,
    },
    /// Nothing happens until `Say::Answer`.
    Offer(Offer),
    Waiting(Wait),
    /// The change being made, counted from 0.
    Progress {
        step: u32,
        of: u32,
    },
    /// What became of a change, also of one from an earlier run or of an undo.
    Change {
        scope: Scope,
        session: SessionId,
        change: ChangeId,
        state: State,
        fault: Option<Fault>,
    },
    /// What a repair has brought. After `NoHelp` it is undone next, if it can be.
    Checked {
        fix: Fix,
        helped: Helped,
    },
    /// The changes of this side that are still in effect, the newest first, whenever the list is new. Each
    /// can be undone with `Say::Undo`, also after the app was restarted. The list of the system then comes
    /// from a file of the app, so no rights are needed to show it. An adapter has the name that the person
    /// knows in place of its GUID, here and in `Unfinished`. One that is gone keeps the GUID.
    InEffect {
        scope: Scope,
        changes: Vec<InEffect>,
    },
    /// A change whose check was cut short, or that waited for a restart, did help: `Back`, or `Fixed` while
    /// something else is still wrong. The entry of one from an earlier run is known only while it can be
    /// undone.
    DidHelp {
        entry: Option<EntryId>,
        helped: Helped,
    },
    /// The check of these changes was cut short, now or in an earlier run, and there is still no internet.
    /// With a number nothing happens until `Say::Answer`: a yes undoes them.
    DidNotHelp {
        scope: Scope,
        session: SessionId,
        changes: Vec<ChangeId>,
        undo: Option<u32>,
    },
    /// A change was cut short, now or in an earlier run. Nothing happens until `Say::Settle`.
    Unfinished {
        scope: Scope,
        change: ChangeId,
        target: Target,
        why: Open,
    },
    /// Something did not go as wished. The run goes on.
    Trouble {
        scope: Scope,
        trouble: Trouble,
    },
    /// The run rests until the window says something.
    Ended(End),
}

#[derive(Debug, Clone)]
pub struct Offer {
    /// For the answer: a late click must not agree to another offer.
    pub number: u32,
    pub finding: Finding,
    /// Scope, risk, whether it needs a restart, and whether it can be undone. One that can is put back
    /// when it does not help.
    pub entry: &'static Entry,
    pub changes: Vec<Planned>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub target: Target,
    /// Missing when only the worker may read it. Its own question names it then.
    pub old: Option<Value>,
    pub new: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Windows asks for administrator rights.
    Elevation,
    /// The worker asks its own question, or works.
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Open {
    /// The target holds this, and only the person knows whether they want it. `Extended` for a hosts
    /// file of which only a part was written: finishing puts the whole old file back.
    Asks(Value),
    /// Windows failed half-way, and the target could not be read since.
    Fault(Fault),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// No administrator rights: the person said no to Windows.
    ElevationDeclined,
    /// The person said no to the worker's question.
    Declined,
    /// The person said no to Windows or to the worker when a change was to be undone. It stays in effect.
    UndoDeclined,
    Refused(Reason),
    /// The worker could not be started or reached. The code is that of Windows, if there is one.
    NoWorker(Option<i32>),
    /// The worker is gone in the middle. What became of the change is told by the next one.
    WorkerLost,
    /// Another window of the app, or another worker, holds the journal.
    Busy,
    /// Another program holds the folder of the worker open. Only its end or a restart helps.
    FolderHeld,
    /// The worker is of another version.
    OtherVersion,
    /// A line of the journal was unreadable and is set aside. It may have been the only record of a
    /// change.
    RecordLost {
        line: u32,
    },
    /// The journal cannot be used for changes any more. Undo still works.
    JournalDamaged {
        line: u32,
    },
    JournalNewer {
        line: u32,
    },
    /// The journal cannot be written, so nothing was changed.
    JournalWrite,
    /// The change came out like this, and the journal does not know. The next start looks again.
    NotRecorded {
        change: ChangeId,
        state: State,
    },
    /// The undo ended here. `Say::Undo` with the change in `keep` goes on without it.
    UndoStopped {
        change: ChangeId,
        why: UndoStop,
    },
    /// The change counts only after a restart of Windows.
    RestartFirst,
    /// An earlier run ended while the worker was changing something, by these entries as far as they are known.
    /// `Say::Look` asks the worker.
    MayBeUnfinished(Vec<EntryId>),
    /// An earlier change waited for the restart of Windows that has been since, and nobody has checked it.
    /// Named like those above. `Say::Look` asks the worker.
    RestartDone(Vec<EntryId>),
    /// The last `InEffect` could not be kept for the next start, which may show an older one.
    ListNotSaved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The internet works.
    Works,
    /// Nothing is left to offer. What the last `Found` holds is for the person: a fix to pick, or a
    /// thing to do by hand.
    Explained,
    /// The check could not be read, so nobody knows. A change made last is still there.
    Unknown,
    /// Windows has to restart before the check means anything. Until then nothing is offered.
    Restart,
    Cancelled,
}

/// What the window says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Say {
    Answer {
        offer: u32,
        yes: bool,
    },
    /// Finish a change that was cut short, or leave everything as it is now.
    Settle {
        change: ChangeId,
        finish: bool,
    },
    /// Offer a fix of the last `Found` that has to be asked for.
    Pick(Fix),
    /// Undo what `Change` has told of. `keep` holds what stays.
    Undo {
        scope: Scope,
        session: SessionId,
        keep: Vec<ChangeId>,
    },
    /// Start the worker to see what became of an earlier change.
    Look,
    /// Begin again, with every offer.
    Again,
}

enum Message {
    /// With the number of the look it belongs to.
    Fact(u32, Fact),
    Say(Say),
    Wake,
    Close,
}

/// What the window's thread and the run share.
#[derive(Default)]
struct Shared {
    cancelled: AtomicBool,
    /// The request the worker is at.
    at_work: Mutex<Option<(Canceller, u64)>>,
}

impl Shared {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Tells the worker. Whoever comes second of the cancel and the request does it.
    fn pass_on(&self) {
        const LIMIT: Duration = Duration::from_secs(10);
        let at_work = self.at_work.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_cancelled()
            && let Some((canceller, request)) = &*at_work
        {
            // A worker that is gone needs no cancel.
            let _ = canceller.cancel(*request, LIMIT);
        }
    }
}

/// A repair at work. Its functions never wait. Dropping it is a cancel that also ends the thread.
pub struct Run {
    messages: Sender<Message>,
    shared: Arc<Shared>,
}

impl Run {
    /// What does not fit the moment is ignored, such as the answer to an offer that is gone.
    pub fn say(&self, say: Say) {
        let _ = self.messages.send(Message::Say(say));
    }

    /// Starts nothing new. The change at hand is finished and told, then comes `End::Cancelled`.
    pub fn cancel(&self) {
        self.stop(Message::Wake);
    }

    fn stop(&self, message: Message) {
        self.shared.cancelled.store(true, Ordering::SeqCst);
        let _ = self.messages.send(message);
        let shared = Arc::clone(&self.shared);
        // A pipe may be slow, and this is the window's thread.
        let _ = thread::Builder::new().spawn(move || shared.pass_on());
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop(Message::Close);
    }
}

/// Starts the repair on a thread of its own. `tell` runs on that thread, so it only passes the event on.
pub fn start(setup: Setup, tell: impl Fn(Event) + Send + 'static) -> io::Result<Run> {
    let (messages, inbox) = channel();
    let shared = Arc::new(Shared::default());
    let guide = run::Guide::new(
        setup,
        Box::new(tell),
        messages.clone(),
        inbox,
        Arc::clone(&shared),
    );
    thread::Builder::new()
        .name("repair".into())
        .spawn(move || guide.run())?;
    Ok(Run { messages, shared })
}
