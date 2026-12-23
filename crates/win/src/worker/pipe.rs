//! The named pipe. Every wait on it has a time limit and can be stopped from another thread.

use std::{
    io,
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    ptr,
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    Security::{RevertToSelf, TOKEN_QUERY},
    Storage::FileSystem::{
        CreateFileW, FILE_CREATE_PIPE_INSTANCE, FILE_FLAG_FIRST_PIPE_INSTANCE,
        FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
            GetNamedPipeServerProcessId, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{
            CreateEventW, GetCurrentThread, OpenThreadToken, SetEvent, WaitForMultipleObjects,
            WaitForSingleObject,
        },
    },
};

use super::{
    account::{Descriptor, token_user},
    wide,
};

/// Longest line either side accepts, without its line feed.
pub const MAX_LINE: usize = 1024 * 1024;

const BUFFER: u32 = 64 * 1024;

/// What the app may do with the pipe: read and write, but not open a server end of its own.
const CLIENT_RIGHTS: u32 = (FILE_GENERIC_READ | FILE_GENERIC_WRITE) & !FILE_CREATE_PIPE_INSTANCE;

/// A flag that wakes a waiting thread. Once set it stays set.
pub struct Event(OwnedHandle);

impl Event {
    pub fn new() -> io::Result<Self> {
        // SAFETY: no attributes and no name; manual reset, as an overlapped call requires.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above succeeded, so the handle is ours.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    pub fn set(&self) {
        // SAFETY: the handle is open and may be signalled, so this cannot fail.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    pub fn is_set(&self) -> bool {
        // SAFETY: the handle is open; a wait of 0 ms only looks.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }
}

/// One end of the pipe.
pub struct Pipe(OwnedHandle);

impl Pipe {
    /// The worker's end, open to one account and SYSTEM.
    pub fn create(name: &str, user: &str) -> io::Result<Self> {
        // The label is needed: an administrator's object is labelled high by default, and the app
        // runs at medium.
        let descriptor = Descriptor::new(&format!(
            "D:P(A;;{CLIENT_RIGHTS:#x};;;{user})(A;;FA;;;SY)S:(ML;;NWNR;;;ME)"
        ))?;
        // SAFETY: the name is zero-terminated; the attributes and their descriptor outlive the call.
        let pipe = unsafe {
            CreateNamedPipeW(
                wide(path(name)).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER,
                BUFFER,
                0,
                &descriptor.attributes(),
            )
        };
        Self::owned(pipe)
    }

    /// The app's end. The worker can learn who we are, but not act as us.
    pub fn connect(name: &str) -> io::Result<Self> {
        // SAFETY: the name is zero-terminated; no attributes and no template.
        let pipe = unsafe {
            CreateFileW(
                wide(path(name)).as_ptr(),
                CLIENT_RIGHTS,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            )
        };
        Self::owned(pipe)
    }

    fn owned(pipe: RawHandle) -> io::Result<Self> {
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a valid handle that was just made for us.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(pipe) }))
    }

    /// Waits for the app to connect.
    pub fn accept(&self, limit: Duration, stop: &Event) -> io::Result<()> {
        // SAFETY: `transfer` keeps the OVERLAPPED alive until the call has ended.
        match self.transfer(limit, stop, |pipe, io| unsafe {
            ConnectNamedPipe(pipe, io)
        }) {
            // The app was faster than this call.
            Err(e) if is(&e, ERROR_PIPE_CONNECTED) => Ok(()),
            other => other.map(drop),
        }
    }

    pub fn server_pid(&self) -> io::Result<u32> {
        let mut pid = 0;
        // SAFETY: an open pipe and a live out pointer.
        let ok = unsafe { GetNamedPipeServerProcessId(self.0.as_raw_handle(), &raw mut pid) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pid)
        }
    }

    pub fn client_pid(&self) -> io::Result<u32> {
        let mut pid = 0;
        // SAFETY: an open pipe and a live out pointer.
        let ok = unsafe { GetNamedPipeClientProcessId(self.0.as_raw_handle(), &raw mut pid) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pid)
        }
    }

    /// SID of the connected account. Call it after the first read.
    pub fn client_user(&self) -> io::Result<String> {
        let mut token = ptr::null_mut();
        // SAFETY: the thread borrows the client's identity only between these calls. If it cannot
        // give it back, the process must not go on, as the documentation of RevertToSelf says.
        let opened = unsafe {
            if ImpersonateNamedPipeClient(self.0.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error());
            }
            // The last flag opens the token as ourselves: an identification token may open nothing.
            let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &raw mut token);
            let error = io::Error::last_os_error();
            if RevertToSelf() == 0 {
                std::process::abort();
            }
            if opened == 0 { Err(error) } else { Ok(()) }
        };
        opened?;
        // SAFETY: the token was opened above, so the handle is ours.
        token_user(unsafe { OwnedHandle::from_raw_handle(token) }.as_handle())
    }

    /// Bytes read, or 0 when the other side has closed.
    fn read(&self, buffer: &mut [u8], limit: Duration, stop: &Event) -> io::Result<usize> {
        let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        let read = self.transfer(limit, stop, |pipe, io| {
            // SAFETY: `transfer` returns only when the read has ended, so the buffer outlives it.
            unsafe { ReadFile(pipe, buffer.as_mut_ptr(), length, ptr::null_mut(), io) }
        });
        match read {
            Err(e) if is(&e, ERROR_BROKEN_PIPE) => Ok(0),
            other => other.map(|n| n as usize),
        }
    }

    pub fn write(&self, bytes: &[u8], limit: Duration, stop: &Event) -> io::Result<()> {
        let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let written = self.transfer(limit, stop, |pipe, io| {
            // SAFETY: `transfer` returns only when the write has ended, so the bytes outlive it.
            unsafe { WriteFile(pipe, bytes.as_ptr(), length, ptr::null_mut(), io) }
        })?;
        if written == length {
            Ok(())
        } else {
            Err(io::ErrorKind::WriteZero.into())
        }
    }

    /// Starts an overlapped call and waits for its end, the limit or `stop`. After the last two the
    /// call is cancelled, and data that made it through anyway is still returned.
    fn transfer(
        &self,
        limit: Duration,
        stop: &Event,
        start: impl FnOnce(RawHandle, *mut OVERLAPPED) -> i32,
    ) -> io::Result<u32> {
        let pipe = self.0.as_raw_handle();
        let ended = Event::new()?;
        let mut io = OVERLAPPED {
            hEvent: ended.0.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        let mut why = io::ErrorKind::TimedOut;
        if start(pipe, &raw mut io) == 0 {
            let error = io::Error::last_os_error();
            if !is(&error, ERROR_IO_PENDING) {
                return Err(error);
            }
            // u32::MAX would mean no limit.
            let ms = u32::try_from(limit.as_millis())
                .unwrap_or(u32::MAX)
                .min(u32::MAX - 1);
            let handles = [ended.0.as_raw_handle(), stop.0.as_raw_handle()];
            // SAFETY: two open handles in a live array.
            let woken = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, ms) };
            if woken != WAIT_OBJECT_0 {
                if woken == WAIT_OBJECT_0 + 1 {
                    why = io::ErrorKind::Interrupted;
                }
                // SAFETY: `io` belongs to the call started above. It may have ended already.
                unsafe { CancelIoEx(pipe, &raw const io) };
            }
        }
        let mut count = 0;
        // SAFETY: waits for the end of the call, so nothing touches `io` or the buffer afterwards.
        if unsafe { GetOverlappedResult(pipe, &raw const io, &raw mut count, 1) } == 0 {
            let error = io::Error::last_os_error();
            if is(&error, ERROR_OPERATION_ABORTED) {
                return Err(why.into());
            }
            return Err(error);
        }
        Ok(count)
    }
}

fn path(name: &str) -> String {
    format!(r"\\.\pipe\OxiMend-{name}")
}

fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code.cast_signed())
}

/// The next line, or `None` when the other side has closed between lines. `limit` covers the whole
/// line. `kept` holds what arrived after it and belongs to this pipe.
pub fn read_line(
    pipe: &Pipe,
    kept: &mut Vec<u8>,
    limit: Duration,
    stop: &Event,
) -> io::Result<Option<Vec<u8>>> {
    let started = Instant::now();
    let mut searched = 0;
    let mut chunk = vec![0; BUFFER as usize];
    loop {
        let end = kept[searched..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|at| searched + at);
        if end.unwrap_or(kept.len()) > MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        if let Some(end) = end {
            let rest = kept.split_off(end + 1);
            let mut line = std::mem::replace(kept, rest);
            line.pop();
            return Ok(Some(line));
        }
        searched = kept.len();
        match pipe.read(&mut chunk, limit.saturating_sub(started.elapsed()), stop)? {
            0 if kept.is_empty() => return Ok(None),
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => kept.extend_from_slice(&chunk[..n]),
        }
    }
}

pub fn parse<T: DeserializeOwned>(line: &[u8]) -> io::Result<T> {
    serde_json::from_slice(line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn send<T: Serialize>(
    pipe: &Pipe,
    message: &T,
    limit: Duration,
    stop: &Event,
) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    if line.len() > MAX_LINE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
    }
    line.push(b'\n');
    pipe.write(&line, limit, stop)
}
