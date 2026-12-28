//! Requests through `WinHTTP`. It works on threads of its own and reports from there; here the reports become a
//! list of steps, so whoever waits can stop waiting at any moment. Closing a request ends it, whatever it waits for.

use std::{
    ffi::c_void,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicPtr, AtomicU32, Ordering},
        mpsc::Sender,
    },
};

use windows_sys::Win32::{
    Foundation::ERROR_BUSY,
    Networking::WinHttp::{
        WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ASYNC_RESULT, WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS,
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE, WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE, WINHTTP_CALLBACK_STATUS_READ_COMPLETE,
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR, WINHTTP_CALLBACK_STATUS_SECURE_FAILURE,
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE, WINHTTP_FLAG_ASYNC, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_CONTEXT_VALUE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetStatusCallback,
    },
};

use crate::probe::{last_code, size_u32, wide};

/// Room for one read. A TLS record has no more.
pub const BLOCK: usize = 16 << 10;
pub type Block = [u8; BLOCK];

/// What `WinHTTP` reports about a request.
pub enum Step {
    Sent,
    Answered,
    /// So many bytes of the body can be read at once. None are left at 0.
    Available(u32),
    /// The block that was lent, and how much of it is filled.
    Read(Box<Block>, usize),
    Failed(u32),
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: made by WinHTTP and closed once, here.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn handle(raw: *mut c_void) -> Result<Handle, u32> {
    if raw.is_null() {
        Err(last_code())
    } else {
        Ok(Handle(raw))
    }
}

fn done(result: i32) -> Result<(), u32> {
    if result == 0 {
        Err(last_code())
    } else {
        Ok(())
    }
}

pub struct Session(Handle);

impl Session {
    /// `access` says how a proxy is found, `agent` is what a server reads about the program.
    pub fn open(access: u32, agent: Option<&str>) -> Result<Self, u32> {
        let agent = agent.map(wide);
        let agent = agent.as_ref().map_or(ptr::null(), Vec::as_ptr);
        // SAFETY: the string is zero-terminated and outlives the call; optional pointers are null.
        let session =
            unsafe { WinHttpOpen(agent, access, ptr::null(), ptr::null(), WINHTTP_FLAG_ASYNC) };
        handle(session).map(Self)
    }
}

struct Call {
    tag: usize,
    steps: Sender<(usize, Step)>,
    /// Why a certificate was refused; the error code alone does not say.
    flags: AtomicU32,
    /// The block `WinHTTP` is filling, or null.
    lent: AtomicPtr<Block>,
}

impl Call {
    fn take_back(&self) -> Option<Box<Block>> {
        let block = self.lent.swap(ptr::null_mut(), Ordering::AcqRel);
        // SAFETY: `lent` holds only what `Box::into_raw` gave, and the swap lets one side have it.
        (!block.is_null()).then(|| unsafe { Box::from_raw(block) })
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        // The last count goes when the request is closed, so nobody writes to the block any more.
        self.take_back();
    }
}

/// Runs on a thread of `WinHTTP`, so it only passes the word on.
unsafe extern "system" fn on_status(
    _handle: *mut c_void,
    context: usize,
    status: u32,
    information: *mut c_void,
    length: u32,
) {
    let call = context as *const Call;
    if call.is_null() {
        return;
    }
    if status == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        // SAFETY: the count that `Request::open` gave away. This is the last word about the handle.
        drop(unsafe { Arc::from_raw(call) });
        return;
    }
    // SAFETY: the count that `Request::open` gave away keeps the call alive until the branch above.
    let call = unsafe { &*call };
    let step = match status {
        WINHTTP_CALLBACK_STATUS_SECURE_FAILURE if length >= 4 => {
            // SAFETY: for this status `information` points to the flags.
            call.flags
                .store(unsafe { *information.cast() }, Ordering::Relaxed);
            return;
        }
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => Step::Sent,
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Step::Answered,
        // SAFETY: for this status `information` points to a number of four bytes.
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE => Step::Available(unsafe { *information.cast() }),
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => match call.take_back() {
            Some(block) => Step::Read(block, (length as usize).min(BLOCK)),
            None => return,
        },
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: for this status `information` points to a WINHTTP_ASYNC_RESULT.
            Step::Failed(unsafe { (*information.cast::<WINHTTP_ASYNC_RESULT>()).dwError })
        }
        _ => return,
    };
    // Nobody listens any more once the time is up.
    let _ = call.steps.send((call.tag, step));
}

pub struct Address<'a> {
    pub secure: bool,
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
}

/// Each call that starts something returns at once, and the step tells how it went.
pub struct Request {
    handle: Handle,
    /// Has to stay open as long as the request, so it stands behind it.
    _connection: Handle,
    call: Arc<Call>,
}

impl Request {
    /// Nothing is sent yet. `tag` comes back with each step, for whoever has several requests.
    pub fn open(
        session: &Session,
        verb: &str,
        to: &Address<'_>,
        tag: usize,
        steps: &Sender<(usize, Step)>,
    ) -> Result<Self, u32> {
        let (host, path, verb) = (wide(to.host), wide(to.path), wide(verb));
        let secure = if to.secure { WINHTTP_FLAG_SECURE } else { 0 };
        // SAFETY: strings are zero-terminated and outlive the calls; optional pointers are null.
        let (connection, request) = unsafe {
            let connection = handle(WinHttpConnect(session.0.0, host.as_ptr(), to.port, 0))?;
            let request = handle(WinHttpOpenRequest(
                connection.0,
                verb.as_ptr(),
                path.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                secure,
            ))?;
            (connection, request)
        };
        // SAFETY: the context is null so far, which `on_status` ignores.
        let before = unsafe {
            WinHttpSetStatusCallback(
                request.0,
                Some(on_status),
                WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS,
                0,
            )
        };
        // WINHTTP_INVALID_STATUS_CALLBACK. Without the callback nobody would give the count below back.
        if before.is_some_and(|before| before as usize == usize::MAX) {
            return Err(last_code());
        }
        let call = Arc::new(Call {
            tag,
            steps: steps.clone(),
            flags: AtomicU32::new(0),
            lent: AtomicPtr::new(ptr::null_mut()),
        });
        let context = Arc::into_raw(Arc::clone(&call)) as usize;
        // SAFETY: the option has the size of a pointer. From here on `on_status` owns the count and gives
        // it back when the request is closed.
        let taken = done(unsafe {
            WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_CONTEXT_VALUE,
                (&raw const context).cast(),
                size_u32::<usize>(),
            )
        });
        if let Err(code) = taken {
            // SAFETY: `WinHTTP` did not take the count.
            drop(unsafe { Arc::from_raw(context as *const Call) });
            return Err(code);
        }
        Ok(Self {
            handle: request,
            _connection: connection,
            call,
        })
    }

    /// For the options that are a number.
    pub fn set(&self, option: u32, value: u32) -> Result<(), u32> {
        // SAFETY: the number has four bytes, as said.
        done(unsafe { WinHttpSetOption(self.handle.0, option, (&raw const value).cast(), 4) })
    }

    /// One line, such as `Range: bytes=5-`. It goes along when the server sends the request elsewhere.
    pub fn header(&self, line: &str) -> Result<(), u32> {
        let line = wide(line);
        // SAFETY: the string is zero-terminated, which the length of `u32::MAX` says, and is copied.
        done(unsafe {
            WinHttpAddRequestHeaders(
                self.handle.0,
                line.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_ADD,
            )
        })
    }

    /// Ends in `Step::Sent`.
    pub fn send(&self) -> Result<(), u32> {
        let context = Arc::as_ptr(&self.call) as usize;
        // SAFETY: nothing is sent along; the context is the one set in `open`.
        done(unsafe {
            WinHttpSendRequest(self.handle.0, ptr::null(), 0, ptr::null(), 0, 0, context)
        })
    }

    /// Ends in `Step::Answered`.
    pub fn receive(&self) -> Result<(), u32> {
        // SAFETY: the request is open; one that was not sent is an error, no more.
        done(unsafe { WinHttpReceiveResponse(self.handle.0, ptr::null_mut()) })
    }

    /// Ends in `Step::Available`.
    pub fn ask_for_more(&self) -> Result<(), u32> {
        // SAFETY: the request is open; the number comes with the step.
        done(unsafe { WinHttpQueryDataAvailable(self.handle.0, ptr::null_mut()) })
    }

    /// Ends in `Step::Read`, which brings the block back. One read at a time.
    pub fn read(&self, block: Box<Block>, bytes: u32) -> Result<(), u32> {
        let block = Box::into_raw(block);
        let lent = &self.call.lent;
        // With two out there `on_status` could take back the one that is still being written to.
        if lent
            .compare_exchange(ptr::null_mut(), block, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            // SAFETY: made two lines above and lent to nobody.
            drop(unsafe { Box::from_raw(block) });
            return Err(ERROR_BUSY);
        }
        let bytes = bytes.min(size_u32::<Block>());
        // SAFETY: the block has room for `bytes`. It belongs to the call until `on_status` takes it back,
        // and the call outlives the request.
        done(unsafe { WinHttpReadData(self.handle.0, block.cast(), bytes, ptr::null_mut()) })
    }

    /// Known after `Step::Answered`.
    pub fn status(&self) -> Result<u16, u32> {
        let mut status = 0_u32;
        let mut length = size_u32::<u32>();
        // SAFETY: both numbers are ours and the length is that of the first.
        done(unsafe {
            WinHttpQueryHeaders(
                self.handle.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&raw mut status).cast(),
                &raw mut length,
                ptr::null_mut(),
            )
        })?;
        Ok(u16::try_from(status).unwrap_or(0))
    }

    /// A short header of the answer, by its `WINHTTP_QUERY_*` number.
    pub fn answered(&self, header: u32) -> Option<String> {
        let mut text = [0_u16; 128];
        let mut length = size_u32::<[u16; 128]>();
        // SAFETY: the length is that of the buffer in bytes, and a longer header is an error.
        done(unsafe {
            WinHttpQueryHeaders(
                self.handle.0,
                header,
                ptr::null(),
                text.as_mut_ptr().cast(),
                &raw mut length,
                ptr::null_mut(),
            )
        })
        .ok()?;
        String::from_utf16(text.get(..length as usize / 2)?).ok()
    }

    /// `WINHTTP_CALLBACK_STATUS_FLAG_CERT_*`, when a certificate was refused.
    pub fn flags(&self) -> u32 {
        self.call.flags.load(Ordering::Relaxed)
    }
}
