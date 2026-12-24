//! The protected folder: journal, backups and quarantine, writable by administrators only.

use std::{
    ffi::OsString,
    fs::{self, File, TryLockError},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};

use windows_sys::Win32::{
    Foundation::{ERROR_SHARING_VIOLATION, INVALID_HANDLE_VALUE, LocalFree},
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    Security::{
        ACCESS_ALLOWED_ACE, ACL,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, GetAce, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID,
        SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_DELETE,
        FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STREAM_INFO,
        FileDispositionInfoEx, FileRenameInfo, FileStreamInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_ALWAYS, OPEN_EXISTING,
        READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle,
    },
    System::{
        Com::CoTaskMemFree,
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    },
    UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath},
};

use super::{
    account::{Descriptor, past_access_lists},
    copy_text,
    host::Agreed,
    random, refused, size, wide,
};
use crate::change::JournalFile;

const NAME: &str = "OxiMend";
// S-1-5-32-544 is the Administrators group and SY is SYSTEM. Users get nothing, not even reading: who
// can open a file can also keep others from opening it, or lock a part of it.
const FOLDER: &str = "O:S-1-5-32-544D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;S-1-5-32-544)";
const FILE: &str = "O:S-1-5-32-544D:P(A;;FA;;;SY)(A;;FA;;;S-1-5-32-544)";

const NO_FOLLOW: FILE_FLAGS_AND_ATTRIBUTES =
    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
/// Rights to the content are what makes a missing `FILE_SHARE_DELETE` count.
const HOLD: u32 = FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const SHARE_ALL: FILE_SHARE_MODE = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

/// The machine's `ProgramData` folder. Not from the environment, which the user can set.
pub fn program_data() -> io::Result<PathBuf> {
    let mut path = ptr::null_mut();
    // SAFETY: a constant id, no token, and a live out pointer. The string is zero-terminated, copied
    // and then freed, as the function asks even after a failure.
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, ptr::null_mut(), &raw mut path);
        let found = if result < 0 {
            Err(io::Error::from_raw_os_error(result))
        } else {
            Ok(copy_text(path).into())
        };
        CoTaskMemFree(path.cast());
        found
    }
}

/// The open folder and the lock that makes this the only worker on the PC.
pub struct Folder {
    path: PathBuf,
    journal: File,
    /// Lines cut off the journal because nobody could read them.
    damaged: File,
    _lock: File,
    // Root, backups and quarantine. Open, they cannot be renamed or removed.
    _held: [OwnedHandle; 3],
}

impl Folder {
    /// Opens or creates the folder inside `base`. `None` means that another worker holds it; nothing
    /// was changed then. `ResourceBusy` means that another program keeps the place occupied.
    pub fn open(base: &Path) -> io::Result<Option<Self>> {
        // An administrator may have moved ProgramData behind a junction, so this one is followed.
        let base = open(
            base,
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_FLAG_BACKUP_SEMANTICS,
        )?;
        let path = final_path(&base)?.join(NAME);
        let root = trusted_root(&path)?;
        let all = FILE_GENERIC_READ | FILE_GENERIC_WRITE;
        let lock = child_file(&path.join("lock"), all, SHARE_ALL)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let backups = child_folder(&path.join("backups"))?;
        let quarantine = child_folder(&path.join("quarantine"))?;
        Ok(Some(Self {
            journal: child_file(&path.join("journal"), all, FILE_SHARE_READ)?,
            damaged: child_file(&path.join("damaged"), all, FILE_SHARE_READ)?,
            path,
            _lock: lock,
            _held: [root, backups, quarantine],
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// For copies of what a change is about to overwrite.
    pub fn backups(&self) -> PathBuf {
        self.path.join("backups")
    }

    /// The journal, which nobody else can write to while the folder is open.
    pub fn journal(&self) -> io::Result<JournalFile> {
        let (journal, damaged) = (self.journal.try_clone()?, self.damaged.try_clone()?);
        Ok(JournalFile::new(journal, damaged))
    }

    /// Takes a file away from its old owner: its bytes go to a new file in quarantine called `name`,
    /// then the original is deleted. After an error the original is still in its place. Only the bytes
    /// are kept, so record the old owner, permissions and times before this.
    ///
    /// A move would keep the file itself, and with it every open handle and mapping of the old owner.
    pub fn quarantine(
        &self,
        _agreed: &Agreed<'_>,
        mut target: Target,
        name: &str,
    ) -> io::Result<PathBuf> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let place = self.path.join("quarantine").join(name);
        let mut copy = private_file(&place)?;
        let done = io::copy(&mut target.0, &mut copy)
            .and_then(|_| copy.sync_all())
            .and_then(|()| delete(&target.0));
        drop(copy);
        if let Err(e) = done {
            // The first error is the one to report. A copy that stays behind harms nobody.
            let _ = fs::remove_file(&place);
            return Err(e);
        }
        Ok(place)
    }
}

/// A new file that only administrators can open, whoever runs this.
pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    let private = Descriptor::new(FILE)?;
    let attributes = private.attributes();
    let file = create_file(
        path,
        FILE_GENERIC_WRITE,
        0,
        &raw const attributes,
        CREATE_NEW,
        0,
    )?;
    Ok(file.into())
}

/// A file outside the folder, open to nobody else, that really is where its path says.
pub struct Target(File);

impl Target {
    /// `path` is a full path with a drive letter. A link anywhere in it is refused, and so is a file
    /// with more than its main content.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut expected = OsString::from(r"\\?\");
        expected.push(path);
        let expected = PathBuf::from(expected);
        let file = open(&expected, FILE_GENERIC_READ | DELETE, 0, NO_FOLLOW)?;
        let facts = facts(&file)?;
        if facts.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(refused("not a plain file"));
        }
        // The other names would keep the file alive where it is.
        if facts.nNumberOfLinks != 1 {
            return Err(refused("the file has a second name"));
        }
        if !same(&final_path(&file)?, &expected) {
            return Err(refused("the path leads somewhere else"));
        }
        if has_more_streams(&file)? {
            return Err(refused("the file has alternate data streams"));
        }
        Ok(Self(file.into()))
    }
}

/// Whether a file has streams besides its content. The copy would lose them.
fn has_more_streams(file: &OwnedHandle) -> io::Result<bool> {
    let mut buffer = [0u64; 512];
    // SAFETY: an open handle, and a buffer as long as the call is told, aligned for the struct.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            buffer.as_mut_ptr().cast(),
            4096,
        )
    };
    if ok == 0 {
        // Also when the names do not fit, which is a refusal like any other.
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call wrote at least the entry of the content, which comes first. Its name takes 14
    // bytes, and an offset of 0 marks the last entry.
    let first = unsafe { &*buffer.as_ptr().cast::<FILE_STREAM_INFO>() };
    Ok(first.NextEntryOffset != 0)
}

/// Deletes the open file itself. Its name goes when the handle closes, whoever else has it open. Fails
/// while a program has the content mapped into memory.
fn delete(file: &File) -> io::Result<()> {
    let how = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: an open handle and a live struct of the given size.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&raw const how).cast(),
            size::<FILE_DISPOSITION_INFO_EX>(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Opens or creates a folder inside the root.
fn child_folder(path: &Path) -> io::Result<OwnedHandle> {
    create_folder(path)?;
    let folder = open(path, HOLD, FILE_SHARE_READ | FILE_SHARE_WRITE, NO_FOLLOW)?;
    checked(folder, path, FILE_ATTRIBUTE_DIRECTORY)
}

/// Opens or creates a file inside the root.
fn child_file(path: &Path, access: u32, share: FILE_SHARE_MODE) -> io::Result<File> {
    let private = Descriptor::new(FILE)?;
    let file = create_file(
        path,
        access,
        share,
        &private.attributes(),
        OPEN_ALWAYS,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    Ok(checked(file, path, 0)?.into())
}

/// Only an administrator can have put something wrong inside the root. It is refused, not moved aside
/// like the root: it may hold the only record of what to undo.
fn checked(child: OwnedHandle, path: &Path, kind: u32) -> io::Result<OwnedHandle> {
    if is_trusted(&child, path, kind)? {
        return Ok(child);
    }
    let name = path.file_name().unwrap_or_default().display();
    Err(refused(&format!(
        "{name} in the protected folder is a link or open to other accounts"
    )))
}

/// Opens the folder if administrators alone control it. Anything else under its name is moved aside,
/// never repaired: whoever made it may still hold it open.
fn trusted_root(path: &Path) -> io::Result<OwnedHandle> {
    for _ in 0..10 {
        match open(path, HOLD, FILE_SHARE_READ | FILE_SHARE_WRITE, NO_FOLLOW) {
            Ok(root) => {
                if is_trusted(&root, path, FILE_ATTRIBUTE_DIRECTORY)? {
                    return Ok(root);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                create_folder(path)?;
                continue;
            }
            // Ours would let us in.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied || in_use(&e) => {}
            Err(e) => return Err(e),
        }
        set_aside(path)?;
    }
    Err(held())
}

fn held() -> io::Error {
    let why = "another program holds the place of the protected folder";
    io::Error::new(io::ErrorKind::ResourceBusy, why)
}

fn in_use(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed())
}

fn create_folder(path: &Path) -> io::Result<()> {
    let descriptor = Descriptor::new(FOLDER)?;
    // SAFETY: the path is zero-terminated; the attributes and their descriptor outlive the call.
    let ok = unsafe { CreateDirectoryW(wide(path).as_ptr(), &descriptor.attributes()) };
    if ok == 0 {
        let error = io::Error::last_os_error();
        // The caller looks at what is there.
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    Ok(())
}

fn set_aside(path: &Path) -> io::Result<()> {
    const MOVE: u32 = DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let take = || open(path, MOVE, SHARE_ALL, NO_FOLLOW);
    let found = match take() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => past_access_lists(take),
        other => other,
    };
    let found = match found {
        Ok(found) => found,
        // Gone, or held by whoever made it or by a worker that has just replaced it. Look again.
        Err(e) if e.kind() == io::ErrorKind::NotFound || in_use(&e) => return Ok(()),
        Err(e) => return Err(e),
    };
    // Another worker may have put a good one here since the first look.
    if is_trusted(&found, path, FILE_ATTRIBUTE_DIRECTORY)? {
        return Ok(());
    }
    let aside = format!("{NAME}.untrusted-{:032x}", random()?);
    rename(&found, &path.with_file_name(aside)).map_err(|e| {
        // The handle has every right it needs, so this is about a file open inside the folder.
        if e.kind() == io::ErrorKind::PermissionDenied || in_use(&e) {
            held()
        } else {
            e
        }
    })
}

/// A real folder (`FILE_ATTRIBUTE_DIRECTORY`) or a real file with one name (0), in its real place, owned
/// by administrators or SYSTEM, that nobody else can change.
fn is_trusted(object: &OwnedHandle, path: &Path, kind: u32) -> io::Result<bool> {
    let facts = facts(object)?;
    let found = facts.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
    if found != kind
        || (kind == 0 && facts.nNumberOfLinks != 1)
        || !same(&final_path(object)?, path)
    {
        return Ok(false);
    }
    let (mut owner, mut list, mut descriptor) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    // SAFETY: an open handle and live out pointers. Owner and list point into the descriptor, which is
    // freed after the last use of both.
    unsafe {
        let status = GetSecurityInfo(
            object.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            ptr::null_mut(),
            &raw mut list,
            ptr::null_mut(),
            &raw mut descriptor,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status.cast_signed()));
        }
        let trusted = is_administrator(owner) && only_administrators_write(list);
        LocalFree(descriptor);
        Ok(trusted)
    }
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn is_administrator(sid: PSID) -> bool {
    // SAFETY: a valid SID, as the caller promises.
    unsafe {
        IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
    }
}

/// # Safety
/// `list` must be null or point to a valid access list.
unsafe fn only_administrators_write(list: *const ACL) -> bool {
    if list.is_null() {
        return false;
    }
    // SAFETY: every index below AceCount is a valid entry. An entry that allows access has the layout
    // of ACCESS_ALLOWED_ACE, with its SID starting at SidStart.
    unsafe {
        (0..u32::from((*list).AceCount)).all(|index| {
            let mut entry = ptr::null_mut();
            if GetAce(list, index, &raw mut entry) == 0 {
                return false;
            }
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            match u32::from((*entry).Header.AceType) {
                ACCESS_DENIED_ACE_TYPE => true,
                ACCESS_ALLOWED_ACE_TYPE => {
                    (*entry).Mask & !(FILE_GENERIC_READ | FILE_GENERIC_EXECUTE) == 0
                        || is_administrator((&raw mut (*entry).SidStart).cast())
                }
                _ => false,
            }
        })
    }
}

fn open(
    path: &Path,
    access: u32,
    share: FILE_SHARE_MODE,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> io::Result<OwnedHandle> {
    create_file(path, access, share, ptr::null(), OPEN_EXISTING, flags)
}

fn create_file(
    path: &Path,
    access: u32,
    share: FILE_SHARE_MODE,
    attributes: *const SECURITY_ATTRIBUTES,
    disposition: u32,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> io::Result<OwnedHandle> {
    if path.as_os_str().encode_wide().any(|unit| unit == 0) {
        // Windows would open what the path names up to there.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: the path is zero-terminated; every caller passes null or attributes that are still alive.
    let handle = unsafe {
        CreateFileW(
            wide(path).as_ptr(),
            access,
            share,
            attributes,
            disposition,
            flags,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a valid handle that was just made for us.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn facts(file: &OwnedHandle) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut facts = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and a live out pointer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut facts) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(facts)
}

/// Where an open file really is, every link resolved. The path starts with `\\?\`.
fn final_path(file: &OwnedHandle) -> io::Result<PathBuf> {
    // The longest path Windows has.
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: the buffer is as long as the call is told and outlives it.
    let length = unsafe {
        GetFinalPathNameByHandleW(file.as_raw_handle(), buffer.as_mut_ptr(), 32_768, 0) as usize
    };
    match buffer.get(..length) {
        Some(path) if length > 0 => Ok(OsString::from_wide(path).into()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn same(a: &Path, b: &Path) -> bool {
    let (a, b) = (wide(a), wide(b));
    // SAFETY: both strings are zero-terminated, which is what a length of -1 stands for.
    unsafe { CompareStringOrdinal(a.as_ptr(), -1, b.as_ptr(), -1, 1) == CSTR_EQUAL }
}

/// Renames the open file itself, whatever its path has come to mean since.
fn rename(file: &OwnedHandle, to: &Path) -> io::Result<()> {
    let name: Vec<u16> = to.as_os_str().encode_wide().collect();
    let length = u32::try_from(name.len() * 2).map_err(io::Error::other)?;
    let size = size::<FILE_RENAME_INFO>() + length;
    let mut buffer = vec![0u64; size.div_ceil(8) as usize];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the buffer is aligned and holds the struct plus the name, which starts inside the struct;
    // zeroes mean "do not replace" and "no root directory".
    let ok = unsafe {
        (*info).FileNameLength = length;
        ptr::copy_nonoverlapping(
            name.as_ptr(),
            (&raw mut (*info).FileName).cast(),
            name.len(),
        );
        SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, info.cast(), size)
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
