//! The network in steps, and the settings that can break it.

use std::{ffi::c_void, fs::File, io::Read, net::IpAddr, ptr, slice};

use mend_core::probe::{
    Answer, Limits, Refusal,
    network::{
        AdapterDns, AdapterKind, Address, DnsSettings, Endpoint, Gateway, Hosts, Https, Link,
        Lookup, Management, ProxyPolicy, ProxySettings, ServiceProxy, Tunnel, UserProxy,
        adapter_kind, address_kind, is_placeholder_dns, parse_hosts, proxy_endpoints, socket_ip,
    },
};
use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, GlobalFree},
    Management::MobileDeviceManagementRegistration::IsDeviceRegisteredWithManagement,
    NetworkManagement::{
        IpHelper::{
            GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
            GetAdaptersAddresses, GetBestInterfaceEx, GetIfEntry2, IF_TYPE_SOFTWARE_LOOPBACK,
            IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
        },
        Ndis::{IfOperStatusUp, TUNNEL_TYPE_6TO4, TUNNEL_TYPE_ISATAP, TUNNEL_TYPE_TEREDO},
        NetManagement::{
            DSREG_DEVICE_JOIN, NetApiBufferFree, NetFreeAadJoinInformation,
            NetGetAadJoinInformation, NetGetJoinInformation, NetSetupDomainName,
        },
    },
    Networking::{
        WinHttp::{
            WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG,
            WINHTTP_PROXY_INFO, WinHttpGetDefaultProxyConfiguration,
            WinHttpGetIEProxyConfigForCurrentUser,
        },
        WinSock::{AF_INET, AF_UNSPEC, IpDadStateDuplicate, SOCKADDR_IN, SOCKET_ADDRESS},
    },
    System::Environment::ExpandEnvironmentStringsW,
};

pub use super::connect::{PUBLIC_DNS, Route};
use super::{
    Budget, Pending, check, connect,
    devices::{self, Device},
    from_wide, last_error, optional,
    reg::{Key, Root},
    run, start, wide,
};

const TCPIP: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters";
/// A block list has a few megabytes.
const LARGEST_HOSTS: u64 = 16 << 20;

/// The way from the cable to a web site. Read in order: the first bad step is the fault.
pub struct Steps {
    pub link: Answer<Vec<Link>>,
    pub addresses: Answer<Vec<Address>>,
    pub gateways: Answer<Vec<Gateway>>,
    pub system_dns: Answer<Lookup>,
    pub other_dns: Answer<Lookup>,
    pub https: Answer<Https>,
}

pub(super) struct PendingSteps {
    link: Pending<Vec<Link>>,
    addresses: Pending<Vec<Address>>,
    gateways: Pending<Vec<Gateway>>,
    system_dns: Pending<Lookup>,
    other_dns: Pending<Lookup>,
    https: Pending<Https>,
}

pub(super) fn start_steps(limits: Limits) -> PendingSteps {
    PendingSteps {
        link: start(limits, read_link),
        addresses: start(limits, read_addresses),
        gateways: start(limits, read_gateways),
        system_dns: start(limits, |_| connect::ask_dns(None)),
        other_dns: start(limits, |_| connect::ask_dns(Some(PUBLIC_DNS))),
        https: start(limits, |budget| connect::get(Route::AsConfigured, budget)),
    }
}

impl PendingSteps {
    pub fn wait(self) -> Steps {
        Steps {
            link: self.link.wait(),
            addresses: self.addresses.wait(),
            gateways: self.gateways.wait(),
            system_dns: self.system_dns.wait(),
            other_dns: self.other_dns.wait(),
            https: self.https.wait(),
        }
    }
}

pub fn steps(limits: Limits) -> Steps {
    start_steps(limits).wait()
}

/// Every adapter, those included that are disabled or have no driver.
pub fn link(limits: Limits) -> Answer<Vec<Link>> {
    run(limits, read_link)
}

pub fn addresses(limits: Limits) -> Answer<Vec<Address>> {
    run(limits, read_addresses)
}

pub fn gateways(limits: Limits) -> Answer<Vec<Gateway>> {
    run(limits, read_gateways)
}

/// Asks the servers this PC is set to use, past the cache and the hosts file.
pub fn system_dns(limits: Limits) -> Answer<Lookup> {
    run(limits, |_| connect::ask_dns(None))
}

/// Asks one server directly, such as `PUBLIC_DNS` or one from the settings.
pub fn other_dns(limits: Limits, server: IpAddr) -> Answer<Lookup> {
    run(limits, move |_| connect::ask_dns(Some(server)))
}

pub fn https(limits: Limits, route: Route) -> Answer<Https> {
    run(limits, move |budget| connect::get(route, budget))
}

pub fn proxy(limits: Limits) -> Answer<ProxySettings> {
    run(limits, |budget| Answer::Data(read_proxy(budget)))
}

pub fn dns_settings(limits: Limits) -> Answer<DnsSettings> {
    run(limits, read_dns_settings)
}

pub fn tunnels(limits: Limits) -> Answer<Vec<Tunnel>> {
    run(limits, read_tunnels)
}

pub fn hosts(limits: Limits) -> Answer<Hosts> {
    run(limits, read_hosts)
}

pub fn management(limits: Limits) -> Answer<Management> {
    run(limits, |_| {
        Answer::Data(Management {
            domain: read_domain().into(),
            entra: read_entra().into(),
            mobile_device_management: read_mobile_management().into(),
        })
    })
}

struct Adapter {
    name: String,
    description: String,
    guid: String,
    index: u32,
    kind: AdapterKind,
    up: bool,
    /// The address, and whether another device has it too.
    addresses: Vec<(IpAddr, bool)>,
    gateways: Vec<IpAddr>,
    dns: Vec<IpAddr>,
}

fn read_adapters() -> Result<Vec<Adapter>, Refusal> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size = 16 * 1024;
    // The records hold pointers, hence u64.
    let mut buffer: Vec<u64>;
    loop {
        buffer = vec![0; (size as usize).div_ceil(8)];
        // SAFETY: the buffer is aligned and at least `size` bytes.
        let code = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC.into(),
                flags,
                ptr::null(),
                buffer.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        match code {
            // Adapters come and go between two calls.
            ERROR_BUFFER_OVERFLOW => {}
            ERROR_NO_DATA => return Ok(Vec::new()),
            _ => {
                check("GetAdaptersAddresses", code)?;
                break;
            }
        }
    }
    let mut adapters = Vec::new();
    let mut next: *const IP_ADAPTER_ADDRESSES_LH = buffer.as_ptr().cast();
    // SAFETY: Windows filled the buffer with a list that ends in null. Its records, strings and
    // addresses all lie in the buffer, which lives until the end of this function.
    while let Some(record) = unsafe { next.as_ref() } {
        next = record.Next;
        if record.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
            // SAFETY: as above.
            adapters.push(unsafe { read_adapter(record) });
        }
    }
    Ok(adapters)
}

/// Collects one of the address lists that hang on an adapter record.
macro_rules! collect {
    ($first:expr, |$item:ident| $value:expr) => {{
        let mut list = Vec::new();
        let mut next = $first;
        while let Some($item) = next.as_ref() {
            next = $item.Next;
            if let Some(ip) = ip_of(&$item.Address) {
                list.push($value(ip));
            }
        }
        list
    }};
}

/// # Safety
/// `record` was filled by `GetAdaptersAddresses` and its buffer is alive.
unsafe fn read_adapter(record: &IP_ADAPTER_ADDRESSES_LH) -> Adapter {
    // SAFETY: the caller promises a valid record, so its strings are terminated and its lists end.
    unsafe {
        let description = from_wide(record.Description);
        let transition = matches!(
            record.TunnelType,
            TUNNEL_TYPE_6TO4 | TUNNEL_TYPE_ISATAP | TUNNEL_TYPE_TEREDO
        );
        let kind = if transition {
            // Windows' own IPv6 helpers, not a VPN.
            AdapterKind::Other
        } else {
            adapter_kind(record.IfType, is_hardware(record), &description)
        };
        Adapter {
            name: from_wide(record.FriendlyName),
            description,
            guid: ascii(record.AdapterName),
            index: record.Anonymous1.Anonymous.IfIndex,
            kind,
            up: record.OperStatus == IfOperStatusUp,
            addresses: collect!(record.FirstUnicastAddress, |item| |ip| (
                ip,
                item.DadState == IpDadStateDuplicate
            )),
            gateways: collect!(record.FirstGatewayAddress, |item| |ip| ip),
            dns: collect!(record.FirstDnsServerAddress, |item| |ip| ip),
        }
    }
}

/// # Safety
/// `text` is null or a zero-terminated string.
unsafe fn ascii(text: *const u8) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: promised by the caller.
    let text = unsafe { std::ffi::CStr::from_ptr(text.cast()) };
    text.to_string_lossy().into_owned()
}

/// # Safety
/// `address` is null or points to as many bytes as it says.
unsafe fn ip_of(address: &SOCKET_ADDRESS) -> Option<IpAddr> {
    if address.lpSockaddr.is_null() {
        return None;
    }
    let length = usize::try_from(address.iSockaddrLength).ok()?;
    // SAFETY: promised by the caller.
    socket_ip(unsafe { slice::from_raw_parts(address.lpSockaddr.cast(), length) })
}

fn is_hardware(record: &IP_ADAPTER_ADDRESSES_LH) -> bool {
    let mut row = MIB_IF_ROW2 {
        InterfaceLuid: record.Luid,
        ..Default::default()
    };
    // SAFETY: the row names its interface by LUID and is ours to fill.
    let code = unsafe { GetIfEntry2(&raw mut row) };
    // HardwareInterface is the first bit.
    code == 0 && row.InterfaceAndOperStatusFlags._bitfield & 1 == 1
}

/// Cuts a list of adapters' facts at the output limit.
fn cut<T>(mut items: Vec<T>, budget: Budget) -> Answer<Vec<T>> {
    let over = items.len() > budget.items;
    items.truncate(budget.items);
    Answer::list(items, over)
}

fn read_link(budget: Budget) -> Answer<Vec<Link>> {
    let links = read_adapters().and_then(|adapters| {
        let mut links: Vec<_> = adapters
            .into_iter()
            .map(|adapter| Link {
                adapter: adapter.name,
                kind: adapter.kind,
                up: adapter.up,
                problem: None,
            })
            .collect();
        // An adapter that is disabled or lacks a driver is missing above.
        for id in devices::of_class(devices::NETWORK)? {
            let device = Device::find(&id)?;
            if let Some(problem) = device.problem()? {
                links.push(Link {
                    adapter: device.name()?,
                    kind: AdapterKind::Other,
                    up: false,
                    problem: Some(problem),
                });
            }
        }
        Ok(links)
    });
    match links {
        Ok(links) => cut(links, budget),
        Err(refusal) => refusal.into(),
    }
}

fn read_addresses(budget: Budget) -> Answer<Vec<Address>> {
    let adapters = match read_adapters() {
        Ok(adapters) => adapters,
        Err(refusal) => return refusal.into(),
    };
    let addresses = adapters
        .into_iter()
        .filter(|adapter| adapter.up)
        .flat_map(|adapter| {
            adapter
                .addresses
                .into_iter()
                .map(move |(ip, duplicate)| Address {
                    adapter: adapter.name.clone(),
                    ip,
                    kind: address_kind(ip),
                    duplicate,
                })
        })
        .collect();
    cut(addresses, budget)
}

fn read_gateways(budget: Budget) -> Answer<Vec<Gateway>> {
    let adapters = match read_adapters() {
        Ok(adapters) => adapters,
        Err(refusal) => return refusal.into(),
    };
    let mut gateways = Vec::new();
    for adapter in adapters.into_iter().filter(|adapter| adapter.up) {
        for ip in adapter.gateways {
            if gateways.len() == budget.items {
                return Answer::Partial(gateways);
            }
            gateways.push(Gateway {
                adapter: adapter.name.clone(),
                ip,
                answers: connect::neighbour_answers(ip, adapter.index, budget),
            });
        }
    }
    Answer::list(gateways, false)
}

fn read_dns_settings(budget: Budget) -> Answer<DnsSettings> {
    let read = || {
        let mut adapters = Vec::new();
        for adapter in read_adapters()?.into_iter().filter(|adapter| adapter.up) {
            let mut fixed = false;
            for service in ["Tcpip", "Tcpip6"] {
                let path = format!(
                    r"SYSTEM\CurrentControlSet\Services\{service}\Parameters\Interfaces\{}",
                    adapter.guid
                );
                fixed |= text_at(&path, "NameServer")?.is_some();
            }
            adapters.push(AdapterDns {
                adapter: adapter.name,
                servers: adapter
                    .dns
                    .into_iter()
                    .filter(|&ip| !is_placeholder_dns(ip))
                    .collect(),
                fixed,
            });
        }
        Ok(DnsSettings {
            adapters,
            // Both names are those of DnsClient.admx and MS-GPNRPT.
            policy_servers: text_at(
                r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient",
                "NameServer",
            )?,
            policy_rules: rules(
                r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig",
            )?,
            local_rules: rules(
                r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig",
            )?,
        })
    };
    match read() {
        Ok(mut settings) if settings.adapters.len() > budget.items => {
            settings.adapters.truncate(budget.items);
            Answer::Partial(settings)
        }
        result => result.into(),
    }
}

/// A text value of the machine. `None` when the key or the value is missing or blank.
fn text_at(path: &str, name: &str) -> Result<Option<String>, Refusal> {
    let value = optional(Key::open(Root::Machine, path).and_then(|key| key.value(name)))?;
    Ok(value
        .and_then(|value| value.text())
        .filter(|text| !text.trim().is_empty()))
}

fn rules(path: &str) -> Result<u32, Refusal> {
    Ok(optional(Key::open(Root::Machine, path).and_then(|key| key.subkeys()))?.unwrap_or(0))
}

fn read_tunnels(budget: Budget) -> Answer<Vec<Tunnel>> {
    let adapters = match read_adapters() {
        Ok(adapters) => adapters,
        Err(refusal) => return refusal.into(),
    };
    let way_out = best_interface();
    let tunnels = adapters
        .into_iter()
        .filter(|adapter| adapter.kind == AdapterKind::Tunnel)
        .map(|adapter| Tunnel {
            carries_internet: way_out == Some(adapter.index),
            adapter: adapter.name,
            description: adapter.description,
            up: adapter.up,
        })
        .collect();
    cut(tunnels, budget)
}

/// The interface that leads to the internet. Looks at the route table and sends nothing.
fn best_interface() -> Option<u32> {
    let IpAddr::V4(ip) = PUBLIC_DNS else {
        return None;
    };
    let mut target = SOCKADDR_IN {
        sin_family: AF_INET,
        ..Default::default()
    };
    target.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
    let mut index = 0;
    // SAFETY: the address is a full SOCKADDR_IN and `index` is ours.
    let code = unsafe { GetBestInterfaceEx((&raw const target).cast(), &raw mut index) };
    (code == 0).then_some(index)
}

fn read_proxy(budget: Budget) -> ProxySettings {
    let user = read_user_proxy();
    let services = read_service_proxy();
    let policy = read_proxy_policy();
    let mut named = Vec::new();
    if let Ok(user) = &user {
        named.extend(user.server.iter().chain(&user.script).cloned());
    }
    if let Answer::Data(services) = &services {
        named.push(services.server.clone());
    }
    let mut endpoints = proxy_endpoints(&named.join(";"));
    endpoints.truncate(budget.items);
    // Each on its own: a name that takes long to look up must not hide the settings.
    let limits = Limits {
        time: budget.left(),
        items: 1,
    };
    let tries: Vec<_> = endpoints
        .into_iter()
        .map(|(host, port)| {
            let name = host.clone();
            let listens = start(limits, move |budget| connect::listens(&name, port, budget));
            (host, port, listens)
        })
        .collect();
    ProxySettings {
        user: user.into(),
        services,
        policy: policy.into(),
        endpoints: tries
            .into_iter()
            .map(|(host, port, listens)| Endpoint {
                host,
                port,
                answers: listens.wait().data().copied(),
            })
            .collect(),
    }
}

/// Takes over a string that `WinHTTP` allocated. Blank ones count as missing.
///
/// # Safety
/// `text` is null or a string from `WinHTTP` that nobody else frees.
unsafe fn take(text: *mut u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: promised by the caller; the copy is made before the memory is freed.
    unsafe {
        let copy = from_wide(text);
        GlobalFree(text.cast());
        Some(copy).filter(|copy| !copy.trim().is_empty())
    }
}

fn read_user_proxy() -> Result<UserProxy, Refusal> {
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: the struct is ours to fill.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&raw mut config) } == 0 {
        return Err(last_error("WinHttpGetIEProxyConfigForCurrentUser"));
    }
    // SAFETY: the strings are ours after a successful call, and each is taken once.
    unsafe {
        Ok(UserProxy {
            auto_detect: config.fAutoDetect != 0,
            script: take(config.lpszAutoConfigUrl),
            server: take(config.lpszProxy),
            bypass: take(config.lpszProxyBypass),
        })
    }
}

fn read_service_proxy() -> Answer<ServiceProxy> {
    let mut info = WINHTTP_PROXY_INFO::default();
    // SAFETY: the struct is ours to fill.
    if unsafe { WinHttpGetDefaultProxyConfiguration(&raw mut info) } == 0 {
        return last_error("WinHttpGetDefaultProxyConfiguration").into();
    }
    // SAFETY: the strings are ours after a successful call, and each is taken once.
    let (server, bypass) = unsafe { (take(info.lpszProxy), take(info.lpszProxyBypass)) };
    match server {
        Some(server) if info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY => {
            Answer::Data(ServiceProxy { server, bypass })
        }
        _ => Answer::Empty,
    }
}

/// Keys and values as inetres.admx defines them for "Make proxy settings per-machine" and "Prevent
/// changing proxy settings".
fn read_proxy_policy() -> Result<ProxyPolicy, Refusal> {
    let number = |root, path, name| {
        let value = optional(Key::open(root, path).and_then(|key| key.value(name)))?;
        Ok(value.and_then(|value| value.number()))
    };
    let per_user = number(
        Root::Machine,
        r"SOFTWARE\Policies\Microsoft\Windows\CurrentVersion\Internet Settings",
        "ProxySettingsPerUser",
    )?;
    let mut locked = false;
    for root in [Root::Machine, Root::User] {
        let panel = r"SOFTWARE\Policies\Microsoft\Internet Explorer\Control Panel";
        locked |= number(root, panel, "Proxy")? == Some(1);
    }
    Ok(ProxyPolicy {
        machine_wide: per_user == Some(0),
        locked,
    })
}

fn read_hosts(budget: Budget) -> Answer<Hosts> {
    // The folder can be moved in the registry, and malware has done so.
    let folder = match text_at(TCPIP, "DataBasePath") {
        Ok(folder) => folder.unwrap_or_else(|| r"%SystemRoot%\System32\drivers\etc".into()),
        Err(refusal) => return refusal.into(),
    };
    let path = std::path::Path::new(&expand(&folder)).join("hosts");
    let mut text = Vec::new();
    let read =
        File::open(path).and_then(|file| file.take(LARGEST_HOSTS + 1).read_to_end(&mut text));
    match read {
        Ok(size) => parse_hosts(&text, size as u64 > LARGEST_HOSTS, budget.items),
        Err(error) => match error.raw_os_error() {
            Some(code) => Refusal::from_win32("hosts", code.cast_unsigned()).into(),
            None => Answer::Failed(format!("hosts: {error}")),
        },
    }
}

fn expand(text: &str) -> String {
    let source = wide(text);
    let mut buffer = vec![0; 32_768];
    // SAFETY: the source is zero-terminated and the length is that of the buffer.
    let written =
        unsafe { ExpandEnvironmentStringsW(source.as_ptr(), buffer.as_mut_ptr(), 32_768) };
    if written == 0 || written > 32_768 {
        return text.into();
    }
    mend_core::probe::utf16_text(&buffer)
}

fn read_domain() -> Result<bool, Refusal> {
    let (mut name, mut status) = (ptr::null_mut(), 0);
    // SAFETY: null means this PC; both results are ours.
    let code = unsafe { NetGetJoinInformation(ptr::null(), &raw mut name, &raw mut status) };
    check("NetGetJoinInformation", code)?;
    // SAFETY: the name was allocated for us and is not used.
    unsafe { NetApiBufferFree(name.cast::<c_void>()) };
    Ok(status == NetSetupDomainName)
}

fn read_entra() -> Result<bool, Refusal> {
    let mut info = ptr::null_mut();
    // SAFETY: a null tenant means any; `info` is ours.
    let result = unsafe { NetGetAadJoinInformation(ptr::null(), &raw mut info) };
    if result < 0 {
        return Err(Refusal::from_hresult("NetGetAadJoinInformation", result));
    }
    // SAFETY: null when not joined, else a struct that is freed once, below.
    let Some(joined) = (unsafe { info.as_ref() }) else {
        return Ok(false);
    };
    let company = joined.joinType == DSREG_DEVICE_JOIN;
    // SAFETY: as above.
    unsafe { NetFreeAadJoinInformation(info) };
    Ok(company)
}

fn read_mobile_management() -> Result<bool, Refusal> {
    let mut registered = 0;
    // SAFETY: the account name is not asked for, so its buffer may be null.
    let result =
        unsafe { IsDeviceRegisteredWithManagement(&raw mut registered, 0, ptr::null_mut()) };
    if result < 0 {
        return Err(Refusal::from_hresult(
            "IsDeviceRegisteredWithManagement",
            result,
        ));
    }
    Ok(registered != 0)
}
