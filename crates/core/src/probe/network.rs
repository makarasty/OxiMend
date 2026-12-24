//! Network steps and settings: their shapes, the parsing, and who a setting came from.

use std::net::{IpAddr, Ipv4Addr};

use serde::{Deserialize, Serialize};

use super::Answer;
use crate::hosts::lines;

/// Opened by the HTTPS check, both at once. One silent site must not start a repair of a healthy
/// network: www.microsoft.com kept some requests from a CI runner waiting for 19 seconds.
pub const SITES: [&str; 2] = ["learn.microsoft.com", "cp.cloudflare.com"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    Ethernet,
    Wifi,
    Cellular,
    /// A line to the provider that the user dials: `PPPoE`, a modem, ISDN.
    DialUp,
    /// A VPN or TUN adapter.
    Tunnel,
    /// A dialled line, and Windows does not say whether to a provider or a VPN.
    Ppp,
    /// Made by software for something else, such as virtual machines.
    Virtual,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub adapter: String,
    /// Its interface GUID in braces, as `Target` names it. Missing for one that Windows does not run.
    pub guid: Option<String>,
    pub kind: AdapterKind,
    pub up: bool,
    /// Device Manager code, such as 22 for a disabled adapter.
    pub problem: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub adapter: String,
    pub ip: IpAddr,
    pub kind: AddressKind,
    /// Another device on the network has the same address.
    pub duplicate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressKind {
    /// `169.254.x.x`: no DHCP server answered.
    SelfAssigned,
    /// `fe80::`: every IPv6 adapter has one, it says nothing about the network.
    LinkLocal,
    Loopback,
    Private,
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gateway {
    pub adapter: String,
    pub ip: IpAddr,
    /// `None` when Windows cannot say: some routers ignore pings.
    pub answers: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lookup {
    Resolved(Vec<Ipv4Addr>),
    /// The server answered that there is no such name.
    NoSuchName,
    /// No DNS server is set at all.
    NoServers,
    Failed(u32),
}

impl Lookup {
    /// `code` as `DnsQueryEx` returns it. `None` when no server answered in time.
    pub fn from_error(code: u32) -> Option<Self> {
        match code {
            // ERROR_TIMEOUT
            1460 => None,
            // DNS_ERROR_RCODE_NAME_ERROR
            9003 => Some(Self::NoSuchName),
            // DNS_ERROR_NO_DNS_SERVERS
            9852 => Some(Self::NoServers),
            _ => Some(Self::Failed(code)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Https {
    /// Something answered. 407 comes from a proxy that wants a password.
    Answered(u16),
    NameNotResolved,
    CannotConnect,
    ProxyScriptFailed,
    Certificate(CertificateFault),
    Failed(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertificateFault {
    /// Out of its dates. On a site known to be fine, the PC clock is wrong.
    Date,
    /// Issued for another name: a sign-in page or a filter answers instead of the site.
    Name,
    /// Issued by nobody this PC trusts.
    Issuer,
    Other,
}

impl Https {
    /// `code` is a `WinHTTP` error, `flags` what the secure-failure callback reported.
    /// `None` when time ran out.
    pub fn from_error(code: u32, flags: u32) -> Option<Self> {
        Some(match code {
            // ERROR_WINHTTP_TIMEOUT
            12002 => return None,
            // ERROR_WINHTTP_NAME_NOT_RESOLVED
            12007 => Self::NameNotResolved,
            // ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_CONNECTION_ERROR
            12029 | 12030 => Self::CannotConnect,
            // ERROR_WINHTTP_BAD_AUTO_PROXY_SCRIPT, ERROR_WINHTTP_UNABLE_TO_DOWNLOAD_SCRIPT
            12166 | 12167 => Self::ProxyScriptFailed,
            // ERROR_WINHTTP_SECURE_FAILURE; the flags are WINHTTP_CALLBACK_STATUS_FLAG_CERT_*.
            12175 => Self::Certificate(if flags & 0x20 != 0 {
                CertificateFault::Date
            } else if flags & 0x10 != 0 {
                CertificateFault::Name
            } else if flags & 0x08 != 0 {
                CertificateFault::Issuer
            } else {
                CertificateFault::Other
            }),
            _ => Self::Failed(code),
        })
    }
}

/// How far this PC gets, as Windows itself sees it. A hint: a captive portal may also show as `Local`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Connectivity {
    Unknown,
    None,
    Local,
    Internet,
    /// Only up to a page where the person has to sign in: a hotel, a café.
    Constrained,
}

impl Connectivity {
    /// `level` is one of `NetworkConnectivityLevelHint*`.
    pub fn from_level(level: i32) -> Self {
        match level {
            1 => Self::None,
            2 => Self::Local,
            3 => Self::Internet,
            4 => Self::Constrained,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySettings {
    /// What browsers and most programs of this user take.
    pub user: Answer<UserProxy>,
    /// What Windows services take. `Empty` means they connect directly.
    pub services: Answer<ServiceProxy>,
    pub policy: Answer<ProxyPolicy>,
    /// Every server and script host named above, tried once.
    pub endpoints: Vec<Endpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProxy {
    pub auto_detect: bool,
    pub script: Option<String>,
    pub server: Option<String>,
    pub bypass: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceProxy {
    pub server: String,
    pub bypass: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyPolicy {
    /// One proxy for the whole PC, set by an administrator.
    pub machine_wide: bool,
    /// The user may not change the proxy.
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// `Some(false)` only when every address refused the connection. A name that is not found and
    /// silence prove nothing: `None`.
    pub answers: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsSettings {
    pub adapters: Vec<AdapterDns>,
    /// Servers forced by company policy.
    pub policy_servers: Option<String>,
    /// Rules that send some names to other servers. VPN programs add the local ones.
    pub policy_rules: u32,
    pub local_rules: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterDns {
    pub adapter: String,
    pub servers: Vec<IpAddr>,
    /// Typed in or written by a program, not handed out by the network.
    pub fixed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tunnel {
    pub adapter: String,
    pub description: String,
    /// `Tunnel` for a known VPN. Any other kind is an adapter made by software that may be one.
    pub kind: AdapterKind,
    pub up: bool,
    /// Internet traffic leaves through it.
    pub carries_internet: bool,
    /// It names DNS servers.
    pub has_dns: bool,
}

impl Tunnel {
    /// Whether the adapter belongs in the list of tunnels. VPN programs are too many to know them
    /// all by name, so an unknown adapter without hardware counts when traffic or names go its way.
    pub fn is_suspect(&self, hardware: bool) -> bool {
        match self.kind {
            AdapterKind::Tunnel | AdapterKind::Ppp => true,
            AdapterKind::DialUp | AdapterKind::Cellular => false,
            _ => !hardware && self.up && (self.carries_internet || self.has_dns),
        }
    }
}

/// Who runs this PC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Management {
    pub domain: Answer<bool>,
    /// Joined to a company's Entra directory. A work account merely added to Windows does not count.
    pub entra: Answer<bool>,
    pub mobile_device_management: Answer<bool>,
}

impl Management {
    /// `None` when a source refused and none of the others said yes.
    pub fn managed(&self) -> Option<bool> {
        let sources = [&self.domain, &self.entra, &self.mobile_device_management];
        if sources.iter().any(|source| source.data() == Some(&true)) {
            return Some(true);
        }
        sources
            .iter()
            .all(|source| source.data().is_some())
            .then_some(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosts {
    pub entries: Vec<HostsEntry>,
    /// Lines that are neither an entry nor a comment. Many of them mean a damaged file.
    pub unreadable_lines: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostsEntry {
    /// Counted as in `Target::HostsLine`.
    pub line: u32,
    pub address: IpAddr,
    pub names: Vec<String>,
}

impl HostsEntry {
    pub fn is_for(&self, site: &str) -> bool {
        let mut names = self.names.iter();
        names.any(|name| name.trim_end_matches('.').eq_ignore_ascii_case(site))
    }

    /// Sends its names nowhere, as ad blocking lists do.
    pub fn blocks(&self) -> bool {
        self.address.is_loopback() || self.address.is_unspecified()
    }
}

/// Where a setting came from. A repair may remove a `Leftover` and has to ask about the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Handed out by the network.
    Automatic,
    Policy,
    /// In use: what it points to answers.
    OnPurpose,
    /// Points to a program on this PC that is not running.
    Leftover,
    Unclear,
}

/// `setting` is a proxy server list or a script address from `settings`.
pub fn proxy_origin(setting: &str, settings: &ProxySettings, managed: Option<bool>) -> Origin {
    let Some(policy) = settings.policy.data() else {
        return Origin::Unclear;
    };
    if policy.machine_wide || policy.locked {
        return Origin::Policy;
    }
    let (named, understood) = proxy_endpoints(setting);
    let tried: Vec<&Endpoint> = settings
        .endpoints
        .iter()
        .filter(|tried| named.contains(&(tried.host.clone(), tried.port)))
        .collect();
    if tried.iter().any(|endpoint| endpoint.answers == Some(true)) {
        return Origin::OnPurpose;
    }
    let dead = understood
        && !tried.is_empty()
        && tried.len() == named.len()
        && tried
            .iter()
            .all(|endpoint| endpoint.answers == Some(false) && is_this_pc(&endpoint.host));
    // A silent proxy elsewhere may be the office one, seen from home.
    if dead && managed == Some(false) {
        Origin::Leftover
    } else {
        Origin::Unclear
    }
}

/// `answers` says whether any of the adapter's servers replied to a question of its own.
pub fn dns_origin(
    adapter: &AdapterDns,
    settings: &DnsSettings,
    managed: Option<bool>,
    answers: Option<bool>,
) -> Origin {
    if settings.policy_servers.is_some() {
        return Origin::Policy;
    }
    if !adapter.fixed {
        return Origin::Automatic;
    }
    let local = !adapter.servers.is_empty() && adapter.servers.iter().all(IpAddr::is_loopback);
    match answers {
        Some(true) => Origin::OnPurpose,
        Some(false) if local && managed == Some(false) => Origin::Leftover,
        _ => Origin::Unclear,
    }
}

/// A tunnel is up only while its program or Windows holds it open, so an open one is in use. One
/// that is down may belong to an installed VPN that is not connected: nothing tells it from a
/// leftover, so it is never called one. Of any other adapter nobody knows what it is for.
pub fn tunnel_origin(tunnel: &Tunnel) -> Origin {
    if tunnel.up && tunnel.kind == AdapterKind::Tunnel {
        Origin::OnPurpose
    } else {
        Origin::Unclear
    }
}

/// Descriptions of the adapters VPN clients install as an Ethernet card. No real card bears these
/// words, so they count whatever the hardware flag says.
const VPN_CLIENTS: [&str; 18] = [
    "vpn",
    "wireguard",
    "zerotier",
    "cisco anyconnect",
    "cisco secure client",
    // Palo Alto GlobalProtect
    "pangp",
    "globalprotect",
    // FortiClient
    "fortinet",
    // Ivanti, once Pulse Secure, once Juniper
    "juniper network",
    "pulse secure",
    "ivanti",
    "check point virtual",
    "sonicwall",
    "citrix virtual",
    "f5 networks",
    "zscaler",
    "hamachi",
    "tap-windows",
];

/// `interface` is an `IF_TYPE_*` number, `hardware` the flag Windows keeps for real devices, `dialled`
/// the device type of the dial-up connection behind the adapter, one of `RASDT_*`.
pub fn adapter_kind(
    interface: u32,
    hardware: bool,
    description: &str,
    dialled: Option<&str>,
) -> AdapterKind {
    let description = description.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| description.contains(word));
    match interface {
        // PPP: a VPN of Windows' own and a PPPoE line look the same here.
        23 => match dialled.map(str::to_ascii_lowercase).as_deref() {
            Some("vpn") => AdapterKind::Tunnel,
            Some("pppoe" | "modem" | "isdn") => AdapterKind::DialUp,
            _ => AdapterKind::Ppp,
        },
        // PROP_VIRTUAL, TUNNEL
        53 | 131 => AdapterKind::Tunnel,
        6 | 71 if has(&VPN_CLIENTS) => AdapterKind::Tunnel,
        6 if hardware => AdapterKind::Ethernet,
        71 if hardware => AdapterKind::Wifi,
        // WWANPP, WWANPP2
        243 | 244 => AdapterKind::Cellular,
        // Too short to trust on a real card.
        6 | 71 if has(&["tap-", "tap ", "tun"]) => AdapterKind::Tunnel,
        6 | 71 => AdapterKind::Virtual,
        _ => AdapterKind::Other,
    }
}

pub fn address_kind(ip: IpAddr) -> AddressKind {
    match ip {
        _ if ip.is_loopback() => AddressKind::Loopback,
        IpAddr::V4(ip) if ip.is_link_local() => AddressKind::SelfAssigned,
        IpAddr::V6(ip) if ip.is_unicast_link_local() => AddressKind::LinkLocal,
        IpAddr::V6(ip) if ip.is_unique_local() => AddressKind::Private,
        // 100.64.0.0/10 is shared by the customers of a provider.
        IpAddr::V4(ip)
            if ip.is_private() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64) =>
        {
            AddressKind::Private
        }
        _ => AddressKind::Public,
    }
}

/// Windows lists `fec0:0:0:ffff::1` to `::3` for an adapter that has no IPv6 DNS server.
pub fn is_placeholder_dns(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(ip) if ip.segments()[..4] == [0xfec0, 0, 0, 0xffff])
}

/// The address inside a `SOCKADDR`.
pub fn socket_ip(sockaddr: &[u8]) -> Option<IpAddr> {
    let family = u16::from_le_bytes(sockaddr.get(..2)?.try_into().ok()?);
    match family {
        // AF_INET, AF_INET6
        2 => Some(<[u8; 4]>::try_from(sockaddr.get(4..8)?).ok()?.into()),
        23 => Some(<[u8; 16]>::try_from(sockaddr.get(8..24)?).ok()?.into()),
        _ => None,
    }
}

fn is_this_pc(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Host and port of every server in a proxy setting, such as `http=127.0.0.1:8080;https=proxy:3128`,
/// or of the host a script comes from, and whether every part of the setting was understood.
pub fn proxy_endpoints(setting: &str) -> (Vec<(String, u16)>, bool) {
    let (mut endpoints, mut understood) = (Vec::new(), true);
    let parts = setting.split(|c: char| c == ';' || c.is_whitespace());
    for part in parts.filter(|part| !part.is_empty()) {
        match proxy_endpoint(part) {
            Some(endpoint) if endpoints.contains(&endpoint) => {}
            Some(endpoint) => endpoints.push(endpoint),
            None => understood = false,
        }
    }
    (endpoints, understood)
}

fn proxy_endpoint(text: &str) -> Option<(String, u16)> {
    let (mut port, mut rest) = (80, text);
    if let Some((protocol, address)) = rest.split_once('=')
        && !protocol.contains(['/', ':', '?'])
    {
        port = if protocol.eq_ignore_ascii_case("socks") {
            1080
        } else {
            80
        };
        rest = address;
    }
    if let Some((scheme, address)) = rest.split_once("://") {
        match scheme.to_ascii_lowercase().as_str() {
            "http" => {}
            "https" => port = 443,
            scheme if scheme.starts_with("socks") => port = 1080,
            _ => return None,
        }
        rest = address;
    }
    let address = rest.split(['/', '?']).next()?;
    let (host, given) = if let Some(v6) = address.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        let given = match after {
            "" => None,
            port => Some(port.strip_prefix(':')?),
        };
        (host, given)
    } else {
        match address.split_once(':') {
            Some((host, given)) => (host, Some(given)),
            None => (address, None),
        }
    };
    if let Some(given) = given {
        port = given.parse().ok()?;
    }
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), port))
}

/// Reads the text of a hosts file. `cut` says that `text` is only its beginning.
pub fn parse_hosts(text: &[u8], cut: bool, most: usize) -> Answer<Hosts> {
    let mut hosts = Hosts {
        entries: Vec::new(),
        unreadable_lines: 0,
    };
    let text = if cut {
        // The last line may be half a line.
        let end = text.iter().rposition(|&byte| byte == b'\n').unwrap_or(0);
        &text[..end]
    } else {
        text
    };
    for (line, span) in (0..).zip(lines(text)) {
        let raw = String::from_utf8_lossy(&text[span]);
        let content = raw.split('#').next();
        let mut words = content.unwrap_or_default().split_whitespace();
        let Some(address) = words.next() else {
            continue;
        };
        let names: Vec<String> = words.map(Into::into).collect();
        match address.parse() {
            Ok(address) if !names.is_empty() => {
                if hosts.entries.len() == most {
                    return Answer::Partial(hosts);
                }
                hosts.entries.push(HostsEntry {
                    line,
                    address,
                    names,
                });
            }
            _ => hosts.unreadable_lines += 1,
        }
    }
    if cut {
        Answer::Partial(hosts)
    } else if hosts.entries.is_empty() && hosts.unreadable_lines == 0 {
        Answer::Empty
    } else {
        Answer::Data(hosts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::tests::noise;

    fn settings(policy: Answer<ProxyPolicy>, tried: &[(&str, u16, Option<bool>)]) -> ProxySettings {
        ProxySettings {
            user: Answer::Empty,
            services: Answer::Empty,
            policy,
            endpoints: tried
                .iter()
                .map(|&(host, port, answers)| Endpoint {
                    host: host.into(),
                    port,
                    answers,
                })
                .collect(),
        }
    }

    const FREE: Answer<ProxyPolicy> = Answer::Data(ProxyPolicy {
        machine_wide: false,
        locked: false,
    });

    #[test]
    fn a_dead_local_proxy_is_a_leftover_and_nothing_else_is() {
        let dead = [("127.0.0.1", 8080, Some(false))];
        let origin = |policy, tried: &[_], managed| {
            proxy_origin("127.0.0.1:8080", &settings(policy, tried), managed)
        };
        assert_eq!(origin(FREE, &dead, Some(false)), Origin::Leftover);
        assert_eq!(origin(FREE, &dead, Some(true)), Origin::Unclear);
        assert_eq!(origin(FREE, &dead, None), Origin::Unclear);
        assert_eq!(
            origin(Answer::AccessDenied, &dead, Some(false)),
            Origin::Unclear
        );
        assert_eq!(origin(FREE, &[], Some(false)), Origin::Unclear);
        let untried = [("127.0.0.1", 8080, None)];
        assert_eq!(origin(FREE, &untried, Some(false)), Origin::Unclear);
        let alive = [("127.0.0.1", 8080, Some(true))];
        assert_eq!(origin(FREE, &alive, Some(false)), Origin::OnPurpose);
        for (machine_wide, locked) in [(true, false), (false, true)] {
            let policy = Answer::Data(ProxyPolicy {
                machine_wide,
                locked,
            });
            assert_eq!(origin(policy, &dead, Some(false)), Origin::Policy);
        }
    }

    #[test]
    fn a_silent_proxy_elsewhere_is_not_a_leftover() {
        let tried = settings(FREE, &[("proxy.example.com", 3128, Some(false))]);
        assert_eq!(
            proxy_origin("proxy.example.com:3128", &tried, Some(false)),
            Origin::Unclear
        );
        let mixed = settings(
            FREE,
            &[
                ("127.0.0.1", 1, Some(false)),
                ("proxy.example.com", 2, Some(false)),
            ],
        );
        assert_eq!(
            proxy_origin(
                "http=127.0.0.1:1;https=proxy.example.com:2",
                &mixed,
                Some(false)
            ),
            Origin::Unclear
        );
    }

    #[test]
    fn a_setting_not_fully_understood_is_not_a_leftover() {
        let tried = settings(FREE, &[("127.0.0.1", 1, Some(false))]);
        for (setting, origin) in [
            ("http=127.0.0.1:1", Origin::Leftover),
            ("http=127.0.0.1:1;https=proxy:99999", Origin::Unclear),
            ("http=127.0.0.1:1 file:///c:/proxy.pac", Origin::Unclear),
            // Understood, but cut from the list that was tried.
            ("http=127.0.0.1:1;https=127.0.0.1:2", Origin::Unclear),
        ] {
            assert_eq!(
                proxy_origin(setting, &tried, Some(false)),
                origin,
                "{setting}"
            );
        }
    }

    #[test]
    fn a_tunnel_is_known_or_at_least_unclear() {
        let adapter = |kind, up, carries_internet, has_dns| Tunnel {
            adapter: "Ethernet 3".into(),
            description: String::new(),
            kind,
            up,
            carries_internet,
            has_dns,
        };
        let known = adapter(AdapterKind::Tunnel, true, false, false);
        assert!(known.is_suspect(true));
        assert_eq!(tunnel_origin(&known), Origin::OnPurpose);
        let closed = adapter(AdapterKind::Tunnel, false, false, false);
        assert!(closed.is_suspect(false));
        assert_eq!(tunnel_origin(&closed), Origin::Unclear);

        for (up, internet, dns, suspect) in [
            (true, true, false, true),
            (true, false, true, true),
            (true, false, false, false),
            (false, true, true, false),
        ] {
            let unknown = adapter(AdapterKind::Virtual, up, internet, dns);
            assert_eq!(unknown.is_suspect(false), suspect, "{unknown:?}");
            assert_eq!(tunnel_origin(&unknown), Origin::Unclear);
        }
        assert!(!adapter(AdapterKind::Ethernet, true, true, true).is_suspect(true));

        // A provider's line is no tunnel, and a line of unknown use is not called a VPN.
        assert!(!adapter(AdapterKind::DialUp, true, true, true).is_suspect(false));
        let line = adapter(AdapterKind::Ppp, true, true, true);
        assert!(line.is_suspect(false));
        assert_eq!(tunnel_origin(&line), Origin::Unclear);
    }

    #[test]
    fn dns_servers_are_judged_the_same_way() {
        let adapter = |fixed, ip: &str| AdapterDns {
            adapter: "Ethernet".into(),
            servers: vec![ip.parse().unwrap()],
            fixed,
        };
        let mut all = DnsSettings {
            adapters: vec![],
            policy_servers: None,
            policy_rules: 0,
            local_rules: 0,
        };
        let local = adapter(true, "127.0.0.1");
        let public = adapter(true, "192.0.2.1");
        assert_eq!(
            dns_origin(&local, &all, Some(false), Some(false)),
            Origin::Leftover
        );
        assert_eq!(dns_origin(&local, &all, None, Some(false)), Origin::Unclear);
        assert_eq!(dns_origin(&local, &all, Some(false), None), Origin::Unclear);
        assert_eq!(
            dns_origin(&public, &all, Some(false), Some(false)),
            Origin::Unclear
        );
        assert_eq!(
            dns_origin(&public, &all, Some(false), Some(true)),
            Origin::OnPurpose
        );
        let handed_out = adapter(false, "192.0.2.1");
        assert_eq!(dns_origin(&handed_out, &all, None, None), Origin::Automatic);
        all.policy_servers = Some("192.0.2.2".into());
        assert_eq!(dns_origin(&handed_out, &all, None, None), Origin::Policy);
    }

    #[test]
    fn management_is_unknown_until_every_source_says_no() {
        let pc = |domain, entra| Management {
            domain,
            entra,
            mobile_device_management: Answer::Data(false),
        };
        assert_eq!(
            pc(Answer::Data(false), Answer::Data(false)).managed(),
            Some(false)
        );
        assert_eq!(
            pc(Answer::AccessDenied, Answer::Data(true)).managed(),
            Some(true)
        );
        assert_eq!(pc(Answer::Timeout, Answer::Data(false)).managed(), None);
    }

    #[test]
    fn proxy_settings_name_their_servers() {
        let cases: [(&str, &[(&str, u16)]); 9] = [
            ("127.0.0.1:8080", &[("127.0.0.1", 8080)]),
            ("Proxy", &[("proxy", 80)]),
            (
                "http=a:1;https=b:2;socks=c",
                &[("a", 1), ("b", 2), ("c", 1080)],
            ),
            ("http=a:1;https=a:1", &[("a", 1)]),
            ("socks=socks5://a", &[("a", 1080)]),
            ("[::1]:3128", &[("::1", 3128)]),
            ("http://127.0.0.1:1080/pac?t=1", &[("127.0.0.1", 1080)]),
            ("https://pac.example.com/x=y", &[("pac.example.com", 443)]),
            (" ; ", &[]),
        ];
        for (setting, want) in cases {
            let (got, understood) = proxy_endpoints(setting);
            assert!(understood, "{setting}");
            let got: Vec<_> = got
                .iter()
                .map(|(host, port)| (host.as_str(), *port))
                .collect();
            assert_eq!(got, want, "{setting}");
        }
        for odd in [
            "file:///c:/proxy.pac",
            "a:99999",
            "http=",
            "[::1",
            "[::1]8080",
            "[::1]:",
        ] {
            assert_eq!(proxy_endpoints(odd), (vec![], false), "{odd}");
        }
        assert_eq!(
            proxy_endpoints("a:99999;b:2"),
            (vec![("b".into(), 2)], false)
        );
    }

    #[test]
    fn addresses_have_a_kind() {
        let cases = [
            ("169.254.10.20", AddressKind::SelfAssigned),
            ("fe80::1", AddressKind::LinkLocal),
            ("127.0.0.1", AddressKind::Loopback),
            ("::1", AddressKind::Loopback),
            ("10.0.0.1", AddressKind::Private),
            ("172.31.0.1", AddressKind::Private),
            ("172.32.0.1", AddressKind::Public),
            ("100.64.0.1", AddressKind::Private),
            ("100.128.0.1", AddressKind::Public),
            ("fd00::1", AddressKind::Private),
            ("2001:db8::1", AddressKind::Public),
        ];
        for (ip, kind) in cases {
            assert_eq!(address_kind(ip.parse().unwrap()), kind, "{ip}");
        }
        assert!(is_placeholder_dns("fec0:0:0:ffff::2".parse().unwrap()));
        assert!(!is_placeholder_dns("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn adapters_are_told_apart() {
        let cases = [
            (6, true, "Some Ethernet Controller", AdapterKind::Ethernet),
            (71, true, "Some Wireless Card", AdapterKind::Wifi),
            (6, false, "TAP-Windows Adapter V9", AdapterKind::Tunnel),
            (53, false, "Some Tunnel", AdapterKind::Tunnel),
            (
                6,
                true,
                "PANGP Virtual Ethernet Adapter",
                AdapterKind::Tunnel,
            ),
            (
                6,
                true,
                "Cisco AnyConnect Secure Mobility Client Virtual Miniport Adapter for Windows x64",
                AdapterKind::Tunnel,
            ),
            (
                6,
                false,
                "Fortinet Virtual Ethernet Adapter (NDIS 6.30)",
                AdapterKind::Tunnel,
            ),
            (
                6,
                false,
                "Juniper Networks Virtual Adapter",
                AdapterKind::Tunnel,
            ),
            // The short words count only without hardware.
            (6, true, "Fortuna Ethernet Card", AdapterKind::Ethernet),
            (
                6,
                false,
                "Hyper-V Virtual Ethernet Adapter",
                AdapterKind::Virtual,
            ),
            (243, true, "Modem", AdapterKind::Cellular),
            (1, false, "", AdapterKind::Other),
        ];
        for (interface, hardware, description, kind) in cases {
            assert_eq!(
                adapter_kind(interface, hardware, description, None),
                kind,
                "{description}"
            );
        }
        for (dialled, kind) in [
            (Some("vpn"), AdapterKind::Tunnel),
            (Some("PPPoE"), AdapterKind::DialUp),
            (Some("modem"), AdapterKind::DialUp),
            (Some("GENERIC"), AdapterKind::Ppp),
            (None, AdapterKind::Ppp),
        ] {
            assert_eq!(adapter_kind(23, false, "Line", dialled), kind);
        }
    }

    #[test]
    fn socket_addresses_are_read_or_refused() {
        let v4 = [2, 0, 0, 53, 192, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(socket_ip(&v4), Some("192.0.2.1".parse().unwrap()));
        assert_eq!(socket_ip(&v4[..7]), None);
        let mut v6 = [0; 28];
        v6[0] = 23;
        v6[23] = 1;
        assert_eq!(socket_ip(&v6), Some("::1".parse().unwrap()));
        assert_eq!(socket_ip(&v6[..23]), None);
        for bytes in noise(32) {
            let _ = socket_ip(&bytes);
        }
    }

    #[test]
    fn hosts_entries_keep_their_line_and_bad_lines_are_counted() {
        let text = b"\xEF\xBB\xBF# comment\r\n\r\n127.0.0.1 localhost # note\r\n0.0.0.0\tads.example.com b\r\n\
            192.0.2.7 shop.example.com\r\nnot-an-address x\r\n192.0.2.8\r\n";
        let Answer::Data(hosts) = parse_hosts(text, false, 10) else {
            panic!("no data");
        };
        let lines: Vec<_> = hosts.entries.iter().map(|e| (e.line, e.blocks())).collect();
        assert_eq!(lines, [(2, true), (3, true), (4, false)]);
        assert_eq!(hosts.entries[1].names, ["ads.example.com", "b"]);
        assert_eq!(hosts.unreadable_lines, 2);
    }

    #[test]
    fn a_cut_hosts_file_is_partial_and_a_quiet_one_empty() {
        assert_eq!(parse_hosts(b"# only comments\n", false, 10), Answer::Empty);
        assert_eq!(parse_hosts(b"", false, 10), Answer::Empty);
        let two = b"192.0.2.1 a\n192.0.2.2 b\n";
        assert_eq!(parse_hosts(two, false, 1).status(), "partial");
        assert_eq!(parse_hosts(two, false, 2).status(), "data");
        let Answer::Partial(cut) = parse_hosts(b"192.0.2.1 a\n192.0.2.2 long-na", true, 10) else {
            panic!("a cut file must be partial");
        };
        assert_eq!(cut.entries.len(), 1);
        assert_eq!(parse_hosts(b"", true, 10).status(), "partial");
    }

    #[test]
    fn no_text_breaks_the_parsers() {
        for bytes in noise(200) {
            let answer = parse_hosts(&bytes, bytes.len() % 2 == 0, 3);
            assert!(answer.data().is_none_or(|hosts| hosts.entries.len() <= 3));
            let _ = proxy_endpoints(&String::from_utf8_lossy(&bytes));
        }
        let alphabet = b"a:/=;[]1 .#\n";
        for bytes in noise(40) {
            let text: Vec<u8> = bytes
                .iter()
                .map(|&byte| alphabet[usize::from(byte) % alphabet.len()])
                .collect();
            let _ = parse_hosts(&text, false, 3);
            let _ = proxy_endpoints(&String::from_utf8_lossy(&text));
        }
    }

    #[test]
    fn errors_of_the_checks_keep_their_meaning() {
        assert_eq!(Lookup::from_error(1460), None);
        assert_eq!(Lookup::from_error(9003), Some(Lookup::NoSuchName));
        assert_eq!(Lookup::from_error(9002), Some(Lookup::Failed(9002)));
        assert_eq!(Https::from_error(12002, 0), None);
        assert_eq!(
            Https::from_error(12175, 0x28),
            Some(Https::Certificate(CertificateFault::Date))
        );
        assert_eq!(
            Https::from_error(12175, 0),
            Some(Https::Certificate(CertificateFault::Other))
        );
        assert_eq!(Https::from_error(12029, 0), Some(Https::CannotConnect));
    }
}
