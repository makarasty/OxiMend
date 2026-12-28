//! A second process, and a second user to run it as.
//!
//! The process is a copy of the running test program in a folder of its own, where it runs the ignored
//! test `peer`. Orders are numbered files in that folder, one word per line, and answers go to a folder
//! inside it. Only administrators and the user of the process can write to either.
#![allow(dead_code, reason = "each test file uses a part")]

#[path = "../pc_support/mod.rs"]
pub mod pc_support;

use std::{
    cell::Cell,
    env,
    ffi::OsString,
    fs::{self, File},
    io,
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use mend_core::{
    contract::{Failure, Language, PROTOCOL, Reply, Request, Verdict},
    journal::ChangeId,
};
use mend_win::worker::{
    account::token_user,
    client::Link,
    folder::program_data,
    host::{self, Agreed, Limits, Session, Start},
    message::Welcome,
    pipe::Event,
};
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, ERROR_SERVICE_ALREADY_RUNNING, WAIT_OBJECT_0},
    Security::{
        AdjustTokenPrivileges, GetTokenInformation, LOGON32_LOGON_INTERACTIVE,
        LOGON32_PROVIDER_DEFAULT, LogonUserW, TOKEN_ADJUST_PRIVILEGES, TOKEN_QUERY,
        TokenPrivileges,
    },
    System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessWithLogonW, GetCurrentProcess, OpenProcessToken,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
        TerminateProcess, WaitForSingleObject,
    },
};

pub use pc_support::wide;

/// The greeting of a worker that is ready.
pub const READY: Welcome = Welcome::Contract(Reply::Hello { protocol: PROTOCOL });

/// Sends a request and returns what comes before "finished". News from the start of the worker comes
/// with the first one.
pub fn ask(link: &mut Link, request: &Request) -> io::Result<Vec<Reply>> {
    const LIMIT: Duration = Duration::from_mins(1);
    link.send(request, LIMIT)?;
    let mut replies = Vec::new();
    loop {
        match link.receive(LIMIT)? {
            Reply::Finished => return Ok(replies),
            reply => replies.push(reply),
        }
    }
}

/// Whether a worker with an empty journal answers, by a request that changes nothing.
pub fn answers(link: &mut Link) -> io::Result<bool> {
    let nothing = Request::Checked {
        change: ChangeId(0),
        verdict: Verdict::Verified,
    };
    Ok(ask(link, &nothing)? == [Reply::Failed(Failure::NotWaiting)])
}

/// Rights that an app may expect on the handle of a worker it launched.
pub const LAUNCHER_RIGHTS: u32 = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;

/// See `is_disposable`.
pub fn disposable() -> bool {
    let yes = pc_support::is_disposable();
    if yes {
        drop_privileges();
    }
    yes
}

/// Git Bash switches on the privileges to read and write any file, and its children keep them. This
/// leaves on what an administrator's process has at its start: passing through folders,
/// impersonation and global objects.
fn drop_privileges() {
    const KEPT: [u32; 3] = [23, 29, 30];
    let mut token = ptr::null_mut();
    let mut buffer = [0u32; 512];
    // SAFETY: the process pseudo-handle is always valid and the token ours to close. The buffer lives
    // across both calls; the first one fills it with a TOKEN_PRIVILEGES: a count, then that many
    // groups of a 64-bit id and 32 bits of flags.
    unsafe {
        let rights = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
        let opened = OpenProcessToken(GetCurrentProcess(), rights, &raw mut token);
        assert!(opened != 0, "{}", io::Error::last_os_error());
        let token = OwnedHandle::from_raw_handle(token);
        let read = GetTokenInformation(
            token.as_raw_handle(),
            TokenPrivileges,
            buffer.as_mut_ptr().cast(),
            2048,
            &mut 0,
        );
        assert!(read != 0, "{}", io::Error::last_os_error());
        for privilege in buffer[1..].as_chunks_mut::<3>().0 {
            if !KEPT.contains(&privilege[0]) {
                privilege[2] = 0;
            }
        }
        let done = AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            buffer.as_ptr().cast(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        assert!(done != 0, "{}", io::Error::last_os_error());
    }
}

/// Different in every process and on every call.
pub fn unique() -> String {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    format!(
        "{:08x}{:04x}{call:02x}",
        now.subsec_nanos(),
        std::process::id() & 0xffff
    )
}

pub fn run(program: &str, arguments: &[&str]) {
    let output = Command::new(program).args(arguments).output().unwrap();
    assert!(
        output.status.success(),
        "{program} {arguments:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

const SYSTEM: &str = "*S-1-5-18:(OI)(CI)F";
const ADMINISTRATORS: &str = "*S-1-5-32-544:(OI)(CI)F";

/// A folder with a `base` inside that stands for `ProgramData`: every user may work there. The rest
/// belongs to administrators.
pub struct Place(pub PathBuf);

impl Place {
    pub fn new() -> Self {
        let place = Self(
            program_data()
                .unwrap()
                .join(format!("oximend-test-{}", unique())),
        );
        fs::create_dir(&place.0).unwrap();
        let path = place.0.to_str().unwrap();
        run(
            "icacls",
            &[path, "/inheritance:r", "/grant:r", SYSTEM, ADMINISTRATORS],
        );
        let base = place.base();
        fs::create_dir(&base).unwrap();
        let everybody = "*S-1-5-32-545:(OI)(CI)M";
        run("icacls", &[base.to_str().unwrap(), "/grant", everybody]);
        place
    }

    pub fn base(&self) -> PathBuf {
        self.0.join("base")
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A local account without administrator rights, gone after the test.
pub struct User {
    name: String,
    password: String,
    pub sid: String,
}

impl User {
    pub fn new() -> Self {
        // net user asks a question when a password is longer than 14 characters.
        let (name, password) = (format!("ox{}", unique()), format!("Ox!{}", &unique()[..11]));
        run("net", &["user", &name, &password, "/add"]);
        let mut user = Self {
            name,
            password,
            sid: String::new(),
        };
        let mut token = ptr::null_mut();
        // SAFETY: zero-terminated strings and a live out pointer.
        let ok = unsafe {
            LogonUserW(
                wide(&user.name).as_ptr(),
                wide(".").as_ptr(),
                wide(&user.password).as_ptr(),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &raw mut token,
            )
        };
        assert!(ok != 0, "logon: {}", io::Error::last_os_error());
        // SAFETY: the token was made for us by the call above.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        user.sid = token_user(token.as_handle()).unwrap();
        user
    }
}

impl Drop for User {
    fn drop(&mut self) {
        let _ = Command::new("net")
            .args(["user", &self.name, "/delete"])
            .output();
    }
}

pub struct Peer {
    pub process: OwnedHandle,
    pub pid: u32,
    folder: PathBuf,
    told: Cell<u32>,
    heard: Cell<u32>,
}

impl Peer {
    /// Under `user`, or under the account of the test.
    pub fn new(place: &Place, user: Option<&User>) -> Self {
        Self::prepared(place, user, |_| {})
    }

    /// Lets `prepare` put files beside `peer.exe` before it starts.
    pub fn prepared(place: &Place, user: Option<&User>, prepare: impl FnOnce(&Path)) -> Self {
        let folder = place.0.join(format!("peer-{}", unique()));
        let answers = folder.join("answers");
        fs::create_dir_all(&answers).unwrap();
        if let Some(user) = user {
            for (path, rights) in [(&folder, "RX"), (&answers, "M")] {
                let grant = format!("*{}:(OI)(CI){rights}", user.sid);
                run("icacls", &[path.to_str().unwrap(), "/grant", &grant]);
            }
        }
        prepare(&folder);
        let exe = folder.join("peer.exe");
        fs::copy(env::current_exe().unwrap(), &exe).unwrap();
        let arguments = ["peer", "--exact", "--ignored", "--nocapture"];
        let (process, pid) = if let Some(user) = user {
            as_user(user, &exe, &folder, &arguments.join(" "))
        } else {
            let child = Command::new(&exe)
                .args(arguments)
                .current_dir(&folder)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id();
            (child.into(), pid)
        };
        Self {
            process,
            pid,
            folder,
            told: Cell::new(0),
            heard: Cell::new(0),
        }
    }

    pub fn tell(&self, order: &[&str]) {
        assert!(order.iter().all(|word| !word.contains('\n')));
        self.told.set(self.told.get() + 1);
        let name = format!("order-{}", self.told.get());
        publish(&self.folder, &name, &order.join("\n"));
    }

    pub fn hear(&self) -> String {
        self.heard.set(self.heard.get() + 1);
        let name = format!("answer-{}", self.heard.get());
        let file = self.folder.join("answers").join(name);
        let started = Instant::now();
        loop {
            // Looked at before the file: a peer may answer and end.
            let alive = self.alive();
            if let Ok(answer) = fs::read_to_string(&file) {
                return answer;
            }
            assert!(alive, "the peer ended without an answer");
            assert!(started.elapsed() < Duration::from_mins(1), "no answer");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn ask(&self, order: &[&str]) -> String {
        self.tell(order);
        self.hear()
    }

    /// Gives the peer a handle of ours. Returns its value there, as a word for an order.
    pub fn give(&self, handle: &OwnedHandle, rights: u32) -> String {
        let mut theirs = ptr::null_mut();
        // SAFETY: open handles, the peer's with full access, and a live out pointer.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                handle.as_raw_handle(),
                self.process.as_raw_handle(),
                &raw mut theirs,
                rights,
                0,
                0,
            )
        };
        assert!(ok != 0, "{}", io::Error::last_os_error());
        theirs.addr().to_string()
    }

    pub fn alive(&self) -> bool {
        !ends_within(&self.process, Duration::ZERO)
    }

    pub fn kill(&self) {
        kill(&self.process);
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // SAFETY: an open handle with full access. The peer may have ended already.
        unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
        ends_within(&self.process, Duration::from_secs(10));
    }
}

fn as_user(user: &User, exe: &Path, folder: &Path, arguments: &str) -> (OwnedHandle, u32) {
    let mut line = wide(format!("\"{}\" {arguments}", exe.display()));
    let startup = STARTUPINFOW {
        cb: u32::try_from(size_of::<STARTUPINFOW>()).unwrap(),
        ..STARTUPINFOW::default()
    };
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: zero-terminated strings, a writable command line and live structs. No environment means
    // the one of that user.
    let mut start = || unsafe {
        CreateProcessWithLogonW(
            wide(&user.name).as_ptr(),
            wide(".").as_ptr(),
            wide(&user.password).as_ptr(),
            0,
            wide(exe).as_ptr(),
            line.as_mut_ptr(),
            CREATE_UNICODE_ENVIRONMENT,
            ptr::null(),
            wide(folder).as_ptr(),
            &raw const startup,
            &raw mut made,
        )
    };
    let already_running = ERROR_SERVICE_ALREADY_RUNNING.cast_signed();
    let mut ok = start();
    // The first call of all starts the service of Windows behind it. Tests that call at the same moment both
    // try, and one of them hears that it runs already.
    if ok == 0 && io::Error::last_os_error().raw_os_error() == Some(already_running) {
        ok = start();
    }
    assert!(ok != 0, "{}", io::Error::last_os_error());
    // SAFETY: both handles were made for us; the one of the thread is closed right away.
    unsafe {
        drop(OwnedHandle::from_raw_handle(made.hThread));
        (
            OwnedHandle::from_raw_handle(made.hProcess),
            made.dwProcessId,
        )
    }
}

pub fn ends_within(process: &OwnedHandle, limit: Duration) -> bool {
    let ms = u32::try_from(limit.as_millis()).unwrap();
    // SAFETY: an open process handle.
    unsafe { WaitForSingleObject(process.as_raw_handle(), ms) == WAIT_OBJECT_0 }
}

pub fn kill(process: &OwnedHandle) {
    // SAFETY: an open process handle.
    let ok = unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    assert!(ok != 0, "{}", io::Error::last_os_error());
    assert!(ends_within(process, Duration::from_secs(10)));
}

/// A real handle to this process.
pub fn myself() -> OwnedHandle {
    // SAFETY: the pseudo-handle is always valid; the copy is a handle of our own.
    let copy = unsafe {
        std::os::windows::io::BorrowedHandle::borrow_raw(GetCurrentProcess()).try_clone_to_owned()
    };
    copy.unwrap()
}

fn publish(folder: &Path, name: &str, text: &str) {
    // The rename makes the text appear whole.
    let draft = folder.join(format!("{name}.draft"));
    fs::write(&draft, text).unwrap();
    fs::rename(draft, folder.join(name)).unwrap();
}

fn my_folder() -> PathBuf {
    env::current_exe().unwrap().parent().unwrap().to_owned()
}

/// Answers the test. The peer's side.
pub fn say(text: &str) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    let number = SAID.fetch_add(1, Ordering::Relaxed) + 1;
    let name = format!("answer-{number}");
    publish(&my_folder().join("answers"), &name, text);
}

/// The body of `peer`: carries out one order after another until it is killed.
pub fn obey(mut act: impl FnMut(&[&str]) -> io::Result<String>) {
    let folder = my_folder();
    if !folder
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("peer-"))
    {
        return;
    }
    for number in 1.. {
        let started = Instant::now();
        let order = loop {
            if let Ok(order) = fs::read_to_string(folder.join(format!("order-{number}"))) {
                break order;
            }
            // The test is gone.
            if started.elapsed() > Duration::from_mins(2) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        };
        let parts: Vec<&str> = order.split('\n').collect();
        say(&act(&parts).unwrap_or_else(|e| failure(&e)));
    }
}

pub fn failure(error: &io::Error) -> String {
    format!("error {:?}", error.kind())
}

/// A handle that the test gave to this peer.
pub fn given(value: &str) -> OwnedHandle {
    let handle = ptr::with_exposed_provenance_mut(value.parse().unwrap());
    // SAFETY: the test duplicated this handle into this process, for us to own.
    unsafe { OwnedHandle::from_raw_handle(handle) }
}

/// Only one test at a time may use the real folder of the program.
pub fn alone() -> File {
    let mut path = OsString::from(env::temp_dir());
    path.push("/oximend-tests.lock");
    let lock = File::create(path).unwrap();
    lock.lock().unwrap();
    lock
}

/// Runs `act` as the handler of a request the user has agreed to. Nothing else can get such a consent.
pub fn with_consent<T>(base: &Path, act: impl FnOnce(&Session<'_>, &Agreed<'_>) -> T) -> T {
    const LIMIT: Duration = Duration::from_mins(1);
    let start = Start::new().unwrap();
    let (mut act, mut result) = (Some(act), None);
    thread::scope(|scope| {
        let app = scope.spawn(|| {
            let stop = Arc::new(Event::new().unwrap());
            let mut link = Link::open(&start, &myself(), LIMIT, stop).unwrap();
            assert_eq!(link.hello(Language::En, LIMIT).unwrap(), READY);
            link.send(&"act", LIMIT).unwrap();
            // An error means that `act` has failed, and it says more about that itself.
            let _ = link.receive::<String>(LIMIT);
        });
        let yes = |_, _: &[String], _: &dyn Fn() -> bool| Ok(true);
        let ended = host::run(&start, base, Limits::default(), &yes, |_| {
            Ok(|_: String, session: &Session<'_>| {
                let agreed = session.agreed(&[])?.unwrap();
                result = act.take().map(|act| act(session, &agreed));
                session.reply(&"done")
            })
        });
        app.join().unwrap();
        ended.unwrap();
    });
    result.unwrap()
}
