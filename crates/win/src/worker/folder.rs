//! The protected folder: journal, backups and quarantine, writable by administrators only.

use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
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
        DACL_SECURITY_INFORMATION, GetAce, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, SetKernelObjectSecurity,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, DELETE, FILE_APPEND_DATA,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_EXECUTE,
        FILE_GENERIC_READ, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileRenameInfo,
        GetFileInformationByHandle, GetFinalPathNameByHandleW, OPEN_ALWAYS, OPEN_EXISTING,
        READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle, WRITE_DAC, WRITE_OWNER,
    },
    System::{
        Com::CoTaskMemFree,
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    },
    UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath},
};

use super::{
    account::{Descriptor, past_access_lists},
    copy_text, random, refused, size, wide,
};

const NAME: &str = "OxiMend";
// S-1-5-32-544 is the Administrators group, SY is SYSTEM, BU is all users.
const FOLDER: &str = "O:S-1-5-32-544D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;S-1-5-32-544)";
const PRIVATE_FILE: &str = "O:S-1-5-32-544D:P(A;;FA;;;SY)(A;;FA;;;S-1-5-32-544)";
const JOURNAL: &str = "O:S-1-5-32-544D:P(A;;FA;;;SY)(A;;FA;;;S-1-5-32-544)(A;;FR;;;BU)";

const NO_FOLLOW: FILE_FLAGS_AND_ATTRIBUTES =
    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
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
    // Keeps the folder from being renamed or removed.
    _root: OwnedHandle,
    _lock: File,
}

impl Folder {
    /// Opens or creates the folder inside `base`. `None` means that another worker holds it; nothing
    /// was changed then.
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
        // Not the journal itself: users may read it, and whoever can read a file can also lock it.
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        for name in ["backups", "quarantine"] {
            match fs::create_dir(path.join(name)) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => {}
            }
        }
        Ok(Some(Self {
            journal: open_journal(&path.join("journal"))?,
            path,
            _root: root,
            _lock: lock,
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Open for reading and appending; nobody else can write to it.
    pub fn journal(&self) -> &File {
        &self.journal
    }

    /// Moves a file into quarantine under `name`, out of its old owner's reach. Works within one
    /// volume. Read whatever an undo needs, such as the old permissions, before this.
    pub fn quarantine(&self, target: &Target, name: &str) -> io::Result<PathBuf> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let place = self.path.join("quarantine").join(name);
        let private = Descriptor::new(PRIVATE_FILE)?;
        rename(&target.file, &place)?;
        // A move keeps the old permissions. The target is open to nobody else, so there is no moment
        // at which the old owner could reach the file here.
        // SAFETY: the handle has the rights to change owner and access list; the descriptor is alive.
        let ok = unsafe {
            SetKernelObjectSecurity(
                target.file.as_raw_handle(),
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                private.as_ptr(),
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            rename(&target.file, &target.path)?;
            return Err(error);
        }
        Ok(place)
    }
}

/// A file outside the folder, open to nobody else, that really is where its path says.
pub struct Target {
    file: OwnedHandle,
    path: PathBuf,
}

impl Target {
    /// `path` is a full path with a drive letter. A link anywhere in it is refused.
    pub fn open(path: &Path) -> io::Result<Self> {
        let rights = DELETE | READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES;
        let mut expected = OsString::from(r"\\?\");
        expected.push(path);
        let expected = PathBuf::from(expected);
        let file = open(&expected, rights | SYNCHRONIZE, 0, NO_FOLLOW)?;
        let facts = facts(&file)?;
        if facts.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(refused("not a plain file"));
        }
        // The other names would keep working, and their permissions would change too.
        if facts.nNumberOfLinks != 1 {
            return Err(refused("the file has a second name"));
        }
        if !same(&final_path(&file)?, &expected) {
            return Err(refused("the path leads somewhere else"));
        }
        Ok(Self {
            file,
            path: expected,
        })
    }
}

/// Opens the folder if administrators alone control it. Anything else under its name is moved aside,
/// never repaired: whoever made it may still hold it open.
fn trusted_root(path: &Path) -> io::Result<OwnedHandle> {
    // Rights to the content are what makes the missing FILE_SHARE_DELETE count.
    const HOLD: u32 = FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    for _ in 0..10 {
        match open(path, HOLD, FILE_SHARE_READ | FILE_SHARE_WRITE, NO_FOLLOW) {
            Ok(root) => {
                if is_trusted(&root, path)? {
                    return Ok(root);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                create_root(path)?;
                continue;
            }
            // Ours would let us in.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied || in_use(&e) => {}
            Err(e) => return Err(e),
        }
        set_aside(path)?;
    }
    Err(refused(
        "another program holds the place of the protected folder",
    ))
}

fn in_use(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.cast_signed())
}

fn create_root(path: &Path) -> io::Result<()> {
    let descriptor = Descriptor::new(FOLDER)?;
    // SAFETY: the path is zero-terminated; the attributes and their descriptor outlive the call.
    let ok = unsafe { CreateDirectoryW(wide(path).as_ptr(), &descriptor.attributes()) };
    if ok == 0 {
        let error = io::Error::last_os_error();
        // Somebody was faster. The caller looks again.
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    Ok(())
}

fn set_aside(path: &Path) -> io::Result<()> {
    const MOVE: u32 = DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let found = match open(path, MOVE | READ_CONTROL, SHARE_ALL, NO_FOLLOW) {
        // Another worker may have put a good one here since the first look.
        Ok(found) if is_trusted(&found, path)? => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            past_access_lists(|| open(path, MOVE, SHARE_ALL, NO_FOLLOW))?
        }
        // Gone, or held by whoever made it or by a worker that has just replaced it. Look again.
        Err(e) if e.kind() == io::ErrorKind::NotFound || in_use(&e) => return Ok(()),
        other => other?,
    };
    let aside = format!("{NAME}.untrusted-{:032x}", random()?);
    rename(&found, &path.with_file_name(aside))
}

/// A real folder in its real place, owned by administrators or SYSTEM, that nobody else can change.
fn is_trusted(folder: &OwnedHandle, path: &Path) -> io::Result<bool> {
    let kind =
        facts(folder)?.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
    if kind != FILE_ATTRIBUTE_DIRECTORY || !same(&final_path(folder)?, path) {
        return Ok(false);
    }
    let (mut owner, mut list, mut descriptor) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    // SAFETY: an open handle and live out pointers. Owner and list point into the descriptor, which is
    // freed after the last use of both.
    unsafe {
        let status = GetSecurityInfo(
            folder.as_raw_handle(),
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

fn open_journal(path: &Path) -> io::Result<File> {
    let descriptor = Descriptor::new(JOURNAL)?;
    let journal = create_file(
        path,
        FILE_GENERIC_READ | FILE_APPEND_DATA,
        FILE_SHARE_READ,
        &descriptor.attributes(),
        OPEN_ALWAYS,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    Ok(journal.into())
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
    // SAFETY: the path is zero-terminated; both callers pass null or attributes that are still alive.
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
