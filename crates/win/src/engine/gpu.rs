//! The check of a graphics card before the model runs on it (DECISIONS D13), and what became of it.
//! The rules are in `mend_core::agent::gpu`.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mend_core::{
    agent::{
        gpu::{self, Device, Trial},
        model::Model,
        prompt::Request,
        session::EngineFault,
    },
    probe::{Limits, passport::Gpu},
};
use serde::{Deserialize, Serialize};

use super::{
    Setup,
    process::{Running, list_devices},
};
use crate::probe::{events, passport};

const PROBE: Limits = Limits {
    time: Duration::from_secs(10),
    items: 64,
};

/// How much longer than the processor the first answer of a card may take: its driver builds the programs of the
/// engine during that one and keeps them (DECISIONS D13 has the numbers). One that is cut off meanwhile has built
/// for nothing.
const BUILDING: Duration = Duration::from_mins(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Found {
    /// Written before a card gets work. If it is still there later, the card took the app or the whole PC
    /// down with it.
    Trying,
    Passed(String),
    /// No card, or none that passed.
    Nothing,
}

#[derive(Debug, Serialize, Deserialize)]
struct Verdict {
    key: String,
    found: Found,
}

/// A card that has passed. While it is in use its verdict is off the disk, so one that takes the PC down has
/// to pass again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub(super) id: String,
    file: PathBuf,
    key: String,
}

pub(super) struct InUse(Card);

impl Card {
    #[cfg(test)]
    pub(crate) fn made_up(base: &Path) -> Self {
        Self {
            id: "Vulkan0".into(),
            file: file(base),
            key: "made up".into(),
        }
    }

    pub(super) fn begin(&self) -> io::Result<InUse> {
        fs::remove_file(&self.file).or_else(|error| match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })?;
        Ok(InUse(self.clone()))
    }

    /// It failed in use. Until its driver changes the processor does the work.
    pub(super) fn failed(&self) {
        let _ = write(&self.file, &self.key, Found::Nothing);
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        // Without the file the card is only checked once more.
        let found = Found::Passed(self.0.id.clone());
        let _ = write(&self.0.file, &self.0.key, found);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Known {
    Use(Card),
    /// The processor does the work.
    Processor,
    /// `check` takes about a minute and is worth it when nobody waits.
    Unchecked,
}

/// What an earlier check has found. `base` is the user's `LocalAppData` folder.
pub fn known(base: &Path, model: &Model) -> Known {
    let Some((gpus, true)) = cards() else {
        return Known::Processor;
    };
    known_for(&gpus, base, model)
}

fn known_for(gpus: &[Gpu], base: &Path, model: &Model) -> Known {
    let (file, key) = (file(base), gpu::key(gpus, model.file));
    let verdict = fs::read(&file).ok();
    let verdict = verdict.and_then(|bytes| serde_json::from_slice::<Verdict>(&bytes).ok());
    match verdict.filter(|verdict| verdict.key == key) {
        None => Known::Unchecked,
        Some(Verdict {
            found: Found::Passed(id),
            ..
        }) => Known::Use(Card { id, file, key }),
        Some(_) => Known::Processor,
    }
}

/// Lets the processor and each card answer the same long question. It ends early when `stopped` says so, and
/// then nothing is known. The engine of the app must not run meanwhile: both would need the memory.
pub fn check(base: &Path, model: &Model, setup: &Setup, stopped: &dyn Fn() -> bool) -> Known {
    match cards() {
        Some((gpus, true)) => check_these(&gpus, base, model, setup, stopped),
        _ => Known::Processor,
    }
}

fn check_these(
    gpus: &[Gpu],
    base: &Path,
    model: &Model,
    setup: &Setup,
    stopped: &dyn Fn() -> bool,
) -> Known {
    let card = |id| Card {
        id,
        file: file(base),
        key: gpu::key(gpus, model.file),
    };
    // Naming the cards already wakes their driver.
    let any = card(String::new());
    let Ok(printed) = any.trying(|| list_devices(setup, stopped)) else {
        return Known::Unchecked;
    };
    let devices = gpu::worth_a_try(gpu::devices(&printed), gpus, model);
    let (devices, busy): (Vec<_>, Vec<_>) = devices
        .into_iter()
        .partition(|device| gpu::has_room(device, model));
    match pick(devices, setup, &card, stopped) {
        Ok(Some(card)) if write(&card.file, &card.key, Found::Passed(card.id.clone())).is_ok() => {
            Known::Use(card)
        }
        Ok(_) if busy.is_empty() => {
            any.failed();
            Known::Processor
        }
        // A game that fills a card now says nothing about the next time.
        Ok(_) | Err(_) => Known::Unchecked,
    }
}

/// An error says nothing about a card.
fn pick(
    devices: Vec<Device>,
    setup: &Setup,
    card: &dyn Fn(String) -> Card,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Card>, EngineFault> {
    let Some(question) = gpu::question().filter(|_| !devices.is_empty()) else {
        return Ok(None);
    };
    let processor = trial(setup, None, &question, setup.limits.answer, stopped)?;
    for device in devices {
        let card = card(device.id);
        // A slow card gets a second try, and then no longer than the processor.
        for limit in [processor.took + BUILDING, processor.took] {
            let answer = card.trying(|| trial(setup, Some(&card), &question, limit, stopped));
            match answer {
                Ok(answer) if gpu::passes(&processor, &answer) => return Ok(Some(card)),
                Ok(answer) if !gpu::is_fast(processor.took, answer.took) => {}
                Err(fault @ (EngineFault::Stopped | EngineFault::TooLittleMemory)) => {
                    return Err(fault);
                }
                Ok(_) | Err(_) => break,
            }
        }
    }
    Ok(None)
}

fn trial(
    setup: &Setup,
    card: Option<&Card>,
    question: &Request,
    limit: Duration,
    stopped: &dyn Fn() -> bool,
) -> Result<Trial, EngineFault> {
    let mut running = Running::start(setup, card.map(|card| card.id.as_str()), stopped)?;
    let started = Instant::now();
    let reply = running.ask(question, limit, stopped)?;
    // One that dies right after its answer is no engine to rely on.
    if !running.is_alive() {
        return Err(EngineFault::Died);
    }
    Ok(Trial {
        took: started.elapsed(),
        reply,
    })
}

impl Card {
    /// Leaves `Trying` on the disk for as long as `work` runs.
    fn trying<T>(&self, work: impl FnOnce() -> Result<T, EngineFault>) -> Result<T, EngineFault> {
        // Without the note a card that takes the PC down would be tried again and again.
        write(&self.file, &self.key, Found::Trying).map_err(|_| EngineFault::NotStarted)?;
        let done = work();
        fs::remove_file(&self.file).map_err(|_| EngineFault::NotStarted)?;
        done
    }
}

/// The cards of this PC, and whether they may get work at all.
fn cards() -> Option<(Vec<Gpu>, bool)> {
    let gpus = passport::gpus(PROBE).data()?.clone();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let now = i64::try_from(now.as_millis()).ok()?;
    let events = events::hardware(PROBE);
    // A log that cannot be read says nothing against a card.
    let ill = events
        .data()
        .is_some_and(|events| gpu::was_ill_lately(events, now));
    Some((gpus, !ill))
}

fn file(base: &Path) -> PathBuf {
    base.join("OxiMend").join("gpu-check.json")
}

/// On the disk when it returns: the next moment may take the PC down.
fn write(file: &Path, key: &str, found: Found) -> io::Result<()> {
    use io::Write;
    let verdict = Verdict {
        key: key.to_owned(),
        found,
    };
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = fs::File::create(file)?;
    file.write_all(&serde_json::to_vec(&verdict)?)?;
    file.sync_all()
}
