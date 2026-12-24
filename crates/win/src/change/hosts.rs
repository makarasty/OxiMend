//! Lines of the hosts file.
//!
//! The file is written in place through one handle that keeps other writers out from the comparison to
//! the end of the write. A new file under the old name would survive a power cut in the middle, but it
//! could replace what somebody else saved a moment ago, and it would have to copy owner, permissions
//! and streams. So the old file is copied aside first, and the copy goes only when the journal says how
//! the write ended. While it is there, a file that differs from it in more than our line is a cut write
//! of the change that the copy names.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use mend_core::{
    catalogue,
    contract::{Bytes, Fault, Target, Value},
    hosts::lines,
    journal::ChangeId,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_CORRUPT, ERROR_SHARING_VIOLATION},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
};

use super::{fault, io_fault, system_folder};
use crate::{
    probe::network::hosts_path,
    worker::{folder::private_file, host::Agreed, random},
};

/// A block list has a few megabytes.
const LARGEST: u64 = 16 << 20;
/// What a repair adds: `# `.
pub const MARK: u64 = 2;
/// A write was cut and the file holds a part of it. See `cut`.
pub const DAMAGED: Fault = Fault::Os(ERROR_FILE_CORRUPT);

pub fn read(line: u32, files: &Path) -> Result<Value, Fault> {
    let text = whole(files)?;
    Ok(value(&text, span(&text, line)))
}

/// Every line that a repair can switch off.
pub fn list(files: &Path) -> Result<Vec<(Target, Value)>, Fault> {
    let text = whole(files)?;
    let mut list = Vec::new();
    for entry in entries() {
        for (line, span) in (0..).zip(lines(&text)) {
            let present = value(&text, Some(span));
            if entry.new_value(&present).is_ok() {
                list.push((Target::HostsLine { line }, present));
            }
        }
    }
    Ok(list)
}

fn entries() -> impl Iterator<Item = &'static catalogue::Entry> {
    catalogue::ENTRIES
        .iter()
        .filter(|entry| entry.target == catalogue::TargetRule::HostsLine)
}

/// `false` for a read-only file. Without room for `more` bytes it is an error.
pub fn is_writable(more: u64) -> Result<bool, Fault> {
    let file = match open(true) {
        Err(Fault::AccessDenied) => return Ok(false),
        other => other?,
    };
    let size = file.metadata().map_err(|e| io_fault(&e))?.len();
    if size + more > LARGEST {
        return Err(Fault::Unsupported);
    }
    Ok(true)
}

/// `files` is the folder for the copy, and `change` its owner.
pub fn replace(
    _: &Agreed<'_>,
    line: u32,
    expected: &Value,
    new: &[u8],
    files: &Path,
    change: ChangeId,
) -> Result<bool, Fault> {
    let mut file = open(true)?;
    let text = load(&mut file)?;
    // A copy of an earlier change may be replaced: the file is whole, so that one has done its work.
    if owner_of_cut(&text, files)?.is_some() {
        return Err(DAMAGED);
    }
    let Some(span) = span(&text, line) else {
        return Ok(false);
    };
    if value(&text, Some(span.clone())) != *expected {
        return Ok(false);
    }
    let tail = [new, &text[span.end..]].concat();
    if (span.start + tail.len()) as u64 > LARGEST {
        // Nobody could read it back for the undo.
        return Err(Fault::Unsupported);
    }
    if !crate::mutant("r2-copy") {
        save(files, &text, change).map_err(|e| io_fault(&e))?;
    }
    if let Err(error) = write(&mut file, span.start, &tail) {
        // Nobody else can write here meanwhile, so the old text still belongs in its place.
        if write(&mut file, span.start, &text[span.start..]).is_ok() {
            let _ = forget(files);
        }
        return Err(io_fault(&error));
    }
    Ok(true)
}

fn copy_in(files: &Path) -> PathBuf {
    files.join("hosts")
}

/// Behind the old text, in the same file, so that a copy never has the wrong owner. A comment, because
/// the user may put a kept copy back by hand.
const OWNER: &str = "\n# OxiMend copied this file before change ";

/// The copy and its owner. One without a name belongs to no change of the journal.
fn copy(files: &Path) -> Result<Option<(ChangeId, Vec<u8>)>, Fault> {
    let mut text = match fs::read(copy_in(files)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other.map_err(|e| io_fault(&e))?,
    };
    let end = text.iter().rposition(|&b| b == b'\n').unwrap_or(text.len());
    let owner = str::from_utf8(&text[end..])
        .ok()
        .and_then(|last| last.strip_prefix(OWNER)?.parse().ok());
    if owner.is_some() {
        text.truncate(end);
    }
    Ok(Some((ChangeId(owner.unwrap_or(u64::MAX)), text)))
}

pub fn owner(files: &Path) -> Option<ChangeId> {
    copy(files).ok().flatten().map(|(owner, _)| owner)
}

/// Keeps the whole old file. Returns once the copy is on the disk under its name: a name without all of
/// its content would be taken for the old file.
fn save(files: &Path, text: &[u8], owner: ChangeId) -> io::Result<()> {
    let (part, copy) = (files.join("hosts.part"), copy_in(files));
    gone(fs::remove_file(&part))?;
    let mut file = private_file(&part)?;
    file.write_all(text)?;
    write!(file, "{OWNER}{}", owner.0)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&part, &copy)?;
    OpenOptions::new().write(true).open(copy)?.sync_all()
}

/// Removes the copy of a file that is whole.
pub fn forget(files: &Path) -> io::Result<()> {
    gone(fs::remove_file(copy_in(files)))
}

/// Keeps the copy for the user under a name that no later write takes.
pub fn set_aside(files: &Path) -> io::Result<()> {
    let name = format!("hosts-{:032x}", random()?);
    gone(fs::rename(copy_in(files), files.join(name)))
}

fn gone(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// A write that was cut.
pub struct Cut {
    pub change: ChangeId,
    /// What the file holds.
    text: Vec<u8>,
}

pub fn cut(files: &Path) -> Result<Option<Cut>, Fault> {
    let text = load(&mut open(false)?)?;
    let owner = owner_of_cut(&text, files)?;
    Ok(owner.map(|change| Cut { change, text }))
}

/// Puts the whole old file back. `false` when the file or the copy is another one by now.
pub fn put_back(_: &Agreed<'_>, cut: &Cut, files: &Path) -> Result<bool, Fault> {
    let (owner, old) = copy(files)?.ok_or(Fault::Gone)?;
    let mut file = open(true)?;
    if owner != cut.change || load(&mut file)? != cut.text {
        return Ok(false);
    }
    write(&mut file, 0, &old).map_err(|e| io_fault(&e))?;
    Ok(true)
}

fn whole(files: &Path) -> Result<Vec<u8>, Fault> {
    let text = load(&mut open(false)?)?;
    if owner_of_cut(&text, files)?.is_some() {
        return Err(DAMAGED);
    }
    Ok(text)
}

/// `None` when the text is whole.
fn owner_of_cut(text: &[u8], files: &Path) -> Result<Option<ChangeId>, Fault> {
    let copy = copy(files)?;
    Ok(copy.and_then(|(owner, old)| (!is_one_change(&old, text)).then_some(owner)))
}

/// Whether `new` is `old`, or `old` after one repair of one line or its undo.
fn is_one_change(old: &[u8], new: &[u8]) -> bool {
    let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if same == old.len() && same == new.len() {
        return true;
    }
    let Some(span) = lines(old).find(|span| span.end >= same) else {
        return false;
    };
    let rest = &old[span.end..];
    let Some(line) = new.get(span.start..).and_then(|new| new.strip_suffix(rest)) else {
        return false;
    };
    let (old, new) = (
        Value::Line(Bytes(old[span].to_vec())),
        Value::Line(Bytes(line.to_vec())),
    );
    entries().any(|entry| {
        entry.new_value(&old).as_ref() == Ok(&new) || entry.new_value(&new).as_ref() == Ok(&old)
    })
}

/// Writes everything from `start` on and ends the file there.
fn write(file: &mut File, start: usize, tail: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(start as u64))?;
    #[cfg(test)]
    tests::stop_in_the_middle(file, tail)?;
    file.write_all(tail)?;
    file.set_len((start + tail.len()) as u64)?;
    file.sync_all()
}

/// The file where Windows has it by default. The registry can name another folder, and malware does
/// so; an administrator must not write to a place that somebody else may control.
fn path() -> Result<PathBuf, Fault> {
    let usual = system_folder()?.join(r"drivers\etc\hosts");
    let used = hosts_path().map_err(fault)?;
    let plain = |path: &Path| path.to_string_lossy().to_lowercase();
    if plain(&used) != plain(&usual) {
        return Err(Fault::Unsupported);
    }
    Ok(usual)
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

fn span(text: &[u8], line: u32) -> Option<Range<usize>> {
    lines(text).nth(line as usize)
}

fn value(text: &[u8], span: Option<Range<usize>>) -> Value {
    span.map_or(Value::Absent, |span| {
        Value::Line(Bytes(text[span].to_vec()))
    })
}

#[cfg(test)]
pub mod tests {
    use std::{
        fs::File,
        io::{self, Write},
        path::PathBuf,
        sync::OnceLock,
        thread,
        time::Duration,
    };

    use super::is_one_change;

    /// When set, a write stops half-way, makes this file and waits to be killed.
    pub static STOP: OnceLock<PathBuf> = OnceLock::new();

    pub fn stop_in_the_middle(file: &mut File, tail: &[u8]) -> io::Result<()> {
        let Some(signal) = STOP.get() else {
            return Ok(());
        };
        file.write_all(&tail[..tail.len() / 2])?;
        file.sync_all()?;
        File::create(signal)?;
        loop {
            thread::sleep(Duration::from_secs(1));
        }
    }

    #[test]
    fn only_our_own_change_of_one_line_is_no_damage() {
        let old = b"a.b 1\r\nc 2\n\nd 3";
        for (new, one) in [
            (&old[..], true),
            (b"# a.b 1\r\nc 2\n\nd 3", true),
            (b"a.b 1\r\n# c 2\n\nd 3", true),
            (b"a.b 1\r\nc 2\n\n# d 3", true),
            // Cut: the tail has moved over a part of itself, or is not there at all.
            (b"# a.b 1\r\nc 2\n\nd", false),
            (b"# a.b 12\n\nd 3", false),
            (b"a.b 1\r\n", false),
            (b"a.b 1\r\n#c 2\n\nd 3", false),
            (b"", false),
            // Somebody's work, not ours.
            (b"a.b 1\r\nc 9\n\nd 3", false),
            (b"# a.b 1\r\n# c 2\n\nd 3", false),
            (b"a.b 1\r\nc 2\n\nd 3\ne 4", false),
        ] {
            assert_eq!(is_one_change(old, new), one, "{}", new.escape_ascii());
            assert_eq!(is_one_change(new, old), one, "{}", new.escape_ascii());
        }
        assert!(is_one_change(b"", b""));
    }
}
