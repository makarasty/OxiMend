//! The file of the model on this PC: is it there, fetch it, remove it. ARCHITECTURE "Model file" has the rules.
//!
//! - One thread: it takes a block from `WinHTTP`, writes it to `<file>.part` and adds it to the sum. `WinHTTP`
//!   works on its own threads, so this one waits in short steps and can look at `stopped` in between.
//! - The `.part` is the only record of how far a download got. A new try reads it into the sum first and asks
//!   the server for the rest, always at the first address: the signed one behind it expires.
//! - The `.part` is held open from the first byte to the rename, and nobody else can open it for writing. That
//!   is the lock between two copies of the app.
//! - The final name appears only by a rename, after the length and the sum were right and the bytes are on disk.

use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, Write as _},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::{Duration, Instant},
};

use mend_core::agent::model::Model;
use windows_sys::Win32::{
    Networking::WinHttp::{
        ERROR_WINHTTP_CONNECTION_ERROR, ERROR_WINHTTP_REDIRECT_FAILED,
        ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_TIMEOUT, ERROR_WINHTTP_UNRECOGNIZED_SCHEME,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        WINHTTP_DISABLE_COOKIES, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_CONTENT_RANGE,
    },
    Security::Cryptography::{
        BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash,
        BCryptFinishHash, BCryptHashData,
    },
    Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ},
};

use crate::winhttp::{Address, BLOCK, Request, Session, Step};

/// How often `stopped` is asked while nothing comes, and how often progress is told.
const LOOK: Duration = Duration::from_millis(100);
/// So much more than at the last count, and a connection counts as working again.
const WORTH: u64 = 1 << 20;

/// A certificate or a redirect that Windows refuses now is refused in a minute, too.
const FOR_GOOD: [u32; 2] = [ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_REDIRECT_FAILED];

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

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Disk(error),
        }
    }
}

/// How long a connection is waited for. The tests have less of it.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Patience<'a> {
    /// Without a byte for so long, the connection counts as broken.
    pub silence: Duration,
    /// Before each new try. When they are used up and nothing more has come, it is over.
    pub pauses: &'a [Duration],
}

const PATIENCE: Patience<'_> = Patience {
    silence: Duration::from_secs(30),
    pauses: &[
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(5),
        Duration::from_secs(10),
        Duration::from_secs(20),
    ],
};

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
        fs::metadata(self.part(model)).map_or(0, |part| part.len().min(model.bytes))
    }

    fn part(&self, model: &Model) -> PathBuf {
        self.folder.join(format!("{}.part", model.file))
    }

    /// Fetches it, or the rest of it. Returns when the file is whole and checked. `stopped` is asked several
    /// times a second. While another copy of the app fetches it, the fault is `Disk` with a sharing violation.
    pub fn fetch(
        &self,
        model: &Model,
        stopped: &dyn Fn() -> bool,
        heard: &mut dyn FnMut(Progress),
    ) -> Result<PathBuf, Fault> {
        if !model.url.starts_with("https://") {
            return Err(Fault::Network(ERROR_WINHTTP_UNRECOGNIZED_SCHEME));
        }
        self.fetch_from(model.url, PATIENCE, model, stopped, heard)
    }

    /// The same for the tests, whose server speaks plain http. The app calls `fetch`.
    #[doc(hidden)]
    pub fn fetch_from(
        &self,
        url: &str,
        patience: Patience<'_>,
        model: &Model,
        stopped: &dyn Fn() -> bool,
        heard: &mut dyn FnMut(Progress),
    ) -> Result<PathBuf, Fault> {
        if let Some(path) = self.whole(model) {
            return Ok(path);
        }
        fs::create_dir_all(&self.folder)?;
        let part = self.part(model);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            // Nobody else may write. Renaming and deleting it stay possible while it is held.
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(&part)?;
        let mut fetch = Fetch {
            file,
            sum: Sum::new()?,
            here: 0,
            told: None,
            model,
            stopped,
            heard,
        };
        let result = fetch.fill(url, patience).and_then(|()| {
            fetch.file.sync_all()?;
            let path = self.folder.join(model.file);
            fs::rename(&part, &path)?;
            Ok(path)
        });
        if matches!(result, Err(Fault::WrongFile)) {
            // Emptied first: then nothing of it stays, even if it cannot be deleted.
            fetch.file.set_len(0)?;
            fs::remove_file(&part)?;
        }
        result
    }

    /// Every file of a model, whole or not. The engine has to be stopped.
    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

struct Fetch<'a> {
    file: File,
    /// Of the first `here` bytes of the file, and the file is written from there.
    sum: Sum,
    here: u64,
    told: Option<Instant>,
    model: &'a Model,
    stopped: &'a dyn Fn() -> bool,
    heard: &'a mut dyn FnMut(Progress),
}

impl Fetch<'_> {
    /// Until all bytes are here and the sum is right.
    fn fill(&mut self, url: &str, patience: Patience<'_>) -> Result<(), Fault> {
        self.take_up()?;
        let (mut best, mut pauses) = (self.here, patience.pauses.iter());
        while self.here < self.model.bytes {
            let code = match self.ask(url, patience.silence) {
                Ok(()) => break,
                Err(Fault::Network(code)) if !FOR_GOOD.contains(&code) => code,
                Err(fault) => return Err(fault),
            };
            // Measured from the furthest point, so a server that starts again each time is given up.
            if self.here >= best + WORTH {
                (best, pauses) = (self.here, patience.pauses.iter());
            }
            let pause = pauses.next().ok_or(Fault::Network(code))?;
            let since = Instant::now();
            while since.elapsed() < *pause {
                self.look()?;
                thread::sleep(LOOK.min(*pause));
            }
        }
        (self.heard)(Progress::Checking);
        if self.sum.finish()? == self.model.sha256 {
            Ok(())
        } else {
            Err(Fault::WrongFile)
        }
    }

    /// Reads what an earlier try left.
    fn take_up(&mut self) -> Result<(), Fault> {
        let length = self.file.metadata()?.len();
        if length > self.model.bytes {
            return Err(Fault::WrongFile);
        }
        (self.heard)(if length == self.model.bytes {
            Progress::Checking
        } else {
            Progress::Here(length)
        });
        let mut block = vec![0; 16 * BLOCK];
        while self.here < length {
            self.look()?;
            let read = self.file.read(&mut block)?;
            if read == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            self.sum.add(&block[..read])?;
            self.here += read as u64;
        }
        Ok(())
    }

    /// One request for all that is missing.
    fn ask(&mut self, url: &str, silence: Duration) -> Result<(), Fault> {
        let to = address(url).ok_or(Fault::Network(ERROR_WINHTTP_UNRECOGNIZED_SCHEME))?;
        let (steps, news) = channel();
        let agent = concat!("OxiMend/", env!("CARGO_PKG_VERSION"));
        let session = Session::open(WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, Some(agent))
            .map_err(Fault::Network)?;
        let request = self
            .request(&session, &to, &steps)
            .map_err(Fault::Network)?;
        let mut spare = Some(Box::new([0; BLOCK]));
        loop {
            let next = match self.next(&news, silence)? {
                Step::Sent => request.receive(),
                Step::Answered => {
                    self.accept(&request)?;
                    request.ask_for_more()
                }
                // The connection was closed early, or the server did not say how much it has.
                Step::Available(0) => Err(ERROR_WINHTTP_CONNECTION_ERROR),
                Step::Available(bytes) => match spare.take() {
                    Some(block) => request.read(block, bytes),
                    None => Ok(()),
                },
                Step::Read(block, bytes) => {
                    self.write(&block[..bytes])?;
                    if self.here == self.model.bytes {
                        return Ok(());
                    }
                    spare = Some(block);
                    request.ask_for_more()
                }
                Step::Failed(code) => Err(code),
            };
            next.map_err(Fault::Network)?;
        }
    }

    fn request(
        &self,
        session: &Session,
        to: &Address<'_>,
        steps: &Sender<(usize, Step)>,
    ) -> Result<Request, u32> {
        let request = Request::open(session, "GET", to, 0, steps)?;
        request.set(
            WINHTTP_OPTION_REDIRECT_POLICY,
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
        )?;
        request.set(WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES)?;
        // Otherwise Windows would sign the user in at a server or proxy that asks for it.
        request.set(
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        )?;
        if self.here > 0 {
            request.header(&format!("Range: bytes={}-", self.here))?;
        }
        request.send()?;
        Ok(request)
    }

    /// Whether the answer is the part of the file that was asked for. Nothing is written before that.
    fn accept(&mut self, request: &Request) -> Result<(), Fault> {
        let bytes = self.model.bytes;
        match request.status().map_err(Fault::Network)? {
            200 => {
                let length = request.answered(WINHTTP_QUERY_CONTENT_LENGTH);
                if length.is_some_and(|length| length.trim().parse() != Ok(bytes)) {
                    return Err(Fault::WrongFile);
                }
                if self.here > 0 {
                    // It sends the file from its start.
                    self.file.set_len(0)?;
                    self.file.rewind()?;
                    self.sum = Sum::new()?;
                    self.here = 0;
                }
                Ok(())
            }
            206 => {
                let rest = format!("bytes {}-{}/{bytes}", self.here, bytes - 1);
                match request.answered(WINHTTP_QUERY_CONTENT_RANGE) {
                    Some(range) if range.trim() == rest => Ok(()),
                    _ => Err(Fault::Refused(206)),
                }
            }
            // Its file ends before the byte that was asked for.
            416 if self.here > 0 => Err(Fault::WrongFile),
            status => Err(Fault::Refused(status)),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let here = self.here + bytes.len() as u64;
        if here > self.model.bytes {
            return Err(Fault::WrongFile);
        }
        self.file.write_all(bytes)?;
        self.sum.add(bytes)?;
        self.here = here;
        if here == self.model.bytes || self.told.is_none_or(|told| told.elapsed() >= LOOK) {
            (self.heard)(Progress::Here(here));
            self.told = Some(Instant::now());
        }
        Ok(())
    }

    fn look(&self) -> Result<(), Fault> {
        if (self.stopped)() {
            Err(Fault::Stopped)
        } else {
            Ok(())
        }
    }

    fn next(&self, news: &Receiver<(usize, Step)>, silence: Duration) -> Result<Step, Fault> {
        let since = Instant::now();
        loop {
            self.look()?;
            if let Ok((_, step)) = news.recv_timeout(LOOK) {
                return Ok(step);
            }
            if since.elapsed() >= silence {
                return Err(Fault::Network(ERROR_WINHTTP_TIMEOUT));
            }
        }
    }
}

/// Only for addresses like ours: a scheme, a host, perhaps a port, a path.
fn address(url: &str) -> Option<Address<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    let (host, _) = rest.split_once('/')?;
    let path = &rest[host.len()..];
    let secure = match scheme {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (host, if secure { 443 } else { 80 }),
    };
    Some(Address {
        secure,
        host,
        port,
        path,
    })
}

/// SHA-256 as Windows makes it.
struct Sum(BCRYPT_HASH_HANDLE);

fn hashed(call: &str, status: i32) -> io::Result<()> {
    if status < 0 {
        Err(io::Error::other(format!("{call}: status {status:#010x}")))
    } else {
        Ok(())
    }
}

impl Sum {
    fn new() -> io::Result<Self> {
        let mut hash = ptr::null_mut();
        // SAFETY: the handle is ours to fill; without a buffer Windows makes its own, and there is no key.
        let status = unsafe {
            BCryptCreateHash(
                BCRYPT_SHA256_ALG_HANDLE,
                &raw mut hash,
                ptr::null_mut(),
                0,
                ptr::null(),
                0,
                0,
            )
        };
        hashed("BCryptCreateHash", status).map(|()| Self(hash))
    }

    fn add(&mut self, bytes: &[u8]) -> io::Result<()> {
        let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        // SAFETY: the hash is open and the length is that of the bytes.
        let status = unsafe { BCryptHashData(self.0, bytes.as_ptr(), length, 0) };
        hashed("BCryptHashData", status)
    }

    /// In small letters. Nothing can be added afterwards.
    fn finish(&mut self) -> io::Result<String> {
        let mut sum = [0_u8; 32];
        // SAFETY: the hash is open and a SHA-256 has 32 bytes.
        let status = unsafe { BCryptFinishHash(self.0, sum.as_mut_ptr(), 32, 0) };
        hashed("BCryptFinishHash", status)?;
        Ok(sum.iter().fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        }))
    }
}

impl Drop for Sum {
    fn drop(&mut self) {
        // SAFETY: made by `new` and destroyed once, here.
        unsafe { BCryptDestroyHash(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_has_a_fault_of_its_own() {
        // ERROR_HANDLE_DISK_FULL, ERROR_DISK_FULL
        for code in [39, 112] {
            let fault = Fault::from(io::Error::from_raw_os_error(code));
            assert!(matches!(fault, Fault::DiskFull), "{fault:?}");
        }
        // ERROR_SHARING_VIOLATION
        let held = Fault::from(io::Error::from_raw_os_error(32));
        assert!(matches!(held, Fault::Disk(_)), "{held:?}");
    }
}
