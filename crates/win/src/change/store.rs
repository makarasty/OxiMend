//! The journal file on disk.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
};

use mend_core::journal::Store;

/// An open journal that nobody else can write to.
pub struct JournalFile(File);

impl JournalFile {
    pub(crate) fn new(file: File) -> Self {
        Self(file)
    }
}

impl Store for JournalFile {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.0.seek(SeekFrom::Start(0))?;
        self.0.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn truncate(&mut self, length: usize) -> io::Result<()> {
        self.0.set_len(length as u64)?;
        self.0.sync_all()
    }

    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        self.0.seek(SeekFrom::End(0))?;
        self.0.write_all(line)?;
        self.0.sync_all()
    }
}
