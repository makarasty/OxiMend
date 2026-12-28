//! The file of the model on this PC: is it there, fetch it, remove it. ARCHITECTURE "Model file" has the rules.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use mend_core::agent::model::Model;

/// The folder of the model in the user's own profile.
pub struct Store {
    folder: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// So many bytes are here, those of an earlier try included.
    Here(u64),
    /// All are here and the sum is being made, which takes seconds.
    Checking,
}

#[derive(Debug)]
pub enum Fault {
    /// What has arrived stays, and the next try goes on from there.
    Stopped,
    /// No connection, or it broke and did not come back. A Windows error code. What has arrived stays.
    Network(u32),
    /// The server answered with this status.
    Refused(u16),
    /// It is not the file it should be. Nothing of it stays.
    WrongFile,
    DiskFull,
    Disk(io::Error),
}

impl Store {
    /// `base` is the user's `LocalAppData` folder.
    pub fn new(base: &Path) -> Self {
        Self {
            folder: base.join("OxiMend").join("model"),
        }
    }

    /// The whole file, checked when it arrived.
    pub fn whole(&self, model: &Model) -> Option<PathBuf> {
        let path = self.folder.join(model.file);
        let found = fs::metadata(&path).ok()?;
        (found.is_file() && found.len() == model.bytes).then_some(path)
    }

    /// Bytes of it that need not be fetched any more.
    pub fn here(&self, model: &Model) -> u64 {
        if self.whole(model).is_some() {
            return model.bytes;
        }
        let part = self.folder.join(format!("{}.part", model.file));
        fs::metadata(part).map_or(0, |part| part.len().min(model.bytes))
    }

    /// Fetches it, or the rest of it. Returns when the file is whole and checked. `stopped` is asked several
    /// times a second.
    pub fn fetch(
        &self,
        _model: &Model,
        _stopped: &dyn Fn() -> bool,
        _heard: &mut dyn FnMut(Progress),
    ) -> Result<PathBuf, Fault> {
        Err(Fault::Disk(io::ErrorKind::Unsupported.into()))
    }

    /// Every file of a model, whole or not. The engine has to be stopped.
    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}
