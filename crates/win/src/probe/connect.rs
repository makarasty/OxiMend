//! The checks that send something: to the gateway, a DNS server, a proxy and one web site.

use std::{
    ffi::c_void,
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::{Sender, channel},
    },
    time::Duration,
};

use mend_core::probe::{
    Answer,
    network::{Https, Lookup},
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    NetworkManagement::{
        Dns::{
            DNS_ADDR, DNS_ADDR_ARRAY, DNS_QUERY_BYPASS_CACHE, DNS_QUERY_NO_HOSTS_FILE,
            DNS_QUERY_NO_MULTICAST, DNS_QUERY_REQUEST, DNS_QUERY_REQUEST_VERSION1,
            DNS_QUERY_RESULT, DNS_QUERY_RESULTS_VERSION1, DNS_QUERY_TREAT_AS_FQDN, DNS_TYPE_A,
            DnsFree, DnsFreeRecordList, DnsQueryEx,
        },
        IpHelper::{
            GetIpNetEntry2, ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho2Ex,
            MIB_IPNET_ROW2,
        },
    },
    Networking::{
        WinHttp::{
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
            WINHTTP_ASYNC_RESULT, WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS,
            WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING, WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE,
            WINHTTP_CALLBACK_STATUS_REQUEST_ERROR, WINHTTP_CALLBACK_STATUS_SECURE_FAILURE,
            WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE, WINHTTP_DISABLE_REDIRECTS,
            WINHTTP_FLAG_ASYNC, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_CONTEXT_VALUE,
            WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
            WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
            WinHttpQueryHeaders, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
            WinHttpSetStatusCallback,
        },
        WinSock::{
            AF_INET, AF_INET6, NlnsIncomplete, NlnsPermanent, NlnsReachable, NlnsUnreachable,
            SOCKADDR_INET,
        },
    },
};

use super::{Budget, last_code, size_u32, wide};

/// Looked up by the DNS check.
const NAME: &str = "www.microsoft.com";
/// Opened by the HTTPS check, both at once. One silent site must not start a repair of a healthy
/// network: www.microsoft.com kept some requests from a CI runner waiting for 19 seconds.
const SITES: [&str; 2] = ["learn.microsoft.com", "cp.cloudflare.com"];
/// A server that does not depend on the provider: Cloudflare's.
pub const PUBLIC_DNS: IpAddr = IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1));
/// Windows keeps knocking for two seconds before it calls a closed port on this PC closed.
const CONNECT: Duration = Duration::from_millis(2500);
const PING: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Through the proxy the user's programs take, if any.
    AsConfigured,
    /// Past every proxy setting. Works while `AsConfigured` fails: the proxy is the fault.
    Direct,
}

fn millis(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

fn socket_address(ip: IpAddr) -> SOCKADDR_INET {
    let mut address = SOCKADDR_INET::default();
    // Port 0: these APIs know their own port.
    match ip {
        IpAddr::V4(ip) => {
            address.Ipv4.sin_family = AF_INET;
            address.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
        }
        IpAddr::V6(ip) => {
            address.Ipv6.sin6_family = AF_INET6;
            address.Ipv6.sin6_addr.u.Byte = ip.octets();
        }
    }
    address
}

/// Pings a router, then asks Windows whether it answered on the wire: many routers drop pings but
/// none can hide from address resolution. `None` when neither tells.
///
/// `own` is an address of the adapter the router belongs to. Two adapters often name the same router
/// address, and a ping without a source leaves through whichever Windows likes better.
pub fn neighbour_answers(
    ip: IpAddr,
    own: Option<Ipv4Addr>,
    interface: u32,
    budget: Budget,
) -> Option<bool> {
    if let (IpAddr::V4(ip), Some(own)) = (ip, own)
        && ping(own, ip, budget.left().min(PING))
    {
        return Some(true);
    }
    let mut row = MIB_IPNET_ROW2 {
        Address: socket_address(ip),
        InterfaceIndex: interface,
        ..Default::default()
    };
    // SAFETY: the row names an address and an interface and is ours to fill. ResolveIpNetEntry2
    // would be simpler, but it first drops the entry, and a probe changes nothing.
    if unsafe { GetIpNetEntry2(&raw mut row) } != 0 {
        return None;
    }
    if [NlnsReachable, NlnsPermanent].contains(&row.State) {
        Some(true)
    } else if [NlnsUnreachable, NlnsIncomplete].contains(&row.State) {
        Some(false)
    } else {
        None
    }
}

fn ping(from: Ipv4Addr, to: Ipv4Addr, time: Duration) -> bool {
    // SAFETY: takes nothing.
    let handle = unsafe { IcmpCreateFile() };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }
    // Room for one reply, the 8 bytes of an ICMP error and an IO_STATUS_BLOCK. It holds pointers.
    let mut reply = [0_u64; 16];
    // SAFETY: no data is sent; the size given is that of the reply buffer. Without an event and a
    // routine the call returns when it is over.
    let replies = unsafe {
        IcmpSendEcho2Ex(
            handle,
            ptr::null_mut(),
            None,
            ptr::null(),
            u32::from_ne_bytes(from.octets()),
            u32::from_ne_bytes(to.octets()),
            ptr::null(),
            0,
            ptr::null(),
            reply.as_mut_ptr().cast(),
            128,
            millis(time),
        )
    };
    // SAFETY: the handle is ours and closed once.
    unsafe { IcmpCloseHandle(handle) };
    // SAFETY: with at least one reply the buffer starts with an ICMP_ECHO_REPLY.
    replies > 0 && unsafe { (*reply.as_ptr().cast::<ICMP_ECHO_REPLY>()).Status } == 0
}

/// Looks `NAME` up at `server`, or at the servers Windows is set to use.
pub fn ask_dns(server: Option<IpAddr>) -> Answer<Lookup> {
    let name = wide(NAME);
    let mut servers = DNS_ADDR_ARRAY::default();
    if let Some(ip) = server {
        let address = socket_address(ip);
        let mut entry = DNS_ADDR::default();
        // SAFETY: a SOCKADDR_INET has 28 bytes and MaxSa has 32.
        unsafe {
            ptr::copy_nonoverlapping(
                (&raw const address).cast::<i8>(),
                entry.MaxSa.as_mut_ptr(),
                size_of::<SOCKADDR_INET>(),
            );
        }
        servers.MaxCount = 1;
        servers.AddrCount = 1;
        servers.AddrArray = [entry];
    }
    let options = DNS_QUERY_BYPASS_CACHE
        | DNS_QUERY_NO_HOSTS_FILE
        | DNS_QUERY_NO_MULTICAST
        | DNS_QUERY_TREAT_AS_FQDN;
    let request = DNS_QUERY_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        QueryName: name.as_ptr(),
        QueryType: DNS_TYPE_A,
        QueryOptions: u64::from(options),
        pDnsServerList: if server.is_some() {
            &raw mut servers
        } else {
            ptr::null_mut()
        },
        ..Default::default()
    };
    let mut result = DNS_QUERY_RESULT {
        Version: DNS_QUERY_RESULTS_VERSION1,
        ..Default::default()
    };
    // SAFETY: without a callback the call returns when it is done, so everything it points to
    // outlives it.
    let code = unsafe { DnsQueryEx(&raw const request, &raw mut result, ptr::null_mut()) };
    let mut addresses = Vec::new();
    let mut next = result.pQueryRecords;
    // SAFETY: a list from Windows that ends in null; an A record holds the address in its data.
    unsafe {
        while let Some(record) = next.as_ref() {
            next = record.pNext;
            if record.wType == DNS_TYPE_A {
                addresses.push(Ipv4Addr::from(record.Data.A.IpAddress.to_ne_bytes()));
            }
        }
        if !result.pQueryRecords.is_null() {
            DnsFree(result.pQueryRecords.cast::<c_void>(), DnsFreeRecordList);
        }
    }
    if code == 0 {
        return Answer::Data(Lookup::Resolved(addresses));
    }
    Lookup::from_error(code.cast_unsigned()).map_or(Answer::Timeout, Answer::Data)
}

/// Whether anything listens where a proxy setting points. "No" takes a refusal from every address of
/// the host: a name that is not found and silence may be the network's fault.
pub fn listens(host: &str, port: u16, budget: Budget) -> Answer<bool> {
    let addresses = match (host, port).to_socket_addrs() {
        Ok(addresses) => addresses,
        Err(error) => return Answer::Failed(format!("name lookup: {error}")),
    };
    let mut refused = None;
    for address in addresses {
        let left = budget.left().min(CONNECT);
        if left.is_zero() {
            return Answer::Timeout;
        }
        match TcpStream::connect_timeout(&address, left) {
            Ok(_) => return Answer::Data(true),
            Err(error) => {
                let no = error.kind() == ErrorKind::ConnectionRefused;
                refused = Some(no && refused.unwrap_or(true));
            }
        }
    }
    match refused {
        Some(true) => Answer::Data(false),
        _ => Answer::Timeout,
    }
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

/// What `WinHTTP` reports about the request to one of `SITES`, by its place in the list.
enum Step {
    Sent,
    Answered,
    Failed(u32),
}

struct Call {
    site: usize,
    steps: Sender<(usize, Step)>,
    /// Why a certificate was refused; the error code alone does not say.
    flags: AtomicU32,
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
        // SAFETY: the count that `open` gave away. This is the last word about the handle.
        drop(unsafe { Arc::from_raw(call) });
        return;
    }
    // SAFETY: the count that `open` gave away keeps the call alive until the branch above.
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
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: for this status `information` points to a WINHTTP_ASYNC_RESULT.
            Step::Failed(unsafe { (*information.cast::<WINHTTP_ASYNC_RESULT>()).dwError })
        }
        _ => return,
    };
    // Nobody listens any more once the time is up.
    let _ = call.steps.send((call.site, step));
}

/// Asks `SITES` and says how far it got. Any HTTP answer will do; nothing is downloaded. When the
/// time is up the requests are closed, whatever they wait for, so they take no thread and leave
/// none behind.
pub fn get(route: Route, budget: Budget) -> Answer<Https> {
    let access = match route {
        Route::AsConfigured => WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        Route::Direct => WINHTTP_ACCESS_TYPE_NO_PROXY,
    };
    // SAFETY: optional pointers are null.
    let session = handle(unsafe {
        WinHttpOpen(
            ptr::null(),
            access,
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_ASYNC,
        )
    });
    let session = match session {
        Ok(session) => session,
        Err(code) => return Answer::Failed(format!("WinHttpOpen: Windows error {code}")),
    };
    let (steps, news) = channel();
    let calls = [0, 1].map(|site| {
        Arc::new(Call {
            site,
            steps: steps.clone(),
            flags: AtomicU32::new(0),
        })
    });
    let requests = [0, 1].map(|site| {
        open(&session, SITES[site], &calls[site])
            .inspect_err(|&code| drop(steps.send((site, Step::Failed(code)))))
            .ok()
    });
    // The first fault says more than the last, which is often a mere timeout.
    let (mut fault, mut waiting) = (None, [true; 2]);
    while waiting.contains(&true) {
        let Ok((site, step)) = news.recv_timeout(budget.left()) else {
            break;
        };
        let result = match (step, &requests[site]) {
            (Step::Failed(code), _) => Err(code),
            (Step::Sent, Some((request, _))) => {
                // SAFETY: the request is open and was sent.
                done(unsafe { WinHttpReceiveResponse(request.0, ptr::null_mut()) })
            }
            (Step::Answered, Some((request, _))) => match status_of(request) {
                Ok(status) => return Answer::Data(Https::Answered(status)),
                Err(code) => Err(code),
            },
            (_, None) => continue,
        };
        if let Err(code) = result {
            let flags = calls[site].flags.load(Ordering::Relaxed);
            fault.get_or_insert(
                Https::from_error(code, flags).map_or(Answer::Timeout, Answer::Data),
            );
            waiting[site] = false;
        }
    }
    fault.unwrap_or(Answer::Timeout)
}

/// Sends the request. The connection has to stay open as long as the request.
fn open(session: &Handle, site: &str, call: &Arc<Call>) -> Result<(Handle, Handle), u32> {
    let (host, verb) = (wide(site), wide("HEAD"));
    // SAFETY: strings are zero-terminated and outlive the calls; optional pointers are null.
    let (connection, request) = unsafe {
        let connection = handle(WinHttpConnect(session.0, host.as_ptr(), 443, 0))?;
        let request = handle(WinHttpOpenRequest(
            connection.0,
            verb.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        (connection, request)
    };
    let stay = WINHTTP_DISABLE_REDIRECTS;
    // SAFETY: the option is a number of four bytes.
    done(unsafe {
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&raw const stay).cast(),
            4,
        )
    })?;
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
    let context = Arc::into_raw(Arc::clone(call)) as usize;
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
    // SAFETY: nothing is sent along; the context is the one just set.
    done(unsafe { WinHttpSendRequest(request.0, ptr::null(), 0, ptr::null(), 0, 0, context) })?;
    Ok((request, connection))
}

fn status_of(request: &Handle) -> Result<u16, u32> {
    let mut status = 0_u32;
    let mut length = size_u32::<u32>();
    // SAFETY: the headers are there; both numbers are ours and the length is that of the first.
    done(unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&raw mut status).cast(),
            &raw mut length,
            ptr::null_mut(),
        )
    })?;
    Ok(u16::try_from(status).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_ping_leaves_only_from_the_address_given() {
        let here = Ipv4Addr::LOCALHOST;
        assert!(ping(here, here, PING));
        // Reserved for documentation, so no adapter has it.
        assert!(!ping(Ipv4Addr::new(192, 0, 2, 9), here, PING));
    }

    #[test]
    fn only_a_refusal_says_that_nothing_listens() {
        let budget = || Budget {
            until: Instant::now() + Duration::from_secs(10),
            items: 1,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(listens("127.0.0.1", port, budget()), Answer::Data(true));
        drop(listener);
        assert_eq!(listens("127.0.0.1", port, budget()), Answer::Data(false));

        // Nobody answers at an address reserved for documentation.
        let silent = listens("192.0.2.1", 80, budget());
        assert!(silent.data().is_none(), "{silent:?}");
        // The name can never exist (RFC 6761).
        let unknown = listens("oximend.invalid", 80, budget());
        assert!(matches!(unknown, Answer::Failed(_)), "{unknown:?}");
    }
}
