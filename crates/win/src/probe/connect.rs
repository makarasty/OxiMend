//! The checks that send something: to the gateway, a DNS server, a proxy and one web site.

use std::{
    ffi::c_void,
    net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs},
    ptr,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::channel,
    },
    thread,
    time::Duration,
};

use mend_core::probe::{
    Answer,
    network::{Endpoint, Https, Lookup},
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
            GetIpNetEntry2, ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
            MIB_IPNET_ROW2,
        },
    },
    Networking::{
        WinHttp::{
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
            WINHTTP_CALLBACK_FLAG_SECURE_FAILURE, WINHTTP_CALLBACK_STATUS_SECURE_FAILURE,
            WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle,
            WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
            WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetStatusCallback,
            WinHttpSetTimeouts,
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
pub fn neighbour_answers(ip: IpAddr, interface: u32, budget: Budget) -> Option<bool> {
    if let IpAddr::V4(ip) = ip
        && ping(ip, budget.left().min(PING))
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

fn ping(ip: Ipv4Addr, time: Duration) -> bool {
    // SAFETY: takes nothing.
    let handle = unsafe { IcmpCreateFile() };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }
    // Room for one reply and the 8 bytes an ICMP error may add. The reply holds a pointer.
    let mut reply = [0_u64; 16];
    // SAFETY: no data is sent; the size given is that of the reply buffer.
    let replies = unsafe {
        IcmpSendEcho(
            handle,
            u32::from_ne_bytes(ip.octets()),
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

/// Whether anything listens where a proxy setting points.
pub fn endpoint(host: String, port: u16, budget: Budget) -> Endpoint {
    let addresses = (host.as_str(), port).to_socket_addrs();
    let mut answers = Some(false);
    for address in addresses.into_iter().flatten() {
        let left = budget.left().min(CONNECT);
        if left.is_zero() {
            answers = None;
            break;
        }
        if TcpStream::connect_timeout(&address, left).is_ok() {
            answers = Some(true);
            break;
        }
        // A cut attempt proves nothing.
        if left < CONNECT {
            answers = None;
        }
    }
    Endpoint {
        host,
        port,
        answers,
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

/// Keeps why a certificate was refused; the error code alone does not say.
unsafe extern "system" fn secure_failure(
    _handle: *mut c_void,
    context: usize,
    status: u32,
    information: *mut c_void,
    length: u32,
) {
    if status == WINHTTP_CALLBACK_STATUS_SECURE_FAILURE && length >= 4 && context != 0 {
        // SAFETY: `context` is the AtomicU32 of `get_one`, which outlives the request handle, and for
        // this status `information` points to the flags.
        unsafe { (*(context as *const AtomicU32)).store(*information.cast(), Ordering::Relaxed) };
    }
}

/// Asks `SITES` and says how far it got. Any HTTP answer will do; nothing is downloaded.
pub fn get(route: Route, budget: Budget) -> Answer<Https> {
    let (send, answers) = channel();
    for site in SITES {
        let send = send.clone();
        let spawned = thread::Builder::new()
            .name("probe".into())
            .spawn(move || send.send(get_one(site, route, budget)));
        if let Err(error) = spawned {
            return Answer::Failed(format!("no thread: {error}"));
        }
    }
    drop(send);
    // The first fault says more than the last, which is often a mere timeout.
    let mut fault = None;
    for answer in answers {
        if matches!(answer, Answer::Data(Https::Answered(_))) {
            return answer;
        }
        fault.get_or_insert(answer);
    }
    fault.unwrap_or(Answer::Timeout)
}

fn get_one(site: &str, route: Route, budget: Budget) -> Answer<Https> {
    let flags = AtomicU32::new(0);
    match head(site, route, budget, &flags) {
        Ok(status) => Answer::Data(Https::Answered(status)),
        Err(code) => Https::from_error(code, flags.load(Ordering::Relaxed))
            .map_or(Answer::Timeout, Answer::Data),
    }
}

fn head(site: &str, route: Route, budget: Budget, flags: &AtomicU32) -> Result<u16, u32> {
    let access = match route {
        Route::AsConfigured => WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        Route::Direct => WINHTTP_ACCESS_TYPE_NO_PROXY,
    };
    let (host, verb) = (wide(site), wide("HEAD"));
    // SAFETY: strings are zero-terminated and live to the end; optional pointers are null. Handles
    // are dropped in reverse order, so the request closes before `flags` can go away.
    unsafe {
        let session = handle(WinHttpOpen(
            ptr::null(),
            access,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        let left = i32::try_from(millis(budget.left()))
            .unwrap_or(i32::MAX)
            .max(1);
        done(WinHttpSetTimeouts(session.0, left, left, left, left))?;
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
        let stay = WINHTTP_DISABLE_REDIRECTS;
        done(WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&raw const stay).cast(),
            4,
        ))?;
        WinHttpSetStatusCallback(
            request.0,
            Some(secure_failure),
            WINHTTP_CALLBACK_FLAG_SECURE_FAILURE,
            0,
        );
        let context = ptr::from_ref(flags) as usize;
        done(WinHttpSendRequest(
            request.0,
            ptr::null(),
            0,
            ptr::null(),
            0,
            0,
            context,
        ))?;
        done(WinHttpReceiveResponse(request.0, ptr::null_mut()))?;
        let mut status = 0_u32;
        let mut length = size_u32::<u32>();
        done(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&raw mut status).cast(),
            &raw mut length,
            ptr::null_mut(),
        ))?;
        Ok(u16::try_from(status).unwrap_or(0))
    }
}
