//! The process of the engine.

use std::{
    env,
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Child, Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

use mend_core::{
    agent::{
        prompt::{Reply, Request, read_reply},
        session::EngineFault,
    },
    probe::Limits as ProbeLimits,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
    NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER},
    Networking::WinSock::AF_INET,
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::CREATE_NO_WINDOW,
    },
};

use super::{
    Setup,
    http::{Fault, Until, exchange},
};
use crate::{probe::passport, worker::random};

const CONTEXT: &str = "4096";
/// Without a cap the engine keeps up to 8 GB of old prompts (DECISIONS D11). One question at a time needs
/// one.
const PROMPT_CACHE_MIB: &str = "256";
const PROBE: ProbeLimits = ProbeLimits {
    time: Duration::from_secs(2),
    items: 1,
};
/// A card that sleeps needs a moment.
const DEVICES: Duration = Duration::from_secs(30);
/// What the engine and a graphics driver need of the environment. The rest stays out: `LLAMA_ARG_TOOLS`
/// and its kin would switch on what the switches below leave off.
const ENVIRONMENT: [&str; 8] = [
    "SystemRoot",
    "SystemDrive",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
];

pub struct Running {
    child: Child,
    server: SocketAddr,
    key: String,
    /// Ends the child when the last handle closes, which Windows does even for an app that was killed.
    _job: OwnedHandle,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Fails only when it has ended already.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Running {
    /// Returns when the model is loaded. `card` is a graphics card as the engine names it; without one the
    /// processor does the work.
    pub fn start(
        setup: &Setup,
        card: Option<&str>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Self, EngineFault> {
        let memory = passport::memory(PROBE);
        let Some(memory) = memory.data() else {
            return Err(EngineFault::NotStarted);
        };
        if memory.free_bytes < setup.needs_bytes {
            return Err(EngineFault::TooLittleMemory);
        }
        // Another program may take the port before the engine does.
        Self::try_start(setup, card, stopped).or_else(|fault| match fault {
            EngineFault::Died => {
                Self::try_start(setup, card, stopped).map_err(|fault| match fault {
                    EngineFault::Died => EngineFault::NotStarted,
                    other => other,
                })
            }
            other => Err(other),
        })
    }

    fn try_start(
        setup: &Setup,
        card: Option<&str>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Self, EngineFault> {
        let mut running = Self::spawn(setup, card).map_err(|_| EngineFault::NotStarted)?;
        let late = Instant::now() + setup.limits.ready;
        let until = Until { late, stopped };
        loop {
            // Another program at the port could stay silent for the whole limit, and it must get neither the
            // key nor the words of the person.
            let health = if listens(running.child.id(), running.server.port()) {
                exchange(running.server, &running.key, "/health", None, &until).map(Some)
            } else {
                until.check().map(|()| None)
            };
            // One that lost its port to another program ends.
            if !running.is_alive() {
                return Err(EngineFault::Died);
            }
            match health {
                Ok(Some(answer)) if answer.status == 200 => return Ok(running),
                Err(Fault::Stopped) => return Err(EngineFault::Stopped),
                Err(Fault::Late) => return Err(EngineFault::NotStarted),
                // It does not listen yet, or it answers 503 while the model loads.
                _ => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn spawn(setup: &Setup, card: Option<&str>) -> io::Result<Self> {
        let key = format!("{:032x}", random()?);
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
        let mut command = command(&setup.program, card.is_some())?;
        command
            .arg("--model")
            .arg(&setup.model)
            .args(["--host", "127.0.0.1", "--port", &server.port().to_string()])
            .args(["--ctx-size", CONTEXT, "--parallel", "1"])
            .args(["--cache-ram", PROMPT_CACHE_MIB])
            .args(["--device", card.unwrap_or("none")])
            // By default every web page may ask, which leaves only the key between it and the model.
            .args(["--cors-origins", "localhost"])
            .args(["--no-ui", "--no-slots", "--no-mmproj", "--offline"])
            .args(["--reasoning", "off"])
            // A second copy of the weights costs 1.3 GB and saves no time (DECISIONS D12).
            .arg("--no-repack");
        if let Some(cores) = passport::cores(PROBE).data() {
            command.args(["--threads", &cores.to_string()]);
        }
        // Every program of the user can read a command line, so the key is not there.
        let (child, job) = in_job(command.env("LLAMA_API_KEY", &key))?;
        Ok(Self {
            child,
            server,
            key,
            _job: job,
        })
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn ask(
        &self,
        request: &Request,
        limit: Duration,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Reply, EngineFault> {
        let until = Until {
            late: Instant::now() + limit,
            stopped,
        };
        let path = "/v1/chat/completions";
        match exchange(self.server, &self.key, path, Some(request.body()), &until) {
            Ok(answer) if answer.status == 200 => {
                read_reply(&answer.body).ok_or(EngineFault::Garbled)
            }
            Ok(answer) => Err(EngineFault::Refused(answer.status)),
            Err(Fault::NotThere | Fault::Closed) => Err(EngineFault::Died),
            Err(Fault::Late) => Err(EngineFault::Silent),
            Err(Fault::Stopped) => Err(EngineFault::Stopped),
            Err(Fault::Garbled) => Err(EngineFault::Garbled),
        }
    }
}

/// What `--list-devices` prints. It wakes the graphics driver.
pub fn list_devices(setup: &Setup, stopped: &dyn Fn() -> bool) -> Result<String, EngineFault> {
    let late = Instant::now() + DEVICES;
    let not_started = |_| EngineFault::NotStarted;
    let mut command = command(&setup.program, true).map_err(not_started)?;
    command.arg("--list-devices").stdout(Stdio::piped());
    let (mut child, _job) = in_job(&mut command).map_err(not_started)?;
    // Its few lines fit into the pipe, so it does not wait for a reader.
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.success()),
            _ if stopped() => break Err(EngineFault::Stopped),
            _ if Instant::now() > late => break Err(EngineFault::Silent),
            _ => thread::sleep(Duration::from_millis(50)),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    let mut printed = Vec::new();
    if let (Ok(true), Some(mut pipe)) = (&ended, child.stdout.take()) {
        pipe.read_to_end(&mut printed).map_err(not_started)?;
    }
    // One that crashes over its cards has none for us.
    ended.map(|_| String::from_utf8_lossy(&printed).into_owned())
}

/// The engine with what every start of it has in common.
fn command(program: &Path, with_cards: bool) -> io::Result<Command> {
    let own = program.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut command = Command::new(program);
    command.env_clear();
    for name in ENVIRONMENT {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        // It loads each `ggml-*.dll` of its current folder. That must not be a folder of somebody else, and
        // the file that wakes the graphics driver has its own, so that a broken driver cannot end an engine
        // that does not need it.
        .current_dir(if with_cards {
            own.join("gpu")
        } else {
            own.to_owned()
        })
        .stdin(Stdio::null())
        // It may print what it was asked.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

fn in_job(command: &mut Command) -> io::Result<(Child, OwnedHandle)> {
    let job = job()?;
    let mut child = command.spawn()?;
    // SAFETY: both handles are open.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, job))
}

/// Whether this process listens at the port, at any IPv4 address of this PC. It does not tell whether another
/// process listens at the same port of another address. What cannot be read counts as a no.
fn listens(pid: u32, port: u16) -> bool {
    // MIB_TCPTABLE_OWNER_PID: how many rows, then six numbers for each. The port is the third, its bytes in
    // the order of the network, and the process is the last.
    let mut table: Vec<u32> = Vec::new();
    for _ in 0..5 {
        let Ok(mut size) = u32::try_from(size_of_val(&*table)) else {
            return false;
        };
        // SAFETY: `size` is the length of `table` in bytes. A table that is too short is left alone.
        let code = unsafe {
            GetExtendedTcpTable(
                table.as_mut_ptr().cast(),
                &raw mut size,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        match code {
            NO_ERROR => {
                let Some((_, rows)) = table.split_first() else {
                    return false;
                };
                return rows.as_chunks::<6>().0.iter().any(|row| {
                    let [high, low, ..] = row[2].to_le_bytes();
                    row[5] == pid && u16::from_be_bytes([high, low]) == port
                });
            }
            // Another program may begin to listen before the next call.
            ERROR_INSUFFICIENT_BUFFER => table = vec![0; size as usize / 4 + 60],
            _ => return false,
        }
    }
    false
}

/// A job that ends its processes when its handle closes. The child joins it right after its start: only an
/// app killed within that moment would leave it behind.
fn job() -> io::Result<OwnedHandle> {
    // SAFETY: no attributes, so no other process inherits the handle, and no name.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above succeeded, so the handle is ours.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = u32::try_from(size_of_val(&limits)).map_err(io::Error::other)?;
    // SAFETY: an open job and a live struct of the kind and size that the call names.
    let set = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size,
        )
    };
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_belongs_to_the_process_that_listens() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let own = std::process::id();
        assert!(listens(own, port));
        assert!(!listens(own + 1, port));
        drop(listener);
        assert!(!listens(own, port));
    }
}
