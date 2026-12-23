//! The journal file on disk.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
};

use mend_core::journal::Store;

/// An open journal that nobody else can write to, and the file for records that cannot be read.
pub struct JournalFile {
    journal: File,
    damaged: File,
}

impl JournalFile {
    pub(crate) fn new(journal: File, damaged: File) -> Self {
        Self { journal, damaged }
    }
}

impl Store for JournalFile {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.journal.seek(SeekFrom::Start(0))?;
        self.journal.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn set_aside(&mut self, bytes: &[u8]) -> io::Result<()> {
        add(&mut self.damaged, bytes)
    }

    fn truncate(&mut self, length: usize) -> io::Result<()> {
        self.journal.set_len(length as u64)?;
        self.journal.sync_all()
    }

    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        add(&mut self.journal, line)
    }
}

fn add(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::End(0))?;
    file.write_all(bytes)?;
    file.sync_all()
}
