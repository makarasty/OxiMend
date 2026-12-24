//! Everything `OxiMend` can change. What is not listed here cannot be done, whoever asks.

use crate::contract::{Bytes, CancelType, Hive, Precondition, Reason, Scope, Target, Value};

const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: &'static str,
    pub scope: Scope,
    pub risk: Risk,
    pub target: TargetRule,
    pub permitted: Permitted,
    pub preconditions: &'static [Precondition],
    pub cancel: CancelType,
    /// The step to run again after the change.
    pub verify: Check,
    /// The change is complete only after Windows restarts.
    pub needs_restart: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    /// One setting, nothing stops working meanwhile.
    Low,
    /// The connection drops for a moment.
    Medium,
    /// Other programs may need repair afterwards.
    High,
}

/// A step of the network check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Address,
    SystemDns,
    Https,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TargetRule {
    /// A value of the user's own Internet Settings key.
    InternetSetting(&'static str),
    HostsLine,
    AdapterDns,
    Adapter,
    WinHttpProxy,
    DnsCache,
    WinsockCatalog,
}

impl TargetRule {
    /// The one target of the entry, or `None` when the worker has to list them and hand out tokens.
    pub fn fixed(&self) -> Option<Target> {
        match self {
            Self::InternetSetting(name) => Some(Target::RegistryValue {
                hive: Hive::CurrentUser,
                key: INTERNET_SETTINGS.into(),
                name: (*name).into(),
            }),
            Self::WinHttpProxy => Some(Target::WinHttpProxy),
            Self::DnsCache => Some(Target::DnsCache),
            Self::WinsockCatalog => Some(Target::WinsockCatalog),
            Self::HostsLine | Self::AdapterDns | Self::Adapter => None,
        }
    }

    pub fn fits(&self, target: &Target) -> bool {
        match self {
            Self::HostsLine => matches!(target, Target::HostsLine { .. }),
            Self::AdapterDns => matches!(target, Target::AdapterDns { .. }),
            Self::Adapter => matches!(target, Target::Adapter { .. }),
            _ => self.fixed().as_ref() == Some(target),
        }
    }
}

/// The value an entry may write.
#[derive(Debug, PartialEq, Eq)]
pub enum Permitted {
    Dword(u32),
    Absent,
    /// The present hosts line behind a `#`. The text stays in the file for the user to see.
    CommentedOut,
    Done,
}

impl Entry {
    /// The only value the entry may write over `present`, or why there is none.
    pub fn new_value(&self, present: &Value) -> Result<Value, Reason> {
        let new = match self.permitted {
            // Windows reads a missing switch as off.
            Permitted::Dword(0) if *present == Value::Absent => return Err(Reason::AlreadySet),
            Permitted::Dword(number) => Value::dword(number),
            Permitted::Absent => Value::Absent,
            Permitted::CommentedOut => match present {
                Value::Line(Bytes(line)) if is_active(line) => {
                    Value::Line(Bytes([b"# ", line.as_slice()].concat()))
                }
                _ => return Err(Reason::AlreadySet),
            },
            // An adapter that is down was switched off by somebody. Restarting it would switch it on.
            Permitted::Done if *present == Value::AdapterDown => {
                return Err(Reason::ValueNotPermitted);
            }
            Permitted::Done => Value::Done,
        };
        if *present == Value::Extended {
            return Err(Reason::WouldLoseSettings);
        }
        if *present == new {
            return Err(Reason::AlreadySet);
        }
        Ok(new)
    }

    pub fn can_be_undone(&self) -> bool {
        self.permitted != Permitted::Done
    }
}

/// Windows skips blank hosts lines and everything after a `#`.
fn is_active(line: &[u8]) -> bool {
    !matches!(line.trim_ascii_start().first(), None | Some(b'#'))
}

pub fn find(id: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|entry| entry.id == id)
}

pub static ENTRIES: &[Entry] = &[
    Entry {
        id: "user_proxy_off",
        scope: Scope::User,
        risk: Risk::Low,
        target: TargetRule::InternetSetting("ProxyEnable"),
        permitted: Permitted::Dword(0),
        preconditions: &[Precondition::ProxyIsPerUser],
        cancel: CancelType::Never,
        verify: Check::Https,
        needs_restart: false,
    },
    Entry {
        id: "user_proxy_script_off",
        scope: Scope::User,
        risk: Risk::Low,
        target: TargetRule::InternetSetting("AutoConfigURL"),
        permitted: Permitted::Absent,
        preconditions: &[Precondition::ProxyIsPerUser],
        cancel: CancelType::Never,
        verify: Check::Https,
        needs_restart: false,
    },
    Entry {
        id: "hosts_line_off",
        scope: Scope::System,
        risk: Risk::Low,
        target: TargetRule::HostsLine,
        permitted: Permitted::CommentedOut,
        preconditions: &[Precondition::HostsIsWritable],
        cancel: CancelType::Never,
        verify: Check::SystemDns,
        needs_restart: false,
    },
    Entry {
        id: "adapter_dns_automatic",
        scope: Scope::System,
        risk: Risk::Low,
        target: TargetRule::AdapterDns,
        permitted: Permitted::Absent,
        preconditions: &[Precondition::AddressIsAutomatic],
        cancel: CancelType::Never,
        verify: Check::SystemDns,
        needs_restart: false,
    },
    Entry {
        id: "dns_cache_flush",
        scope: Scope::System,
        risk: Risk::Low,
        target: TargetRule::DnsCache,
        permitted: Permitted::Done,
        preconditions: &[],
        cancel: CancelType::Never,
        verify: Check::SystemDns,
        needs_restart: false,
    },
    Entry {
        id: "adapter_restart",
        scope: Scope::System,
        risk: Risk::Medium,
        target: TargetRule::Adapter,
        permitted: Permitted::Done,
        preconditions: &[],
        cancel: CancelType::Never,
        verify: Check::Address,
        needs_restart: false,
    },
    Entry {
        id: "winhttp_proxy_off",
        scope: Scope::System,
        risk: Risk::Low,
        target: TargetRule::WinHttpProxy,
        permitted: Permitted::Absent,
        preconditions: &[],
        cancel: CancelType::Never,
        verify: Check::Https,
        needs_restart: false,
    },
    // Removes the network filters other programs installed: some VPNs, antiviruses, parental controls.
    Entry {
        id: "winsock_reset",
        scope: Scope::System,
        risk: Risk::High,
        target: TargetRule::WinsockCatalog,
        permitted: Permitted::Done,
        preconditions: &[],
        cancel: CancelType::Never,
        verify: Check::Https,
        needs_restart: true,
    },
];
