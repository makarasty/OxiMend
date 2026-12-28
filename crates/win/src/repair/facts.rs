//! Reads everything the rules want to know, side by side.

use std::{
    io::ErrorKind,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket},
    thread,
    time::Duration,
};

use mend_core::{
    probe::{
        Answer, Limits,
        network::{Hosts, HostsEntry, Lookup, SITES},
    },
    repair::{DnsServers, Fact},
};

use crate::probe::network::{self, PUBLIC_DNS, Route};

/// Longer than Windows itself waits for a DNS server that is silent, so that the next look does not
/// find the last question still running. That took 12 s on Windows Server 2025, with one server and
/// with three (CI run 51557151176).
pub const LIMITS: Limits = Limits {
    time: Duration::from_secs(15),
    items: 64,
};

/// A block list has more entries than anything else has items. The probe already limits the size of the
/// file, and only the entries for the sites of the check are kept.
const WHOLE_HOSTS: usize = usize::MAX;

const READS: [fn(Limits) -> Fact; 13] = [
    |limits| Fact::Link(network::link(limits)),
    |limits| Fact::Addresses(network::addresses(limits)),
    |limits| Fact::Gateways(network::gateways(limits)),
    |limits| Fact::SystemDns(network::system_dns(limits)),
    |limits| Fact::OtherDns(network::other_dns(limits, PUBLIC_DNS)),
    |limits| Fact::Https(network::https(limits, Route::AsConfigured)),
    |limits| Fact::Direct(network::https(limits, Route::Direct)),
    |limits| Fact::Connectivity(network::connectivity(limits)),
    |limits| Fact::Proxy(network::proxy(limits)),
    |limits| Fact::Dns(dns(limits)),
    |limits| Fact::Tunnels(network::tunnels(limits)),
    |limits| Fact::Hosts(hosts(limits)),
    |limits| Fact::Management(network::management(limits)),
];

/// Starts every read on a thread of its own, which hands its fact to `tell`. Returns how many will come.
pub fn start(tell: impl Fn(Fact) + Clone + Send + 'static) -> usize {
    let started = READS.map(|read| {
        let tell = tell.clone();
        let named = thread::Builder::new().name("fact".into());
        named.spawn(move || tell(read(LIMITS))).is_ok()
    });
    started.into_iter().filter(|&started| started).count()
}

fn hosts(limits: Limits) -> Answer<Hosts> {
    let mut answer = network::hosts(Limits {
        items: WHOLE_HOSTS,
        ..limits
    });
    if let Answer::Data(hosts) | Answer::Partial(hosts) = &mut answer {
        let ours = |entry: &HostsEntry| SITES.iter().any(|site| entry.is_for(site));
        hosts.entries.retain(ours);
    }
    answer
}

fn dns(limits: Limits) -> Answer<DnsServers> {
    let mut asked: Vec<IpAddr> = Vec::new();
    let whole = |settings, asked: &[IpAddr]| DnsServers {
        settings,
        replies: replies(limits, asked),
    };
    let answer = network::dns_settings(limits);
    let by_hand = answer.data().into_iter().flat_map(|settings| {
        let fixed = settings.adapters.iter().filter(|adapter| adapter.fixed);
        fixed.flat_map(|adapter| &adapter.servers)
    });
    for server in by_hand {
        if !asked.contains(server) && asked.len() < limits.items {
            asked.push(*server);
        }
    }
    match answer {
        Answer::Data(settings) => Answer::Data(whole(settings, &asked)),
        Answer::Partial(settings) => Answer::Partial(whole(settings, &asked)),
        Answer::Empty => Answer::Empty,
        Answer::AccessDenied => Answer::AccessDenied,
        Answer::Timeout => Answer::Timeout,
        Answer::Unsupported => Answer::Unsupported,
        Answer::Failed(why) => Answer::Failed(why),
    }
}

/// Side by side: each silent one takes its whole time.
fn replies(limits: Limits, servers: &[IpAddr]) -> Vec<(IpAddr, Option<bool>)> {
    thread::scope(|scope| {
        let asked: Vec<_> = servers
            .iter()
            .map(|&server| (server, scope.spawn(move || replies_at(limits, server))))
            .collect();
        asked
            .into_iter()
            .map(|(server, reply)| (server, reply.join().unwrap_or(None)))
            .collect()
    })
}

/// See `DnsServers::replies`.
fn replies_at(limits: Limits, server: IpAddr) -> Option<bool> {
    if server.is_loopback() && nobody_listens(server) {
        return Some(false);
    }
    match network::other_dns(limits, server) {
        // The numbers are DNS_ERROR_RCODE_*: the server spoke, if only to refuse.
        Answer::Data(Lookup::Resolved(_) | Lookup::NoSuchName | Lookup::Failed(9001..=9018)) => {
            Some(true)
        }
        _ => None,
    }
}

/// Whether this PC itself says that its DNS port is closed. A server that is there may keep silent.
fn nobody_listens(server: IpAddr) -> bool {
    const PATIENCE: Duration = Duration::from_millis(500);
    // A question for the root, which any server understands.
    const QUESTION: [u8; 17] = [0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1];
    let own: IpAddr = if server.is_ipv4() {
        Ipv4Addr::LOCALHOST.into()
    } else {
        Ipv6Addr::LOCALHOST.into()
    };
    let asked = UdpSocket::bind((own, 0)).and_then(|socket| {
        socket.connect((server, 53))?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.send(&QUESTION)?;
        socket.recv(&mut [0; 512])
    });
    // Windows reports a closed UDP port of this PC as a connection that was reset.
    asked.is_err_and(|error| error.kind() == ErrorKind::ConnectionReset)
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;

    use super::*;

    /// Any address of the loopback will do, and hardly anybody uses this one.
    #[test]
    fn only_a_closed_port_says_that_nobody_listens() {
        let server: IpAddr = "127.53.0.9".parse().unwrap();
        // Another program may listen at that port of every address.
        let Ok(socket) = UdpSocket::bind((server, 53)) else {
            return;
        };
        assert!(!nobody_listens(server), "it is silent, and it is there");
        drop(socket);
        // On Windows 11 the shared network of virtual machines has that port at an address of its own. Whether
        // it has it at every address cannot be told from here.
        if UdpSocket::bind(("0.0.0.0", 53)).is_ok() {
            assert!(nobody_listens(server));
        }
    }
}
