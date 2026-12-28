//! Takes a session to its end: asks the engine, makes the checks, and writes the session down after each step.

use std::{ffi::OsString, fs, io, path::Path};

use mend_core::agent::{
    look::{Check, Looked},
    session::{Ended, EngineFault, Next, Session},
};

use super::Engine;

pub struct Talked {
    /// `None` when it or the engine was stopped, or `look` made another check than it was asked for. The
    /// session waits where it is.
    pub ended: Option<Ended>,
    /// The first failure to write the session down. The help goes on without the file: a full disk is one
    /// of the things people ask about.
    pub saved: io::Result<()>,
}

/// `file` holds the words of the person. It belongs into the user's own profile, and whoever ends the
/// session deletes it. `stopped` is asked before each step and while the engine works, so a stop between two
/// questions counts too. `asks` hears of every question to the engine: that is the only step that takes minutes.
pub fn talk(
    session: &mut Session,
    file: &Path,
    engine: &Engine,
    stopped: &dyn Fn() -> bool,
    asks: &dyn Fn(),
    look: &mut dyn FnMut(Check) -> Looked,
) -> Talked {
    let mut saved = Ok(());
    loop {
        // Also after a failure: a file that was locked may be free again.
        saved = saved.and(save(session, file));
        let ended = match session.next() {
            Next::Ended(ended) => Some(ended),
            _ if stopped() => None,
            Next::Look(check) => {
                if session.looked(&look(check)) {
                    continue;
                }
                None
            }
            Next::Ask(request) => {
                asks();
                let answer = engine.ask_unless(&request, stopped);
                session.answered(
                    answer
                        .as_ref()
                        .map(|reply| &*reply.text)
                        .map_err(|&why| why),
                );
                if answer != Err(EngineFault::Stopped) {
                    continue;
                }
                None
            }
        };
        return Talked { ended, saved };
    }
}

/// The session of an app that did not come to its end. `None` when there is none that can be read.
pub fn load(file: &Path) -> Option<Session> {
    Session::from_json(&fs::read(file).ok()?)
}

/// A crash in the middle leaves the file of the step before. A failure leaves no second copy of the words.
fn save(session: &Session, file: &Path) -> io::Result<()> {
    let mut new = OsString::from(file);
    new.push(".new");
    fs::write(&new, session.to_json())
        .and_then(|()| fs::rename(&new, file))
        .inspect_err(|_| drop(fs::remove_file(&new)))
}
