//! The app's side: launch the worker and talk to it.

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize},
        Threading::{GetProcessId, WaitForSingleObject},
    },
    UI::{
        Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

use super::{
    host::Start,
    message::{Language, Opening, PROTOCOL, Welcome},
    pipe::{Event, Pipe, parse, read_line, send},
    refused, size, wide,
};

/// Asks Windows to start the worker as administrator and returns its process. The call lasts as long
/// as the UAC prompt; a refusal there is `ERROR_CANCELLED`.
pub fn launch(worker: &Path, start: &Start) -> io::Result<OwnedHandle> {
    let (verb, file, arguments) = (wide("runas"), wide(worker), wide(start.to_string()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size::<SHELLEXECUTEINFOW>(),
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: arguments.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..SHELLEXECUTEINFOW::default()
    };
    // SAFETY: the strings are zero-terminated and outlive the call, and `info` carries its own size.
    // The documentation asks for COM on this thread; it is released only if this call started it.
    let launched = unsafe {
        let com = CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).cast_unsigned(),
        );
        let ok = ShellExecuteExW(&raw mut info) != 0;
        let error = io::Error::last_os_error();
        if com >= 0 {
            CoUninitialize();
        }
        if ok { Ok(()) } else { Err(error) }
    };
    launched?;
    if info.hProcess.is_null() {
        return Err(io::Error::other(
            "Windows returned no process for the worker",
        ));
    }
    // SAFETY: a process handle that the call above made for us.
    Ok(unsafe { OwnedHandle::from_raw_handle(info.hProcess) })
}

/// The app's connection to its worker. The worker leaves when this is dropped.
pub struct Link {
    pipe: Pipe,
    kept: Vec<u8>,
    stop: Arc<Event>,
}

impl Link {
    /// Connects to the worker behind `process`. Setting `stop` ends this and every later wait.
    pub fn open(
        start: &Start,
        process: &OwnedHandle,
        limit: Duration,
        stop: Arc<Event>,
    ) -> io::Result<Self> {
        const PAUSE: u32 = 20;
        let started = Instant::now();
        let pipe = loop {
            match Pipe::connect(&start.pipe) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                other => break other?,
            }
            if stop.is_set() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if started.elapsed() > limit {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // SAFETY: the process handle is open.
            match unsafe { WaitForSingleObject(process.as_raw_handle(), PAUSE) } {
                WAIT_OBJECT_0 => return Err(io::Error::other("the worker ended")),
                WAIT_TIMEOUT => {}
                // The handle of another administrator's process may not allow a wait.
                _ => thread::sleep(Duration::from_millis(PAUSE.into())),
            }
        };
        // SAFETY: the process handle is open.
        let launched = unsafe { GetProcessId(process.as_raw_handle()) };
        if launched == 0 {
            return Err(io::Error::last_os_error());
        }
        if pipe.server_pid()? != launched {
            return Err(refused("the pipe belongs to another process"));
        }
        Ok(Self {
            pipe,
            kept: Vec::new(),
            stop,
        })
    }

    /// The first exchange.
    pub fn hello(&mut self, language: Language, limit: Duration) -> io::Result<Welcome> {
        let hello = Opening::Hello {
            protocol: PROTOCOL,
            language,
        };
        self.send(&hello, limit)?;
        self.receive(limit)
    }

    pub fn send<T: Serialize>(&self, message: &T, limit: Duration) -> io::Result<()> {
        send(&self.pipe, message, limit, &self.stop)
    }

    /// `UnexpectedEof` means that the worker is gone.
    pub fn receive<T: DeserializeOwned>(&mut self, limit: Duration) -> io::Result<T> {
        let line = read_line(&self.pipe, &mut self.kept, limit, &self.stop)?
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        parse(&line)
    }
}
