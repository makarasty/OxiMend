//! The stand-in engine, its script, and a way to see whether a process is gone.
#![allow(dead_code, reason = "each test file uses a part")]
#![allow(clippy::unwrap_used, clippy::panic, reason = "helpers of a test")]

use std::{
    env,
    fs::{self, File},
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::PathBuf,
    process,
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, Instant},
};

use mend_core::agent::{
    prompt::Request,
    session::{Next, Session},
};
use mend_win::engine::{Engine, Limits, Setup};
use serde_json::{Value, json};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    },
};

/// Short enough for a test, long enough for a busy runner.
pub const LIMITS: Limits = Limits {
    ready: Duration::from_secs(20),
    answer: Duration::from_secs(20),
    idle: Duration::from_mins(5),
};

/// An engine with a script, in a folder of its own that goes with it.
pub struct StandIn {
    pub folder: PathBuf,
    pub limits: Limits,
    /// Held so that no other test resets Winsock meanwhile: a program that starts then may get no socket.
    /// Those tests lock the same file for themselves alone. `None` where another process holds it.
    pub quiet: Option<File>,
}

impl StandIn {
    pub fn new(script: &[&str]) -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = env::temp_dir().join(format!("oximend-engine-{}-{number}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("model"), script.join("\n")).unwrap();
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(env::temp_dir().join("oximend-tests.lock"))
            .unwrap();
        lock.lock_shared().unwrap();
        Self {
            folder,
            limits: LIMITS,
            quiet: Some(lock),
        }
    }

    pub fn setup(&self) -> Setup {
        Setup {
            program: program(),
            model: self.folder.join("model"),
            needs_bytes: 0,
            card: None,
            limits: self.limits,
        }
    }

    pub fn engine(&self) -> Engine {
        Engine::new(self.setup())
    }

    fn lines(&self, name: &str) -> Vec<Value> {
        let text = fs::read_to_string(self.folder.join(name)).unwrap_or_default();
        // The last line may still be on its way.
        let whole = text
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'));
        whole
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// One for each start of the program.
    pub fn runs(&self) -> Vec<Value> {
        self.lines("model.runs")
    }

    pub fn asked(&self) -> Vec<Value> {
        self.lines("model.asked")
    }

    /// For the message of a failed test.
    pub fn story(&self) -> String {
        let script = fs::read_to_string(self.folder.join("model")).unwrap_or_default();
        let trouble = fs::read_to_string(self.folder.join("model.trouble"));
        format!(
            "{} starts, {} questions, left: {script:?}, trouble: {trouble:?}",
            self.runs().len(),
            self.asked().len(),
        )
    }

    /// The process of the last start, once there have been `number`.
    pub fn process(&self, number: usize) -> Process {
        wait_for("a start of the engine", || self.runs().len() >= number);
        let runs = self.runs();
        let pid = runs[number - 1]["pid"].as_u64().unwrap();
        let process = Process::open(u32::try_from(pid).unwrap());
        process.unwrap_or_else(|error| panic!("{error}: {}", self.story()))
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        // The process may hold the folder for a moment after its end.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.folder).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// `cargo test` puts the tests in a folder below the one that has the examples.
fn program() -> PathBuf {
    let own = env::current_exe().unwrap();
    let places = own
        .ancestors()
        .map(|up| up.join("examples").join("stand_in_engine.exe"));
    let mut places = places.filter(|place| place.is_file());
    places
        .next()
        .expect("run cargo build -p mend-win --example stand_in_engine")
}

pub fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// An open process: its number cannot pass to another one meanwhile.
pub struct Process(OwnedHandle);

impl Process {
    pub fn open(pid: u32) -> io::Result<Self> {
        // SAFETY: takes numbers only.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above succeeded, so the handle is ours.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(process) }))
    }

    pub fn is_gone(&self) -> bool {
        self.is_gone_within(Duration::ZERO)
    }

    pub fn is_gone_within(&self, limit: Duration) -> bool {
        let ms = u32::try_from(limit.as_millis()).unwrap();
        // SAFETY: the handle is open and may be waited for.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), ms) == WAIT_OBJECT_0 }
    }

    pub fn kill(&self) {
        // SAFETY: the handle is open and may end the process.
        unsafe { TerminateProcess(self.0.as_raw_handle(), 1) };
        assert!(self.is_gone_within(Duration::from_secs(20)));
    }
}

/// A line of the script: the model chooses this.
pub fn question() -> Request {
    match Session::for_the_model("help").next() {
        Next::Ask(request) => request,
        other => panic!("{other:?}"),
    }
}

pub fn choose(tool: &str, what: &str) -> String {
    let step = json!({ "reason": "because", "tool": tool, "what": what });
    format!("say {step}")
}
