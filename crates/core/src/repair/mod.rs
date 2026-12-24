//! The guided repair of the network: from what the probes say to the next thing to offer. ARCHITECTURE
//! "Network repair" describes the whole; `mend-win` carries it out.

mod diagnose;

use std::{cmp::Reverse, net::IpAddr};

use serde::Serialize;

pub use diagnose::{diagnose, reach};

use crate::{
    catalogue::{self, Entry},
    contract::{Scope, Target},
    probe::{
        Answer,
        network::{
            Address, CertificateFault, DnsSettings, Gateway, Hosts, HostsEntry, Https, Link,
            Lookup, Management, Origin, ProxySettings, Tunnel,
        },
    },
};

/// Declares one answer for each question, as a fact that arrives and as a field of all of them.
macro_rules! facts {
    ($($(#[$doc:meta])* $field:ident $name:ident: $answer:ty,)*) => {
        /// What the probes have said about the network.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Facts {
            $($(#[$doc])* pub $field: Answer<$answer>,)*
        }

        /// One of `Facts`, as it arrives.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Fact {
            $($name(Answer<$answer>),)*
        }

        /// Names one of `Facts`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Part {
            $($name,)*
        }

        impl Facts {
            /// Before the first answer. Nothing here reads as "nothing wrong".
            pub fn unread() -> Self {
                Self { $($field: Answer::Failed("not read yet".into()),)* }
            }

            pub fn take(&mut self, fact: Fact) {
                match fact {
                    $(Fact::$name(answer) => self.$field = answer,)*
                }
            }
        }
    };
}

facts! {
    link Link: Vec<Link>,
    addresses Addresses: Vec<Address>,
    gateways Gateways: Vec<Gateway>,
    system_dns SystemDns: Lookup,
    other_dns OtherDns: Lookup,
    /// The way the user's programs take.
    https Https: Https,
    /// Past every proxy setting.
    direct Direct: Https,
    proxy Proxy: ProxySettings,
    dns Dns: DnsServers,
    tunnels Tunnels: Vec<Tunnel>,
    hosts Hosts: Hosts,
    management Management: Management,
}

/// The DNS settings, and whether the servers that somebody set by hand reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsServers {
    pub settings: DnsSettings,
    /// `Some(false)` only with proof that nobody is there: silence may be the network's fault.
    pub replies: Vec<(IpAddr, Option<bool>)>,
}

/// Whether the internet works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    Works,
    Broken,
    /// The check itself could not be read.
    Unknown,
}

/// A step of the way to the internet, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Link,
    Address,
    Gateway,
    Dns,
    Site,
    Proxy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub step: Step,
    pub cause: Cause,
    pub certainty: Certainty,
    /// For a setting: who seems to have made it.
    pub origin: Option<Origin>,
    pub remedy: Remedy,
}

/// The names are keys for the texts of the window, the fields are what those texts mention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Cause {
    /// This could not be read, or not all of it. `status` is that of `Answer`.
    Unread {
        part: Part,
        status: &'static str,
    },
    /// No cable, no Wi-Fi, no line.
    NoLink,
    /// The adapter is off or has a problem. `code` is that of Device Manager, 22 for "off".
    AdapterProblem {
        adapter: String,
        code: u32,
    },
    /// Nobody gave the adapter an address.
    NoAddress {
        adapter: String,
    },
    /// Another device has the same address.
    SameAddress {
        adapter: String,
        ip: IpAddr,
    },
    NoGateway {
        adapter: String,
    },
    GatewaySilent {
        adapter: String,
        ip: IpAddr,
    },
    /// No DNS server is set at all.
    NoDnsServers {
        adapter: String,
    },
    /// The DNS servers of this adapter do not help.
    DnsServers {
        adapter: String,
        servers: Vec<IpAddr>,
    },
    /// Company policy names the DNS servers.
    DnsPolicy {
        servers: String,
    },
    /// These lines of the hosts file send the site elsewhere.
    HostsLines {
        site: &'static str,
        lines: Vec<HostsEntry>,
    },
    /// Something answers in the site's place. `date` means that the clock of this PC is wrong.
    Certificate {
        fault: CertificateFault,
    },
    /// `status` is what the proxy itself answered: 407 when it wants a password.
    Proxy {
        server: String,
        status: Option<u16>,
    },
    ProxyScript {
        address: String,
    },
    /// Windows looks for a proxy in the network by itself, and the way it finds does not work.
    ProxySearch,
    /// The proxy of Windows services, such as Windows Update.
    ServiceProxy {
        server: String,
    },
    Tunnel {
        adapter: String,
        description: String,
        up: bool,
        carries_internet: bool,
    },
    /// Windows may remember a wrong address.
    DnsCache,
    /// Nothing is wrong with it to be seen. A restart often helps.
    Adapter {
        adapter: String,
    },
    /// Programs reach nothing although the router answers.
    Winsock,
    /// The router answers and nothing behind it does.
    BeyondRouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Certainty {
    /// One of several things that fit.
    Possible,
    Likely,
    /// The setting alone is enough to break the way.
    Sure,
}

/// What a change is made with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fix {
    pub entry: &'static str,
    pub targets: Vec<Target>,
}

impl Fix {
    pub fn entry(&self) -> Option<&'static Entry> {
        catalogue::find(self.entry)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Remedy {
    Offer(Fix),
    /// Explained. Offered only when the person picks it.
    AskFirst(Fix, Why),
    Nothing(Why),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The app has no change for it. The person has to act.
    NoEntry,
    /// In use: what the setting points to answers.
    OnPurpose,
    MayBeOnPurpose,
    /// Only the administrator who set the policy can change it.
    Policy,
    /// A company runs this PC.
    Managed,
    /// Whether a company runs this PC could not be read.
    ManagementUnread,
    /// Something that would decide could not be read.
    Unread,
}

impl Finding {
    /// The change that belongs to the finding, whoever has to ask for it.
    pub fn fix(&self) -> Option<&Fix> {
        match &self.remedy {
            Remedy::Offer(fix) | Remedy::AskFirst(fix, _) => Some(fix),
            Remedy::Nothing(_) => None,
        }
    }
}

/// The finding whose change is offered next, the least invasive first. None once the internet works, and
/// none while nobody knows whether it does. `tried` holds what was offered before.
pub fn next<'a>(reach: Reach, findings: &'a [Finding], tried: &[Fix]) -> Option<&'a Finding> {
    if reach != Reach::Broken {
        return None;
    }
    findings
        .iter()
        .filter_map(|finding| match &finding.remedy {
            Remedy::Offer(fix) if !tried.contains(fix) => {
                let entry = fix.entry()?;
                let rank = (
                    !entry.can_be_undone(),
                    entry.risk as u8,
                    // The user's own settings need no administrator.
                    entry.scope == Scope::System,
                    Reverse(finding.certainty),
                );
                Some((rank, finding))
            }
            _ => None,
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, finding)| finding)
}

/// What a change has brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Helped {
    /// The internet works.
    Back,
    /// A cause that was certain is gone. Something else is wrong too.
    Fixed,
    /// The change is to be undone.
    NoHelp,
    /// The check could not be read.
    Unknown,
}

/// `facts` were read after the change for `finding`.
pub fn judge(finding: &Finding, facts: &Facts) -> Helped {
    if !setting_was_read(finding, facts) {
        return Helped::Unknown;
    }
    let gone = !diagnose(facts)
        .iter()
        .any(|now| now.fix().is_some() && now.fix() == finding.fix());
    match reach(facts) {
        Reach::Unknown => Helped::Unknown,
        Reach::Works if gone => Helped::Back,
        Reach::Broken if gone && finding.certainty == Certainty::Sure => Helped::Fixed,
        _ => Helped::NoHelp,
    }
}

/// A cause also vanishes from the findings when its setting could not be read again.
fn setting_was_read(finding: &Finding, facts: &Facts) -> bool {
    match finding.cause {
        Cause::Proxy { .. } | Cause::ProxyScript { .. } | Cause::ServiceProxy { .. } => facts
            .proxy
            .data()
            .is_some_and(|proxy| proxy.user.data().is_some() && services_were_read(proxy)),
        Cause::DnsServers { .. } => facts.dns.data().is_some(),
        // Without the last such line the file may have no entry left, or be gone.
        Cause::HostsLines { .. } => {
            matches!(
                facts.hosts,
                Answer::Data(_) | Answer::Empty | Answer::Unsupported
            )
        }
        _ => true,
    }
}

fn services_were_read(proxy: &ProxySettings) -> bool {
    proxy.services.data().is_some() || proxy.services == Answer::Empty
}
