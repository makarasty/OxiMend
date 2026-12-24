//! What the probes say about a PC at home, and the ways to break it. The tests of `mend-win` use it too.
#![allow(dead_code, reason = "each test file uses a part")]
#![allow(clippy::unwrap_used, clippy::panic, reason = "helpers of a test")]

use mend_core::{
    probe::{
        Answer,
        network::{
            AdapterDns, AdapterKind, Address, AddressKind, Connectivity, DnsSettings, Endpoint,
            Gateway, Hosts, HostsEntry, Https, Link, Lookup, Management, ProxyPolicy,
            ProxySettings, ServiceProxy, Tunnel, UserProxy,
        },
    },
    repair::{DnsServers, Fact, Facts},
};

pub const GUID: &str = "{00000000-0000-0000-0000-000000000001}";
pub const DEAD: &str = "127.0.0.1:8080";

/// A PC at home where everything works.
pub fn healthy() -> Facts {
    let resolved = || Answer::Data(Lookup::Resolved(vec!["192.0.2.80".parse().unwrap()]));
    let mut facts = Facts::unread();
    for fact in [
        Fact::Link(Answer::Data(vec![link(
            "Ethernet",
            AdapterKind::Ethernet,
            true,
        )])),
        Fact::Addresses(Answer::Data(vec![address(
            "192.0.2.10",
            AddressKind::Private,
        )])),
        Fact::Gateways(Answer::Data(vec![Gateway {
            adapter: "Ethernet".into(),
            ip: "192.0.2.1".parse().unwrap(),
            answers: Some(true),
        }])),
        Fact::SystemDns(resolved()),
        Fact::OtherDns(resolved()),
        Fact::Https(Answer::Data(Https::Answered(200))),
        Fact::Direct(Answer::Data(Https::Answered(200))),
        Fact::Connectivity(Answer::Data(Connectivity::Internet)),
        Fact::Proxy(Answer::Data(ProxySettings {
            user: Answer::Data(UserProxy {
                auto_detect: true,
                script: None,
                server: None,
                bypass: None,
            }),
            services: Answer::Empty,
            policy: Answer::Data(ProxyPolicy {
                machine_wide: false,
                locked: false,
            }),
            endpoints: vec![],
        })),
        Fact::Dns(Answer::Data(DnsServers {
            settings: DnsSettings {
                adapters: vec![AdapterDns {
                    adapter: "Ethernet".into(),
                    servers: vec!["192.0.2.1".parse().unwrap()],
                    fixed: false,
                }],
                policy_servers: None,
                policy_rules: 0,
                local_rules: 0,
            },
            replies: vec![],
        })),
        Fact::Tunnels(Answer::Empty),
        Fact::Hosts(Answer::Empty),
        Fact::Management(managed_by(Answer::Data(false))),
    ] {
        facts.take(fact);
    }
    facts
}

pub fn link(adapter: &str, kind: AdapterKind, up: bool) -> Link {
    Link {
        adapter: adapter.into(),
        guid: Some(GUID.into()),
        kind,
        up,
        problem: None,
    }
}

pub fn address(ip: &str, kind: AddressKind) -> Address {
    Address {
        adapter: "Ethernet".into(),
        ip: ip.parse().unwrap(),
        kind,
        duplicate: false,
    }
}

pub fn managed_by(domain: Answer<bool>) -> Answer<Management> {
    Answer::Data(Management {
        domain,
        entra: Answer::Data(false),
        mobile_device_management: Answer::Data(false),
    })
}

pub fn part<T>(answer: &mut Answer<T>) -> &mut T {
    match answer {
        Answer::Data(data) | Answer::Partial(data) => data,
        _ => panic!("nothing was read"),
    }
}

pub fn proxy(facts: &mut Facts) -> &mut ProxySettings {
    part(&mut facts.proxy)
}

pub fn endpoint(facts: &mut Facts, host: &str, port: u16, answers: Option<bool>) {
    proxy(facts).endpoints.push(Endpoint {
        host: host.into(),
        port,
        answers,
    });
}

/// The user's proxy. `answers` says whether anything listens there.
pub fn user_proxy(facts: &mut Facts, host: &str, answers: Option<bool>) {
    part(&mut proxy(facts).user).server = Some(format!("{host}:8080"));
    endpoint(facts, host, 8080, answers);
    facts.https = Answer::Data(Https::CannotConnect);
}

pub fn script(facts: &mut Facts, host: &str, answers: Option<bool>) {
    part(&mut proxy(facts).user).script = Some(format!("http://{host}:9090/x.pac"));
    endpoint(facts, host, 9090, answers);
    facts.https = Answer::Data(Https::ProxyScriptFailed);
}

pub fn service_proxy(facts: &mut Facts, host: &str, answers: Option<bool>) {
    proxy(facts).services = Answer::Data(ServiceProxy {
        server: format!("{host}:7070"),
        bypass: None,
    });
    endpoint(facts, host, 7070, answers);
}

/// Neither way opens a site, and Windows reaches none either.
pub fn no_site(facts: &mut Facts, why: Https) {
    facts.connectivity = Answer::Data(Connectivity::Local);
    facts.https = Answer::Data(why);
    facts.direct = Answer::Data(why);
}

/// Servers set by hand on the adapter. The system's own lookup does not work.
pub fn servers(facts: &mut Facts, ips: &[&str], replies: Option<bool>) {
    let dns = part(&mut facts.dns);
    let ips: Vec<std::net::IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
    dns.replies = ips.iter().map(|&ip| (ip, replies)).collect();
    dns.settings.adapters[0].servers = ips;
    dns.settings.adapters[0].fixed = true;
    no_dns(facts);
}

pub fn no_dns(facts: &mut Facts) {
    facts.system_dns = Answer::Timeout;
    no_site(facts, Https::NameNotResolved);
}

/// Nothing behind the router can be reached.
pub fn nothing(facts: &mut Facts) {
    no_dns(facts);
    facts.other_dns = Answer::Timeout;
}

pub fn hosts(facts: &mut Facts, lines: &[(u32, &str, &[&str])]) {
    let entries = lines.iter().map(|(line, address, names)| HostsEntry {
        line: *line,
        address: address.parse().unwrap(),
        names: names.iter().map(|&name| name.into()).collect(),
    });
    facts.hosts = Answer::Data(Hosts {
        entries: entries.collect(),
        unreadable_lines: 0,
    });
}

pub fn blocked(facts: &mut Facts) {
    let both = ["Learn.Microsoft.com", "cp.cloudflare.com."];
    hosts(
        facts,
        &[(3, "127.0.0.1", &["ads.example"]), (7, "0.0.0.0", &both)],
    );
    no_site(facts, Https::CannotConnect);
}

pub fn tunnel(
    facts: &mut Facts,
    kind: AdapterKind,
    up: bool,
    carries_internet: bool,
    has_dns: bool,
) {
    facts.tunnels = Answer::Data(vec![Tunnel {
        adapter: "VPN".into(),
        description: "Some VPN".into(),
        kind,
        up,
        carries_internet,
        has_dns,
    }]);
}

/// The facts one by one, as the probes tell them.
pub fn each(facts: Facts) -> Vec<Fact> {
    vec![
        Fact::Link(facts.link),
        Fact::Addresses(facts.addresses),
        Fact::Gateways(facts.gateways),
        Fact::SystemDns(facts.system_dns),
        Fact::OtherDns(facts.other_dns),
        Fact::Https(facts.https),
        Fact::Direct(facts.direct),
        Fact::Connectivity(facts.connectivity),
        Fact::Proxy(facts.proxy),
        Fact::Dns(facts.dns),
        Fact::Tunnels(facts.tunnels),
        Fact::Hosts(facts.hosts),
        Fact::Management(facts.management),
    ]
}
