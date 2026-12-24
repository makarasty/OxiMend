//! From facts to findings.

use std::net::IpAddr;

use super::{Cause, Certainty, DnsServers, Facts, Finding, Fix, Part, Reach, Remedy, Step, Why};
use crate::{
    contract::{IpFamily, Target},
    probe::{
        Answer,
        network::{
            AdapterDns, AdapterKind, AddressKind, CertificateFault, Connectivity, Gateway,
            HostsEntry, Https, Link, Lookup, Origin, SITES, UserProxy, dns_origin, proxy_origin,
            tunnel_origin,
        },
    },
};

/// Whether the internet works for the programs of this user.
pub fn reach(facts: &Facts) -> Reach {
    match (site(facts), names(facts)) {
        (None, _) => Reach::Unknown,
        (Some(false), _) => Reach::Broken,
        (Some(true), Some(true)) => Reach::Works,
        // The site may come from the DNS cache. A proxy looks names up itself.
        (Some(true), dns) => match (carried(facts), dns) {
            (Some(true), _) => Reach::Works,
            (Some(false), Some(false)) => Reach::Broken,
            _ => Reach::Unknown,
        },
    }
}

/// Every cause the facts point to, in the order of the way to the internet. A fact that could not be
/// read is a finding too.
pub fn diagnose(facts: &Facts) -> Vec<Finding> {
    let mut found = unread(facts);
    let broken = reach(facts) == Reach::Broken;
    if broken && opened(&facts.direct) != Some(true) {
        below_the_proxy(facts, &mut found);
    } else if broken && names(facts) == Some(false) {
        dns(facts, &mut found);
    }
    // Without a cable, an address or a router no proxy can be judged by whether sites open.
    let cut_off = found.iter().any(|one| {
        matches!(one.step, Step::Link | Step::Address | Step::Gateway)
            && one.certainty >= Certainty::Likely
    });
    if !cut_off {
        proxies(facts, broken, &mut found);
    }
    found
}

/// Whether a site opens the way the user's programs go.
fn site(facts: &Facts) -> Option<bool> {
    // A proxy answers like this when it cannot get through itself. One that Windows has found by itself
    // is not in the settings, but then the way past it gives another answer. When that way is unread,
    // nobody knows who spoke.
    let Answer::Data(Https::Answered(502..=504)) = facts.https else {
        return opened(&facts.https);
    };
    let user = user_proxy(facts)?;
    if user.server.is_some() || user.script.is_some() {
        return Some(false);
    }
    if !user.auto_detect {
        return Some(true);
    }
    opened(&facts.direct).map(|_| facts.https == facts.direct)
}

/// Whether a proxy carries the traffic. When a site opens and the way past every proxy does not, Windows
/// has found one by itself.
fn carried(facts: &Facts) -> Option<bool> {
    let found = opened(&facts.direct) == Some(false);
    match user_proxy(facts) {
        Some(user) => {
            Some(user.server.is_some() || user.script.is_some() || (user.auto_detect && found))
        }
        None => found.then_some(true),
    }
}

/// `None` when the check could not be read. Running out of time is an answer: nobody spoke.
fn opened(https: &Answer<Https>) -> Option<bool> {
    match https {
        Answer::Data(Https::Answered(status)) => Some(*status != 407),
        Answer::Data(_) | Answer::Timeout => Some(false),
        _ => None,
    }
}

fn resolves(lookup: &Answer<Lookup>) -> Option<bool> {
    match lookup {
        Answer::Data(Lookup::Resolved(addresses)) => Some(!addresses.is_empty()),
        Answer::Data(_) | Answer::Timeout => Some(false),
        _ => None,
    }
}

/// Whether the system's DNS servers do their work. With a site open, "no such name" for the one name of
/// the check is a filter, not a fault.
fn names(facts: &Facts) -> Option<bool> {
    let open = site(facts) == Some(true) || opened(&facts.direct) == Some(true);
    if open && facts.system_dns == Answer::Data(Lookup::NoSuchName) {
        return Some(true);
    }
    resolves(&facts.system_dns)
}

fn user_proxy(facts: &Facts) -> Option<&UserProxy> {
    facts.proxy.data()?.user.data()
}

/// Whether the user's settings name a proxy or a script. Automatic detection is on by default and
/// says nothing.
fn named_proxy(facts: &Facts) -> Option<bool> {
    user_proxy(facts).map(|user| user.server.is_some() || user.script.is_some())
}

fn managed(facts: &Facts) -> Option<bool> {
    facts.management.data()?.managed()
}

fn unread(facts: &Facts) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut note = |step, part, status: Option<&'static str>| {
        if let Some(status) = status {
            let cause = Cause::Unread { part, status };
            let remedy = Remedy::Nothing(Why::Unread);
            found.push(finding(step, cause, Certainty::Possible, None, remedy));
        }
    };
    note(Step::Link, Part::Link, gap(&facts.link));
    note(Step::Address, Part::Addresses, gap(&facts.addresses));
    note(Step::Gateway, Part::Gateways, gap(&facts.gateways));
    note(Step::Dns, Part::SystemDns, silence(&facts.system_dns));
    note(Step::Dns, Part::OtherDns, silence(&facts.other_dns));
    note(Step::Dns, Part::Dns, gap(&facts.dns));
    note(Step::Dns, Part::Tunnels, gap(&facts.tunnels));
    // A missing file blocks nothing.
    let hosts = gap(&facts.hosts).filter(|_| facts.hosts != Answer::Unsupported);
    note(Step::Site, Part::Hosts, hosts);
    note(Step::Site, Part::Direct, silence(&facts.direct));
    note(Step::Site, Part::Https, silence(&facts.https));
    // Windows 10 before version 2004 gives no hint.
    let hint = gap(&facts.connectivity).filter(|_| facts.connectivity != Answer::Unsupported);
    note(Step::Site, Part::Connectivity, hint);
    note(Step::Proxy, Part::Proxy, proxy_gap(facts));
    let sources = facts.management.data().and_then(|by| {
        gap(&by.domain)
            .or(gap(&by.entra))
            .or(gap(&by.mobile_device_management))
    });
    let unsure = gap(&facts.management).or(sources);
    let unsure = unsure.filter(|_| managed(facts).is_none());
    note(Step::Proxy, Part::Management, unsure);
    found
}

fn proxy_gap(facts: &Facts) -> Option<&'static str> {
    let inside = facts.proxy.data().and_then(|proxy| {
        gap(&proxy.user)
            .or(gap(&proxy.services))
            .or(gap(&proxy.policy))
    });
    gap(&facts.proxy).or(inside)
}

/// Why an answer is not the whole truth.
fn gap<T>(answer: &Answer<T>) -> Option<&'static str> {
    (!matches!(answer, Answer::Data(_) | Answer::Empty)).then(|| answer.status())
}

/// The same for a question to the network, where silence is an answer.
fn silence<T>(answer: &Answer<T>) -> Option<&'static str> {
    gap(answer).filter(|_| !matches!(answer, Answer::Timeout))
}

fn finding(
    step: Step,
    cause: Cause,
    certainty: Certainty,
    origin: Option<Origin>,
    remedy: Remedy,
) -> Finding {
    Finding {
        step,
        cause,
        certainty,
        origin,
        remedy,
    }
}

/// Only a proven leftover is offered by itself, and on a PC of a company not even that.
fn for_setting(facts: &Facts, origin: Origin, fix: Fix) -> Remedy {
    match origin {
        Origin::Policy => Remedy::Nothing(Why::Policy),
        Origin::Leftover => offer(facts, fix),
        Origin::OnPurpose => ask_first(facts, fix, Why::OnPurpose),
        Origin::Unclear | Origin::Automatic => ask_first(facts, fix, Why::MayBeOnPurpose),
    }
}

fn offer(facts: &Facts, fix: Fix) -> Remedy {
    match managed(facts) {
        Some(false) => Remedy::Offer(fix),
        Some(true) => Remedy::AskFirst(fix, Why::Managed),
        None => Remedy::AskFirst(fix, Why::ManagementUnread),
    }
}

fn ask_first(facts: &Facts, fix: Fix, why: Why) -> Remedy {
    match offer(facts, fix) {
        Remedy::Offer(fix) => Remedy::AskFirst(fix, why),
        more => more,
    }
}

/// For an entry with one fixed target.
fn fixed(entry: &'static str) -> Fix {
    let target = crate::catalogue::find(entry).and_then(|entry| entry.target.fixed());
    Fix {
        entry,
        targets: target.into_iter().collect(),
    }
}

fn links(facts: &Facts) -> &[Link] {
    facts.link.data().map_or(&[], Vec::as_slice)
}

fn guid(facts: &Facts, adapter: &str) -> Option<String> {
    let link = links(facts).iter().find(|link| link.adapter == adapter)?;
    link.guid.clone()
}

/// The remedy that restarts an adapter. Lines that are dialled have no device to restart. A VPN that is up
/// would lose its connection.
fn restart(facts: &Facts, adapter: &str) -> Remedy {
    let real = links(facts).iter().any(|link| {
        link.adapter == adapter
            && matches!(
                link.kind,
                AdapterKind::Ethernet
                    | AdapterKind::Wifi
                    | AdapterKind::Cellular
                    | AdapterKind::Virtual
            )
    });
    let Some(adapter) = guid(facts, adapter).filter(|_| real) else {
        return Remedy::Nothing(Why::NoEntry);
    };
    let fix = Fix {
        entry: "adapter_restart",
        targets: vec![Target::Adapter { adapter }],
    };
    let mut tunnels = facts.tunnels.data().into_iter().flatten();
    if gap(&facts.tunnels).is_some() {
        ask_first(facts, fix, Why::Unread)
    } else if tunnels.any(|tunnel| tunnel.up) {
        ask_first(facts, fix, Why::MayBeOnPurpose)
    } else {
        offer(facts, fix)
    }
}

/// Whether it is a way out of this PC, not one inside it.
fn leads_out(link: &Link) -> bool {
    matches!(
        link.kind,
        AdapterKind::Ethernet
            | AdapterKind::Wifi
            | AdapterKind::Cellular
            | AdapterKind::DialUp
            | AdapterKind::Ppp
    )
}

/// Everything that can break the way past the proxy, step by step.
fn below_the_proxy(facts: &Facts, found: &mut Vec<Finding>) {
    let gateways = facts.gateways.data().map_or(&[][..], Vec::as_slice);
    if facts.link.data().is_some()
        && gateways.is_empty()
        && !links(facts).iter().any(|link| link.up && leads_out(link))
    {
        no_link(facts, found);
        return;
    }
    // Everything below looks broken behind such a page, and nothing is.
    if facts.connectivity == Answer::Data(Connectivity::Constrained) {
        let remedy = Remedy::Nothing(Why::NoEntry);
        found.push(finding(
            Step::Site,
            Cause::SignInPage,
            Certainty::Likely,
            None,
            remedy,
        ));
        return;
    }
    let start = found.len();
    address(facts, found);
    gateway(facts, gateways, found);
    if resolves(&facts.system_dns) == Some(false) {
        dns(facts, found);
    }
    // None of it matters when the check itself is unread.
    if opened(&facts.direct) != Some(false) {
        return;
    }
    hosts(facts, gateways, found);
    tunnels(facts, found);
    let redirected = |finding: &Finding| matches!(finding.cause, Cause::HostsLines { .. });
    if !found[start..].iter().any(redirected) {
        certificate(facts, found);
    }
    // A guess is no better than a cause that fits. Whoever showed a certificate was reached, so there is
    // no connection to repair.
    let explained = matches!(facts.direct, Answer::Data(Https::Certificate(_)))
        || found[start..]
            .iter()
            .any(|finding| finding.certainty >= Certainty::Likely);
    if !explained {
        guesses(facts, gateways, found);
    }
}

fn no_link(facts: &Facts, found: &mut Vec<Finding>) {
    let start = found.len();
    for link in links(facts) {
        if let Some(code) = link.problem {
            let adapter = link.adapter.clone();
            let cause = Cause::AdapterProblem { adapter, code };
            let remedy = Remedy::Nothing(Why::NoEntry);
            found.push(finding(Step::Link, cause, Certainty::Likely, None, remedy));
        }
    }
    if found.len() == start {
        let remedy = Remedy::Nothing(Why::NoEntry);
        let certainty = if matches!(facts.link, Answer::Partial(_)) {
            Certainty::Possible
        } else {
            Certainty::Sure
        };
        found.push(finding(Step::Link, Cause::NoLink, certainty, None, remedy));
    }
}

/// The adapter that carries the traffic, or should.
fn main_adapter<'a>(facts: &'a Facts, gateways: &'a [Gateway]) -> Option<&'a str> {
    let up = |adapter: &str| {
        links(facts)
            .iter()
            .any(|link| link.adapter == adapter && link.up && link.kind != AdapterKind::Tunnel)
    };
    let routed = gateways.iter().map(|gateway| gateway.adapter.as_str());
    let own = links(facts)
        .iter()
        .filter(|link| link.up && leads_out(link))
        .map(|link| link.adapter.as_str());
    routed.filter(|adapter| up(adapter)).chain(own).next()
}

fn address(facts: &Facts, found: &mut Vec<Finding>) {
    let Some(addresses) = facts.addresses.data().or(match facts.addresses {
        Answer::Empty => Some(const { &Vec::new() }),
        _ => None,
    }) else {
        return;
    };
    let mut push = |adapter: &str, cause| {
        let remedy = restart(facts, adapter);
        found.push(finding(
            Step::Address,
            cause,
            Certainty::Likely,
            None,
            remedy,
        ));
    };
    for address in addresses.iter().filter(|address| address.duplicate) {
        let (adapter, ip) = (address.adapter.clone(), address.ip);
        push(&address.adapter, Cause::SameAddress { adapter, ip });
    }
    let usable = |kind| matches!(kind, AddressKind::Private | AddressKind::Public);
    // An adapter for virtual machines has an address of its own and leads nowhere.
    let routed = |adapter: &str| {
        let mut gateways = facts.gateways.data().into_iter().flatten();
        gap(&facts.gateways).is_some() || gateways.any(|gateway| gateway.adapter == adapter)
    };
    let of_a_way_out = |adapter: &str| {
        links(facts).iter().any(|link| {
            link.adapter == adapter
                && link.up
                && link.kind != AdapterKind::Tunnel
                && (leads_out(link) || routed(adapter))
        })
    };
    let any = addresses
        .iter()
        .any(|address| usable(address.kind) && of_a_way_out(&address.adapter));
    if !any
        && !matches!(facts.addresses, Answer::Partial(_))
        && let Some(adapter) = main_adapter(facts, &[])
    {
        let cause = Cause::NoAddress {
            adapter: adapter.into(),
        };
        push(adapter, cause);
    }
}

fn gateway(facts: &Facts, gateways: &[Gateway], found: &mut Vec<Finding>) {
    if found.iter().any(|finding| {
        finding.step == Step::Address && !matches!(finding.cause, Cause::Unread { .. })
    }) {
        return;
    }
    let (adapter, cause) = match gateways {
        // A dialled line needs none.
        [] if facts.gateways == Answer::Empty
            && !links(facts).iter().any(|link| {
                link.up
                    && matches!(
                        link.kind,
                        AdapterKind::DialUp | AdapterKind::Ppp | AdapterKind::Cellular
                    )
            }) =>
        {
            let Some(adapter) = main_adapter(facts, &[]) else {
                return;
            };
            let name = adapter.into();
            (adapter, Cause::NoGateway { adapter: name })
        }
        [first, ..] if gateways.iter().all(|one| one.answers == Some(false)) => (
            first.adapter.as_str(),
            Cause::GatewaySilent {
                adapter: first.adapter.clone(),
                ip: first.ip,
            },
        ),
        _ => return,
    };
    let remedy = restart(facts, adapter);
    found.push(finding(
        Step::Gateway,
        cause,
        Certainty::Likely,
        None,
        remedy,
    ));
}

fn dns(facts: &Facts, found: &mut Vec<Finding>) {
    let elsewhere = resolves(&facts.other_dns) == Some(true);
    let Some(DnsServers { settings, replies }) = facts.dns.data() else {
        return;
    };
    let likely = if elsewhere {
        Certainty::Likely
    } else {
        Certainty::Possible
    };
    let mut push = |cause, certainty, origin, remedy| {
        found.push(finding(Step::Dns, cause, certainty, origin, remedy));
    };
    if let Some(servers) = &settings.policy_servers {
        let servers = servers.clone();
        let remedy = Remedy::Nothing(Why::Policy);
        let origin = Some(Origin::Policy);
        push(Cause::DnsPolicy { servers }, likely, origin, remedy);
        return;
    }
    let with_servers = || {
        let adapters = settings.adapters.iter();
        adapters.filter(|adapter| !adapter.servers.is_empty())
    };
    let mut by_hand = false;
    for adapter in with_servers().filter(|adapter| adapter.fixed) {
        by_hand = true;
        let origin = dns_origin(adapter, settings, managed(facts), reply(adapter, replies));
        let certainty = match origin {
            Origin::Leftover => Certainty::Sure,
            Origin::OnPurpose => Certainty::Possible,
            _ => likely,
        };
        let remedy = match guid(facts, &adapter.adapter) {
            Some(guid) => for_setting(facts, origin, automatic(&guid, &adapter.servers)),
            None => Remedy::Nothing(Why::Unread),
        };
        let cause = Cause::DnsServers {
            adapter: adapter.adapter.clone(),
            servers: adapter.servers.clone(),
        };
        push(cause, certainty, Some(origin), remedy);
    }
    if by_hand {
        return;
    }
    if facts.system_dns == Answer::Data(Lookup::NoServers) {
        if let Some(adapter) = main_adapter(facts, &[]) {
            let remedy = restart(facts, adapter);
            let adapter = adapter.into();
            push(Cause::NoDnsServers { adapter }, likely, None, remedy);
        }
    } else if elsewhere && let Some(adapter) = with_servers().next() {
        // Those of the router or the provider. The app names no server of its own.
        let cause = Cause::DnsServers {
            adapter: adapter.adapter.clone(),
            servers: adapter.servers.clone(),
        };
        let remedy = Remedy::Nothing(Why::NoEntry);
        push(cause, likely, Some(Origin::Automatic), remedy);
    }
}

/// Whether any of the adapter's servers is there.
fn reply(adapter: &AdapterDns, replies: &[(IpAddr, Option<bool>)]) -> Option<bool> {
    let of = |server: &IpAddr| {
        let known = replies.iter().find(|(asked, _)| asked == server);
        known.and_then(|(_, reply)| *reply)
    };
    if adapter
        .servers
        .iter()
        .any(|server| of(server) == Some(true))
    {
        return Some(true);
    }
    let all_gone = adapter
        .servers
        .iter()
        .all(|server| of(server) == Some(false));
    all_gone.then_some(false)
}

fn automatic(adapter: &str, servers: &[IpAddr]) -> Fix {
    let has = |family| {
        servers
            .iter()
            .any(|server| server.is_ipv6() == (family == IpFamily::V6))
    };
    let families = [IpFamily::V4, IpFamily::V6].into_iter();
    let targets = families
        .filter(|&family| has(family))
        .map(|family| Target::AdapterDns {
            adapter: adapter.into(),
            family,
        });
    Fix {
        entry: "adapter_dns_automatic",
        targets: targets.collect(),
    }
}

/// Lines count only when they cover every site of the check: with one site left alone, something else
/// keeps that one from opening. Freeing one site is enough, so the change is as small as it can be.
fn hosts(facts: &Facts, gateways: &[Gateway], found: &mut Vec<Finding>) {
    let Some(hosts) = facts.hosts.data() else {
        return;
    };
    let lines_of = |site: &str| -> Vec<&HostsEntry> {
        let entries = hosts.entries.iter();
        entries.filter(|entry| entry.is_for(site)).collect()
    };
    let blocked = SITES.map(|site| (site, lines_of(site)));
    if blocked.iter().any(|(_, lines)| lines.is_empty()) {
        return;
    }
    let Some((site, lines)) = blocked.into_iter().min_by_key(|(_, lines)| lines.len()) else {
        return;
    };
    let silent = !gateways.is_empty() && gateways.iter().all(|one| one.answers == Some(false));
    let certainty = if lines.iter().any(|line| line.blocks())
        && resolves(&facts.system_dns) == Some(true)
        && !silent
    {
        Certainty::Sure
    } else {
        Certainty::Likely
    };
    let targets = lines
        .iter()
        .map(|entry| Target::HostsLine { line: entry.line });
    let fix = Fix {
        entry: "hosts_line_off",
        targets: targets.collect(),
    };
    let lines = lines.into_iter().cloned().collect();
    found.push(finding(
        Step::Site,
        Cause::HostsLines { site, lines },
        certainty,
        // The file does not say who wrote a line.
        Some(Origin::Unclear),
        offer(facts, fix),
    ));
}

fn tunnels(facts: &Facts, found: &mut Vec<Finding>) {
    let dns_is_broken = resolves(&facts.system_dns) == Some(false);
    for tunnel in facts.tunnels.data().into_iter().flatten() {
        let in_the_way =
            tunnel.up && (tunnel.carries_internet || (tunnel.has_dns && dns_is_broken));
        let certainty = if in_the_way {
            Certainty::Likely
        } else {
            Certainty::Possible
        };
        let cause = Cause::Tunnel {
            adapter: tunnel.adapter.clone(),
            description: tunnel.description.clone(),
            up: tunnel.up,
            carries_internet: tunnel.carries_internet,
        };
        let origin = Some(tunnel_origin(tunnel));
        let remedy = Remedy::Nothing(Why::NoEntry);
        found.push(finding(Step::Site, cause, certainty, origin, remedy));
    }
}

fn certificate(facts: &Facts, found: &mut Vec<Finding>) {
    if let Answer::Data(Https::Certificate(fault)) = facts.direct {
        let certainty = if fault == CertificateFault::Other {
            Certainty::Possible
        } else {
            Certainty::Likely
        };
        let remedy = Remedy::Nothing(Why::NoEntry);
        let cause = Cause::Certificate { fault };
        found.push(finding(Step::Site, cause, certainty, None, remedy));
    }
}

/// What may help when nothing is seen to be wrong.
fn guesses(facts: &Facts, gateways: &[Gateway], found: &mut Vec<Finding>) {
    let here = resolves(&facts.system_dns);
    let elsewhere = resolves(&facts.other_dns);
    // Then the sites of the check may be blocked on a healthy PC.
    let fine = facts.connectivity == Answer::Data(Connectivity::Internet);
    let unless_fine = |remedy| match remedy {
        Remedy::Offer(fix) if fine => Remedy::AskFirst(fix, Why::Unlikely),
        other => other,
    };
    let mut push = |step, cause, certainty, remedy| {
        found.push(finding(step, cause, certainty, None, remedy));
    };
    if here == Some(true) {
        let certainty = if facts.direct == Answer::Data(Https::NameNotResolved) {
            Certainty::Likely
        } else {
            Certainty::Possible
        };
        let remedy = unless_fine(offer(facts, fixed("dns_cache_flush")));
        push(Step::Dns, Cause::DnsCache, certainty, remedy);
    }
    if let Some(adapter) = main_adapter(facts, gateways) {
        let remedy = unless_fine(restart(facts, adapter));
        let adapter = adapter.into();
        let cause = Cause::Adapter { adapter };
        push(Step::Link, cause, Certainty::Possible, remedy);
    }
    // A DNS server that answers has been reached through Winsock.
    if here != Some(true) && elsewhere == Some(true) {
        return;
    }
    let fix = fixed("winsock_reset");
    let settings_unread = proxy_gap(facts).is_some()
        || gap(&facts.dns).is_some()
        || gap(&facts.tunnels).is_some()
        || gap(&facts.hosts).is_some_and(|_| facts.hosts != Answer::Unsupported);
    // It cannot be undone, so it does not stand in for an answer nobody has read.
    let remedy = if settings_unread {
        ask_first(facts, fix, Why::Unread)
    } else if facts.tunnels != Answer::Empty {
        // It would remove the part of a VPN that some of them keep there.
        ask_first(facts, fix, Why::MayBeOnPurpose)
    } else if fine || here == Some(true) {
        ask_first(facts, fix, Why::Unlikely)
    } else {
        offer(facts, fix)
    };
    push(Step::Site, Cause::Winsock, Certainty::Possible, remedy);
    let router = gateways.iter().any(|one| one.answers == Some(true));
    if router && here == Some(false) && elsewhere == Some(false) {
        let remedy = Remedy::Nothing(Why::NoEntry);
        push(
            Step::Gateway,
            Cause::BeyondRouter,
            Certainty::Possible,
            remedy,
        );
    }
}

/// The user's proxy matters while the internet is broken. A dead proxy of Windows services is told
/// anyway: updates fail while the browser works.
fn proxies(facts: &Facts, broken: bool, found: &mut Vec<Finding>) {
    let Some(settings) = facts.proxy.data() else {
        return;
    };
    let by = managed(facts);
    let past = opened(&facts.direct) == Some(true);
    let certainty = |origin| match origin {
        Origin::Leftover => Certainty::Sure,
        _ if past => Certainty::Likely,
        _ => Certainty::Possible,
    };
    let mut push = |cause, origin, remedy| {
        let certainty = certainty(origin);
        found.push(finding(Step::Proxy, cause, certainty, Some(origin), remedy));
    };
    let user = settings.user.data();
    let site = site(facts);
    if broken
        && site == Some(false)
        && let Some(user) = user
    {
        if let Some(server) = &user.server {
            let origin = proxy_origin(server, settings, by);
            let status = match facts.https {
                Answer::Data(Https::Answered(status)) => Some(status),
                _ => None,
            };
            let server = server.clone();
            let remedy = for_setting(facts, origin, fixed("user_proxy_off"));
            push(Cause::Proxy { server, status }, origin, remedy);
        }
        if let Some(address) = &user.script {
            let origin = proxy_origin(address, settings, by);
            let address = address.clone();
            let remedy = for_setting(facts, origin, fixed("user_proxy_script_off"));
            push(Cause::ProxyScript { address }, origin, remedy);
        }
        if named_proxy(facts) == Some(false) && user.auto_detect && past {
            let remedy = Remedy::Nothing(Why::NoEntry);
            push(Cause::ProxySearch, Origin::Automatic, remedy);
        }
    }
    if let Some(services) = settings.services.data() {
        let origin = proxy_origin(&services.server, settings, by);
        if origin == Origin::Leftover
            || (broken && site == Some(false) && past && named_proxy(facts) != Some(true))
        {
            let server = services.server.clone();
            let remedy = for_setting(facts, origin, fixed("winhttp_proxy_off"));
            push(Cause::ServiceProxy { server }, origin, remedy);
        }
    }
}
