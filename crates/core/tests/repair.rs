//! What the repair of the network concludes from the answers of the probes, and in which order it offers.
#![allow(clippy::unwrap_used, clippy::panic, reason = "helpers of a test")]

use mend_core::{
    catalogue,
    probe::{
        Answer,
        network::{
            AdapterDns, AdapterKind, Address, AddressKind, CertificateFault, DnsSettings, Endpoint,
            Gateway, Hosts, HostsEntry, Https, Link, Lookup, Management, ProxyPolicy,
            ProxySettings, ServiceProxy, Tunnel, UserProxy,
        },
    },
    repair::{
        DnsServers, Fact, Facts, Finding, Fix, Helped, Reach, Remedy, diagnose, judge, next, reach,
    },
};

const GUID: &str = "{00000000-0000-0000-0000-000000000001}";
const DEAD: &str = "127.0.0.1:8080";

/// A PC at home where everything works.
fn healthy() -> Facts {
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

fn link(adapter: &str, kind: AdapterKind, up: bool) -> Link {
    Link {
        adapter: adapter.into(),
        guid: Some(GUID.into()),
        kind,
        up,
        problem: None,
    }
}

fn address(ip: &str, kind: AddressKind) -> Address {
    Address {
        adapter: "Ethernet".into(),
        ip: ip.parse().unwrap(),
        kind,
        duplicate: false,
    }
}

fn managed_by(domain: Answer<bool>) -> Answer<Management> {
    Answer::Data(Management {
        domain,
        entra: Answer::Data(false),
        mobile_device_management: Answer::Data(false),
    })
}

fn part<T>(answer: &mut Answer<T>) -> &mut T {
    match answer {
        Answer::Data(data) | Answer::Partial(data) => data,
        _ => panic!("nothing was read"),
    }
}

fn proxy(facts: &mut Facts) -> &mut ProxySettings {
    part(&mut facts.proxy)
}

fn endpoint(facts: &mut Facts, host: &str, port: u16, answers: Option<bool>) {
    proxy(facts).endpoints.push(Endpoint {
        host: host.into(),
        port,
        answers,
    });
}

/// The user's proxy. `answers` says whether anything listens there.
fn user_proxy(facts: &mut Facts, host: &str, answers: Option<bool>) {
    part(&mut proxy(facts).user).server = Some(format!("{host}:8080"));
    endpoint(facts, host, 8080, answers);
    facts.https = Answer::Data(Https::CannotConnect);
}

fn script(facts: &mut Facts, host: &str, answers: Option<bool>) {
    part(&mut proxy(facts).user).script = Some(format!("http://{host}:9090/x.pac"));
    endpoint(facts, host, 9090, answers);
    facts.https = Answer::Data(Https::ProxyScriptFailed);
}

fn service_proxy(facts: &mut Facts, host: &str, answers: Option<bool>) {
    proxy(facts).services = Answer::Data(ServiceProxy {
        server: format!("{host}:7070"),
        bypass: None,
    });
    endpoint(facts, host, 7070, answers);
}

/// Neither way opens a site.
fn no_site(facts: &mut Facts, why: Https) {
    facts.https = Answer::Data(why);
    facts.direct = Answer::Data(why);
}

/// Servers set by hand on the adapter. The system's own lookup does not work.
fn servers(facts: &mut Facts, ips: &[&str], replies: Option<bool>) {
    let dns = part(&mut facts.dns);
    let ips: Vec<std::net::IpAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
    dns.replies = ips.iter().map(|&ip| (ip, replies)).collect();
    dns.settings.adapters[0].servers = ips;
    dns.settings.adapters[0].fixed = true;
    no_dns(facts);
}

fn no_dns(facts: &mut Facts) {
    facts.system_dns = Answer::Timeout;
    no_site(facts, Https::NameNotResolved);
}

/// Nothing behind the router can be reached.
fn nothing(facts: &mut Facts) {
    no_dns(facts);
    facts.other_dns = Answer::Timeout;
}

fn hosts(facts: &mut Facts, lines: &[(u32, &str, &[&str])]) {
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

fn blocked(facts: &mut Facts) {
    let both = ["Learn.Microsoft.com", "cp.cloudflare.com."];
    hosts(
        facts,
        &[(3, "127.0.0.1", &["ads.example"]), (7, "0.0.0.0", &both)],
    );
    no_site(facts, Https::CannotConnect);
}

fn tunnel(facts: &mut Facts, kind: AdapterKind, up: bool, carries_internet: bool, has_dns: bool) {
    facts.tunnels = Answer::Data(vec![Tunnel {
        adapter: "VPN".into(),
        description: "Some VPN".into(),
        kind,
        up,
        carries_internet,
        has_dns,
    }]);
}

/// A finding in a few words: cause, certainty, origin when it has one, remedy.
fn say(finding: &Finding) -> String {
    let json = serde_json::to_value(finding).unwrap();
    let cause = json["cause"]["type"].as_str().unwrap();
    let mut words = vec![cause.to_owned()];
    if cause == "unread" {
        let data = &json["cause"]["data"];
        words.push(data["part"].as_str().unwrap().into());
        words.push(data["status"].as_str().unwrap().into());
        assert_eq!(json["certainty"], "possible");
        assert_eq!(finding.fix(), None);
        return words.join(" ");
    }
    words.push(json["certainty"].as_str().unwrap().into());
    words.extend(json["origin"].as_str().map(Into::into));
    let why = |why| {
        serde_json::to_value(why)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    words.push(match &finding.remedy {
        Remedy::Offer(fix) => format!("offer {}", fix.entry),
        Remedy::AskFirst(fix, first) => format!("ask {} {}", fix.entry, why(first)),
        Remedy::Nothing(none) => format!("- {}", why(none)),
    });
    words.join(" ")
}

fn check(name: &str, facts: &Facts, expected: &[&str]) {
    let findings = diagnose(facts);
    let said: Vec<String> = findings.iter().map(say).collect();
    assert_eq!(said, expected, "{name}");
    // Whatever was found, a change can be made: its entry exists and takes the targets.
    for fix in findings.iter().filter_map(Finding::fix) {
        let entry = catalogue::find(fix.entry).unwrap();
        assert!(!fix.targets.is_empty(), "{name}");
        assert!(
            fix.targets.iter().all(|target| entry.target.fits(target)),
            "{name}"
        );
    }
}

type Case = (&'static str, fn(&mut Facts), &'static [&'static str]);

const FLUSH: &str = "dns_cache possible offer dns_cache_flush";
const FLUSH_FIRST: &str = "dns_cache likely offer dns_cache_flush";
const RESTART: &str = "adapter possible offer adapter_restart";
const WINSOCK: &str = "winsock possible offer winsock_reset";

/// Each cause on its own.
const CAUSES: &[Case] = &[
    ("nothing wrong", |_| {}, &[]),
    (
        "no cable",
        |f| {
            f.link = Answer::Data(vec![
                link("Ethernet", AdapterKind::Ethernet, false),
                link("Switch", AdapterKind::Virtual, true),
            ]);
            f.gateways = Answer::Empty;
            nothing(f);
        },
        &["no_link sure - no_entry"],
    ),
    (
        "the adapter is switched off",
        |f| {
            let mut off = link("Ethernet", AdapterKind::Other, false);
            off.problem = Some(22);
            f.link = Answer::Data(vec![off]);
            f.gateways = Answer::Empty;
            nothing(f);
        },
        &["adapter_problem likely - no_entry"],
    ),
    (
        "nobody hands out addresses",
        |f| {
            f.addresses = Answer::Data(vec![address("169.254.1.1", AddressKind::SelfAssigned)]);
            f.gateways = Answer::Empty;
            nothing(f);
        },
        &["no_address likely offer adapter_restart"],
    ),
    (
        "an address that another device has",
        |f| {
            part(&mut f.addresses)[0].duplicate = true;
            nothing(f);
        },
        &["same_address likely offer adapter_restart"],
    ),
    (
        "no gateway",
        |f| {
            f.gateways = Answer::Empty;
            nothing(f);
        },
        &["no_gateway likely offer adapter_restart"],
    ),
    (
        "the router is silent",
        |f| {
            part(&mut f.gateways)[0].answers = Some(false);
            nothing(f);
        },
        &["gateway_silent likely offer adapter_restart"],
    ),
    (
        "a DNS server that is gone",
        |f| servers(f, &["127.0.0.1"], Some(false)),
        &["dns_servers sure leftover offer adapter_dns_automatic"],
    ),
    (
        "sites still open from the DNS cache",
        |f| {
            servers(f, &["127.0.0.1"], Some(false));
            no_site(f, Https::Answered(200));
        },
        &["dns_servers sure leftover offer adapter_dns_automatic"],
    ),
    (
        "the DNS servers of the router do not answer",
        no_dns,
        &["dns_servers likely automatic - no_entry"],
    ),
    (
        "no DNS server at all",
        |f| {
            part(&mut f.dns).settings.adapters[0].servers.clear();
            no_dns(f);
            f.system_dns = Answer::Data(Lookup::NoServers);
        },
        &["no_dns_servers likely offer adapter_restart"],
    ),
    (
        "a hosts line for both sites",
        blocked,
        &["hosts_lines sure unclear offer hosts_line_off"],
    ),
    (
        "a hosts line that sends them elsewhere",
        |f| {
            hosts(
                f,
                &[(
                    0,
                    "192.0.2.7",
                    &["learn.microsoft.com", "cp.cloudflare.com"],
                )],
            );
            no_site(f, Https::Certificate(CertificateFault::Name));
        },
        &["hosts_lines likely unclear offer hosts_line_off"],
    ),
    (
        "hosts lines that leave a site alone explain nothing",
        |f| {
            hosts(
                f,
                &[(0, "127.0.0.1", &["learn.microsoft.com", "ads.example"])],
            );
            no_site(f, Https::CannotConnect);
        },
        &[FLUSH, RESTART, WINSOCK],
    ),
    (
        "a wrong clock",
        |f| no_site(f, Https::Certificate(CertificateFault::Date)),
        &["certificate likely - no_entry"],
    ),
    (
        "a sign-in page",
        |f| no_site(f, Https::Certificate(CertificateFault::Name)),
        &["certificate likely - no_entry"],
    ),
    (
        "a stale name",
        |f| no_site(f, Https::NameNotResolved),
        &[FLUSH_FIRST, RESTART, WINSOCK],
    ),
    (
        "only silence",
        |f| {
            f.https = Answer::Timeout;
            f.direct = Answer::Timeout;
        },
        &[FLUSH, RESTART, WINSOCK],
    ),
    (
        "nothing behind the router",
        |f| {
            nothing(f);
            f.system_dns = Answer::Data(Lookup::Failed(9002));
        },
        &[RESTART, WINSOCK, "beyond_router possible - no_entry"],
    ),
    (
        "a dead proxy",
        |f| user_proxy(f, "127.0.0.1", Some(false)),
        &["proxy sure leftover offer user_proxy_off"],
    ),
    (
        "a dead script",
        |f| script(f, "localhost", Some(false)),
        &["proxy_script sure leftover offer user_proxy_script_off"],
    ),
    (
        "a proxy that Windows looks for by itself",
        |f| f.https = Answer::Timeout,
        &["proxy_search likely automatic - no_entry"],
    ),
    (
        "a dead proxy of the services, while the browser works",
        |f| service_proxy(f, "127.0.0.1", Some(false)),
        &["service_proxy sure leftover offer winhttp_proxy_off"],
    ),
];

/// Settings that may be there for a reason. None of them is offered.
const ON_PURPOSE: &[Case] = &[
    (
        "a proxy that answers",
        |f| user_proxy(f, "127.0.0.1", Some(true)),
        &["proxy likely on_purpose ask user_proxy_off on_purpose"],
    ),
    (
        "a proxy that wants a password",
        |f| {
            user_proxy(f, "proxy.example", Some(true));
            f.https = Answer::Data(Https::Answered(407));
        },
        &["proxy likely on_purpose ask user_proxy_off on_purpose"],
    ),
    (
        "a proxy that cannot get out itself",
        |f| {
            user_proxy(f, "127.0.0.1", Some(true));
            f.https = Answer::Data(Https::Answered(502));
        },
        &["proxy likely on_purpose ask user_proxy_off on_purpose"],
    ),
    (
        "a silent proxy elsewhere",
        |f| user_proxy(f, "proxy.example", None),
        &["proxy likely unclear ask user_proxy_off may_be_on_purpose"],
    ),
    (
        "a script elsewhere",
        |f| script(f, "proxy.example", None),
        &["proxy_script likely unclear ask user_proxy_script_off may_be_on_purpose"],
    ),
    (
        "a proxy set by policy",
        |f| {
            user_proxy(f, "127.0.0.1", Some(false));
            part(&mut proxy(f).policy).machine_wide = true;
        },
        &["proxy likely policy - policy"],
    ),
    (
        "a proxy the user may not change",
        |f| {
            user_proxy(f, "127.0.0.1", Some(false));
            part(&mut proxy(f).policy).locked = true;
        },
        &["proxy likely policy - policy"],
    ),
    (
        "the proxy of the services answers and nothing else explains it",
        |f| {
            service_proxy(f, "127.0.0.1", Some(true));
            f.https = Answer::Timeout;
            part(&mut proxy(f).user).auto_detect = false;
        },
        &["service_proxy likely on_purpose ask winhttp_proxy_off on_purpose"],
    ),
    (
        "a silent DNS server elsewhere",
        |f| servers(f, &["192.0.2.53"], None),
        &["dns_servers likely unclear ask adapter_dns_automatic may_be_on_purpose"],
    ),
    (
        "a DNS server on this PC that is only slow",
        |f| servers(f, &["127.0.0.1"], None),
        &["dns_servers likely unclear ask adapter_dns_automatic may_be_on_purpose"],
    ),
    (
        "one gone here, one elsewhere",
        |f| {
            servers(f, &["127.0.0.1", "192.0.2.53"], Some(false));
            part(&mut f.dns).replies[1].1 = None;
        },
        &["dns_servers likely unclear ask adapter_dns_automatic may_be_on_purpose"],
    ),
    (
        "a DNS server that filters the name",
        |f| {
            servers(f, &["192.0.2.53"], Some(true));
            f.system_dns = Answer::Data(Lookup::NoSuchName);
        },
        &[
            "dns_servers possible on_purpose ask adapter_dns_automatic on_purpose",
            RESTART,
        ],
    ),
    (
        "DNS servers set by policy",
        |f| {
            servers(f, &["127.0.0.1"], Some(false));
            part(&mut f.dns).settings.policy_servers = Some("192.0.2.53".into());
        },
        &["dns_policy likely policy - policy"],
    ),
    (
        "a VPN that carries the traffic",
        |f| {
            tunnel(f, AdapterKind::Tunnel, true, true, true);
            nothing(f);
        },
        &["tunnel likely on_purpose - no_entry"],
    ),
    (
        "an unknown adapter that names the DNS servers",
        |f| {
            tunnel(f, AdapterKind::Virtual, true, false, true);
            nothing(f);
        },
        &["tunnel likely unclear - no_entry"],
    ),
    (
        "a VPN that is not connected",
        |f| {
            tunnel(f, AdapterKind::Tunnel, false, false, false);
            no_site(f, Https::CannotConnect);
        },
        &[
            "tunnel possible unclear - no_entry",
            FLUSH,
            RESTART,
            "winsock possible ask winsock_reset may_be_on_purpose",
        ],
    ),
];

/// Partial and refused answers. None reads as "nothing wrong", and none leads to an offer that rests
/// on it.
const GAPS: &[Case] = &[
    (
        "refused, while everything works",
        |f| {
            f.hosts = Answer::AccessDenied;
            f.tunnels = Answer::Partial(vec![]);
            f.gateways = Answer::Timeout;
        },
        &[
            "unread gateways timeout",
            "unread tunnels partial",
            "unread hosts access_denied",
        ],
    ),
    (
        "a missing hosts file blocks nothing",
        |f| f.hosts = Answer::Unsupported,
        &[],
    ),
    (
        "the check past the proxy",
        |f| {
            no_site(f, Https::CannotConnect);
            f.direct = Answer::Failed("no thread".into());
        },
        &["unread direct failed"],
    ),
    (
        "the proxy settings",
        |f| {
            no_site(f, Https::CannotConnect);
            f.proxy = Answer::AccessDenied;
        },
        &[
            "unread proxy access_denied",
            FLUSH,
            RESTART,
            "winsock possible ask winsock_reset unread",
        ],
    ),
    (
        "the policy behind a dead proxy",
        |f| {
            user_proxy(f, "127.0.0.1", Some(false));
            proxy(f).policy = Answer::AccessDenied;
        },
        &[
            "unread proxy access_denied",
            "proxy likely unclear ask user_proxy_off may_be_on_purpose",
        ],
    ),
    (
        "who runs the PC",
        |f| {
            user_proxy(f, "127.0.0.1", Some(false));
            f.management = managed_by(Answer::AccessDenied);
        },
        &[
            "unread management access_denied",
            "proxy likely unclear ask user_proxy_off management_unread",
        ],
    ),
    (
        "one source refuses and another says yes",
        |f| {
            blocked(f);
            f.management = managed_by(Answer::Data(true));
            part(&mut f.management).entra = Answer::Timeout;
        },
        &["hosts_lines sure unclear ask hosts_line_off managed"],
    ),
    (
        "a hosts file cut before the end",
        |f| {
            no_site(f, Https::CannotConnect);
            f.hosts = Answer::Partial(Hosts {
                entries: vec![],
                unreadable_lines: 0,
            });
        },
        &[
            "unread hosts partial",
            FLUSH,
            RESTART,
            "winsock possible ask winsock_reset unread",
        ],
    ),
    (
        "the DNS settings",
        |f| {
            no_dns(f);
            f.dns = Answer::AccessDenied;
        },
        &["unread dns access_denied", RESTART],
    ),
    (
        "the adapter behind a dead DNS server",
        |f| {
            servers(f, &["127.0.0.1"], Some(false));
            f.link = Answer::AccessDenied;
        },
        &[
            "unread link access_denied",
            "dns_servers sure leftover - unread",
        ],
    ),
    (
        "addresses cut at the limit",
        |f| {
            f.addresses = Answer::Partial(vec![]);
            no_site(f, Https::CannotConnect);
        },
        &["unread addresses partial", FLUSH, RESTART, WINSOCK],
    ),
];

#[test]
fn every_cause_is_found() {
    for (name, change, expected) in CAUSES {
        let mut facts = healthy();
        change(&mut facts);
        check(name, &facts, expected);
    }
}

#[test]
fn what_may_be_on_purpose_is_explained_and_not_offered() {
    for (name, change, expected) in ON_PURPOSE {
        let mut facts = healthy();
        change(&mut facts);
        check(name, &facts, expected);
        for finding in diagnose(&facts).iter().filter(|one| one.origin.is_some()) {
            assert!(!matches!(finding.remedy, Remedy::Offer(_)), "{name}");
        }
    }
}

#[test]
fn a_gap_is_told_and_is_never_nothing_wrong() {
    for (name, change, expected) in GAPS {
        let mut facts = healthy();
        change(&mut facts);
        check(name, &facts, expected);
    }
    // Nothing read at all.
    let facts = Facts::unread();
    assert_eq!(reach(&facts), Reach::Unknown);
    let findings = diagnose(&facts);
    assert_eq!(findings.len(), 12);
    assert_eq!(next(Reach::Unknown, &findings, &[]), None);
}

/// On the PC of a company, and on one where nobody knows, no cause at all leads to an offer.
#[test]
fn nothing_is_offered_on_a_managed_pc() {
    for source in [Answer::Data(true), Answer::AccessDenied] {
        for (name, change, _) in CAUSES.iter().chain(ON_PURPOSE).chain(GAPS) {
            let mut facts = healthy();
            change(&mut facts);
            facts.management = managed_by(source.clone());
            let findings = diagnose(&facts);
            assert_eq!(next(reach(&facts), &findings, &[]), None, "{name}");
        }
    }
}

#[test]
fn the_internet_works_only_when_both_checks_say_so() {
    type Case = (fn(&mut Facts), Reach);
    let cases: [Case; 11] = [
        (|_| {}, Reach::Works),
        (|f| f.system_dns = Answer::Timeout, Reach::Broken),
        (
            |f| f.system_dns = Answer::Failed("hangs".into()),
            Reach::Unknown,
        ),
        (|f| f.https = Answer::Timeout, Reach::Broken),
        (|f| f.https = Answer::Failed("hangs".into()), Reach::Unknown),
        // A site that is down is still a site.
        (|f| no_site(f, Https::Answered(503)), Reach::Works),
        // Said by a proxy that Windows has found by itself.
        (
            |f| f.https = Answer::Data(Https::Answered(503)),
            Reach::Broken,
        ),
        // Nobody looks for a proxy, so it is the site.
        (
            |f| {
                f.https = Answer::Data(Https::Answered(503));
                part(&mut proxy(f).user).auto_detect = false;
            },
            Reach::Works,
        ),
        (
            |f| f.https = Answer::Data(Https::Answered(407)),
            Reach::Broken,
        ),
        // A proxy looks names up itself.
        (
            |f| {
                user_proxy(f, "proxy.example", Some(true));
                f.https = Answer::Data(Https::Answered(200));
                f.system_dns = Answer::Data(Lookup::NoSuchName);
            },
            Reach::Works,
        ),
        (
            |f| {
                f.proxy = Answer::Timeout;
                f.system_dns = Answer::Data(Lookup::NoSuchName);
            },
            Reach::Unknown,
        ),
    ];
    for (number, (change, expected)) in cases.into_iter().enumerate() {
        let mut facts = healthy();
        change(&mut facts);
        assert_eq!(reach(&facts), expected, "{number}");
    }
}

/// A PC whose faults go away when the right entry is applied, and the way the app goes through it.
/// Returns what was offered, with what it brought.
fn walk(look: fn(&[&str]) -> Facts) -> Vec<(&'static str, Helped)> {
    let (mut applied, mut tried, mut log) = (Vec::new(), Vec::<Fix>::new(), Vec::new());
    loop {
        let facts = look(&applied);
        let findings = diagnose(&facts);
        let Some(finding) = next(reach(&facts), &findings, &tried) else {
            return log;
        };
        let fix = finding.fix().unwrap().clone();
        applied.push(fix.entry);
        let helped = judge(finding, &look(&applied));
        log.push((fix.entry, helped));
        if helped == Helped::NoHelp && fix.entry().unwrap().can_be_undone() {
            applied.pop();
        }
        tried.push(fix);
        assert!(log.len() < 10);
    }
}

#[test]
fn the_order_stops_when_the_internet_is_back() {
    // The least invasive first, and Winsock last.
    let guesses = |applied: &[&str]| {
        let mut facts = healthy();
        if !applied.contains(&"winsock_reset") {
            no_site(&mut facts, Https::CannotConnect);
        }
        facts
    };
    assert_eq!(
        walk(guesses),
        [
            ("dns_cache_flush", Helped::NoHelp),
            ("adapter_restart", Helped::NoHelp),
            ("winsock_reset", Helped::Back),
        ]
    );
    let restart = |applied: &[&str]| {
        let mut facts = healthy();
        if !applied.contains(&"adapter_restart") {
            no_site(&mut facts, Https::CannotConnect);
        }
        facts
    };
    assert_eq!(
        walk(restart).last(),
        Some(&("adapter_restart", Helped::Back))
    );
    assert_eq!(walk(|_| healthy()), []);
}

#[test]
fn two_faults_at_once_are_repaired_one_by_one() {
    let proxy_and_hosts = |applied: &[&str]| {
        let mut facts = healthy();
        if !applied.contains(&"hosts_line_off") {
            blocked(&mut facts);
        }
        if !applied.contains(&"user_proxy_off") {
            user_proxy(&mut facts, "127.0.0.1", Some(false));
        }
        facts
    };
    assert_eq!(
        walk(proxy_and_hosts),
        [
            ("user_proxy_off", Helped::Fixed),
            ("hosts_line_off", Helped::Back),
        ]
    );
    let dns_and_script = |applied: &[&str]| {
        let mut facts = healthy();
        if !applied.contains(&"adapter_dns_automatic") {
            servers(&mut facts, &["::1", "127.0.0.1"], Some(false));
        }
        if !applied.contains(&"user_proxy_script_off") {
            script(&mut facts, "127.0.0.1", Some(false));
        }
        facts
    };
    assert_eq!(
        walk(dns_and_script),
        [
            ("user_proxy_script_off", Helped::Fixed),
            ("adapter_dns_automatic", Helped::Back),
        ]
    );
    // One that the app can repair beside one that only the person can.
    let proxy_and_vpn = |applied: &[&str]| {
        let mut facts = healthy();
        tunnel(&mut facts, AdapterKind::Tunnel, true, true, true);
        nothing(&mut facts);
        if !applied.contains(&"user_proxy_off") {
            user_proxy(&mut facts, "127.0.0.1", Some(false));
        }
        facts
    };
    assert_eq!(walk(proxy_and_vpn), [("user_proxy_off", Helped::Fixed)]);
}

#[test]
fn a_change_is_judged_by_what_can_still_be_read() {
    let mut before = healthy();
    user_proxy(&mut before, "127.0.0.1", Some(false));
    assert_eq!(
        proxy(&mut before).endpoints[0].host,
        DEAD.split(':').next().unwrap()
    );
    let findings = diagnose(&before);
    let dead = &findings[0];
    assert_eq!(judge(dead, &healthy()), Helped::Back);
    // The change did not take.
    assert_eq!(judge(dead, &before), Helped::NoHelp);
    let mut after = healthy();
    no_site(&mut after, Https::CannotConnect);
    assert_eq!(judge(dead, &after), Helped::Fixed);
    after.proxy = Answer::Timeout;
    assert_eq!(judge(dead, &after), Helped::Unknown);
    let mut after = healthy();
    after.https = Answer::Failed("hangs".into());
    assert_eq!(judge(dead, &after), Helped::Unknown);

    // A cause that only fits is not called repaired while the internet is broken.
    let mut before = healthy();
    user_proxy(&mut before, "proxy.example", None);
    let findings = diagnose(&before);
    let mut after = healthy();
    no_site(&mut after, Https::CannotConnect);
    assert_eq!(judge(&findings[0], &after), Helped::NoHelp);
}

/// Two lines for one site keep it blocked until both are off, so they go in one change.
#[test]
fn a_site_is_freed_from_all_its_hosts_lines_at_once() {
    let mut facts = healthy();
    no_site(&mut facts, Https::CannotConnect);
    hosts(
        &mut facts,
        &[
            (0, "127.0.0.1", &["cp.cloudflare.com"]),
            (1, "0.0.0.0", &["learn.microsoft.com"]),
            (2, "::1", &["learn.microsoft.com"]),
            (4, "::1", &["cp.cloudflare.com"]),
            (5, "0.0.0.0", &["cp.cloudflare.com"]),
        ],
    );
    let findings = diagnose(&facts);
    let json = serde_json::to_value(&findings[0]).unwrap();
    assert_eq!(json["cause"]["data"]["site"], "learn.microsoft.com");
    assert_eq!(
        json["remedy"]["data"]["targets"],
        serde_json::json!([
            {"type": "hosts_line", "data": {"line": 1}},
            {"type": "hosts_line", "data": {"line": 2}},
        ])
    );
}
