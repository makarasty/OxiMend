//! Lines of the hosts file.
//!
//! The file is written in place through one handle that keeps other writers out from the comparison to
//! the end of the write. A new file under the old name would survive a power cut in the middle, but it
//! could replace what somebody else saved a moment ago, and it would have to copy owner, permissions
//! and streams.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use mend_core::{
    catalogue,
    contract::{Bytes, Fault, Target, Value},
};
use windows_sys::Win32::{
    Foundation::ERROR_SHARING_VIOLATION,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    System::Registry::HKEY_LOCAL_MACHINE,
};

use super::{io_fault, reg, system_folder, windows_folder};
use crate::worker::host::Agreed;

/// A block list has a few megabytes.
const LARGEST: u64 = 16 << 20;
const UTF8_MARK: &[u8] = b"\xef\xbb\xbf";

pub fn read(line: u32) -> Result<Value, Fault> {
    let text = load(&mut open(false)?)?;
    Ok(value(&text, span(&text, line)))
}

/// Every line that a repair can switch off.
pub fn list() -> Result<Vec<(Target, Value)>, Fault> {
    let text = load(&mut open(false)?)?;
    let entries = catalogue::ENTRIES
        .iter()
        .filter(|entry| entry.target == catalogue::TargetRule::HostsLine);
    let mut list = Vec::new();
    for entry in entries {
        for (line, span) in (0..).zip(lines(&text)) {
            let present = value(&text, Some(span));
            if entry.new_value(&present).is_ok() {
                list.push((Target::HostsLine { line }, present));
            }
        }
    }
    Ok(list)
}

pub fn replace(_: &Agreed<'_>, line: u32, expected: &Value, new: &[u8]) -> Result<bool, Fault> {
    let mut file = open(true)?;
    let text = load(&mut file)?;
    let Some(span) = span(&text, line) else {
        return Ok(false);
    };
    if value(&text, Some(span.clone())) != *expected {
        return Ok(false);
    }
    let tail = [new, &text[span.end..]].concat();
    if let Err(error) = write(&mut file, span.start, &tail) {
        // Nobody else can write here meanwhile, so the old text still belongs in its place.
        let _ = write(&mut file, span.start, &text[span.start..]);
        return Err(io_fault(&error));
    }
    Ok(true)
}

/// Writes everything from `start` on and ends the file there.
fn write(file: &mut File, start: usize, tail: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(start as u64))?;
    file.write_all(tail)?;
    file.set_len((start + tail.len()) as u64)?;
    file.sync_all()
}

/// The file where Windows has it by default. The registry can name another folder, and malware does
/// so; an administrator must not write to a place that somebody else may control.
fn path() -> Result<PathBuf, Fault> {
    const PARAMETERS: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters";
    let usual = system_folder()?.join(r"drivers\etc");
    if let Some((_, data)) = reg::read(HKEY_LOCAL_MACHINE, PARAMETERS, "DataBasePath")? {
        let set = reg::text(&data).to_lowercase();
        let windows = windows_folder()?.to_string_lossy().to_lowercase();
        let set = set.replace("%systemroot%", &windows);
        if set.trim_end_matches('\\') != usual.to_string_lossy().to_lowercase() {
            return Err(Fault::Unsupported);
        }
    }
    Ok(usual.join("hosts"))
}

fn open(write: bool) -> Result<File, Fault> {
    const PATIENCE: Duration = Duration::from_secs(2);
    let path = path()?;
    let share = if write {
        FILE_SHARE_READ
    } else {
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    };
    let started = Instant::now();
    let file = loop {
        let opened = OpenOptions::new()
            .read(true)
            .write(write)
            .share_mode(share)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path);
        match opened {
            // An editor or a virus scanner is at it.
            Err(e)
                if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed())
                    && started.elapsed() < PATIENCE =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            other => break other.map_err(|e| io_fault(&e))?,
        }
    };
    let facts = file.metadata().map_err(|e| io_fault(&e))?;
    if facts.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || facts.len() > LARGEST {
        return Err(Fault::Unsupported);
    }
    Ok(file)
}

fn load(file: &mut File) -> Result<Vec<u8>, Fault> {
    let mut text = Vec::new();
    file.read_to_end(&mut text).map_err(|e| io_fault(&e))?;
    // Windows does not read a hosts file in UTF-16, and a `#` of one byte would break it for editors.
    if text.starts_with(b"\xff\xfe") || text.starts_with(b"\xfe\xff") {
        return Err(Fault::Unsupported);
    }
    Ok(text)
}

/// Where each line is, without its line end. A byte order mark is not a part of the first line.
fn lines(text: &[u8]) -> impl Iterator<Item = Range<usize>> {
    let mut next = if text.starts_with(UTF8_MARK) { 3 } else { 0 };
    text[next..]
        .split_inclusive(|&b| b == b'\n')
        .map(move |line| {
            let start = next;
            next += line.len();
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            start..start + line.len()
        })
}

fn span(text: &[u8], line: u32) -> Option<Range<usize>> {
    lines(text).nth(line as usize)
}

fn value(text: &[u8], span: Option<Range<usize>>) -> Value {
    span.map_or(Value::Absent, |span| {
        Value::Line(Bytes(text[span].to_vec()))
    })
}
