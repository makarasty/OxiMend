//! What the app, the worker and the journal say to each other. The JSON of every type here is fixed by
//! `tests/contract.rs`: a change there breaks an older journal or a worker of another version.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::journal::{ChangeId, SessionId, State};

pub const PROTOCOL: u32 = 1;
/// Longest message in bytes, its line end included.
pub const MAX_MESSAGE: usize = 1 << 20;

/// Names a catalogue entry. Text, not an enum: a journal may name an entry this version no longer has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntryId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// The user's own settings. The app changes them: in the worker, `HKEY_CURRENT_USER` may belong to
    /// the administrator who approved the prompt.
    User,
    System,
}

/// Raw bytes, written to JSON as lowercase hex.
#[derive(Clone, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bytes({self})")
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        let digit = |b: u8| char::from(b).to_digit(16);
        let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
        let bytes = pairs
            .iter()
            .map(|&[high, low]| u8::try_from(digit(high)? * 16 + digit(low)?).ok());
        match bytes.collect() {
            Some(bytes) if rest.is_empty() => Ok(Self(bytes)),
            _ => Err(de::Error::custom("not hex")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpFamily {
    V4,
    V6,
}

/// The exact thing a change touches. An adapter is its interface GUID, in braces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Target {
    RegistryValue {
        hive: Hive,
        key: String,
        name: String,
    },
    /// One line of the hosts file, counted from 0. Repairs never add or remove lines, so the number
    /// holds until somebody else edits the file.
    HostsLine {
        line: u32,
    },
    /// The servers set by hand on an adapter.
    AdapterDns {
        adapter: String,
        family: IpFamily,
    },
    Adapter {
        adapter: String,
    },
    WinHttpProxy,
    DnsCache,
    WinsockCatalog,
}

impl Target {
    pub fn scope(&self) -> Scope {
        match self {
            Self::RegistryValue {
                hive: Hive::CurrentUser,
                ..
            } => Scope::User,
            _ => Scope::System,
        }
    }
}

/// What a target holds. A missing value and an empty one are different.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Value {
    /// No such registry value or hosts line, no `WinHTTP` proxy, no DNS server set by hand.
    Absent,
    /// The type number and the bytes as Windows stores them, so undo restores malformed data too.
    Registry {
        kind: u32,
        data: Bytes,
    },
    /// A hosts line without its line end. The file has no declared encoding.
    Line(Bytes),
    /// DNS servers as Windows returned them. Never empty: that is `Absent`.
    Servers(String),
    Proxy {
        server: String,
        bypass: Option<String>,
    },
    AdapterUp,
    /// Also the half-done state of an adapter restart.
    AdapterDown,
    /// The target has no state to read, such as the DNS cache.
    Unknown,
    /// The new value of an action: restart, flush, reset. It cannot be undone.
    Done,
}

impl Value {
    /// `REG_DWORD`
    pub fn dword(number: u32) -> Self {
        Self::Registry {
            kind: 4,
            data: Bytes(number.to_le_bytes().to_vec()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelType {
    AtOnce,
    /// Between two steps, never inside one.
    AtSafePoint,
    Never,
}

/// Stands for a thing that exists only on this PC. `worker` differs for each run of the worker, so a
/// token kept from an earlier run cannot name something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Token {
    pub worker: u64,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub entry: EntryId,
    /// Needed when the entry works on something the worker listed.
    pub token: Option<Token>,
    pub value: Value,
}

/// One listed thing an entry can be applied to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub token: Token,
    pub target: Target,
    pub present: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    En,
    Ru,
}

/// What the probe said when it ran again after a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Verified,
    NotVerified,
    NeedsRestart,
}

/// From the app to the worker, one JSON object per line. The first is `Hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Request {
    Hello {
        protocol: u32,
        language: Language,
    },
    /// List what an entry can be applied to. Earlier tokens of that entry stop working.
    Targets {
        entry: EntryId,
    },
    Apply {
        plan: Plan,
    },
    /// The app ran the probe again. The worker has no network code and cannot do it for a network repair.
    Checked {
        change: ChangeId,
        verdict: Verdict,
    },
    Cancel,
    /// `keep` holds the changes the user chose to leave after `Reply::UndoStopped`.
    Undo {
        session: SessionId,
        keep: Vec<ChangeId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Reply {
    Hello {
        protocol: u32,
    },
    /// Another worker holds the journal. This one changes nothing and exits.
    Busy,
    Targets {
        offers: Vec<Offer>,
    },
    /// The step being worked on, counted from 0.
    Progress {
        step: u32,
        of: u32,
    },
    Result {
        change: ChangeId,
        state: State,
    },
    Refused(Refusal),
    /// The user said no in the worker's own dialog.
    Declined,
    /// The value is no longer the one we wrote, so undo left it alone.
    UndoStopped {
        change: ChangeId,
        present: Value,
    },
    Failed(Fault),
    Finished,
}

/// Why a plan was refused. One bad step refuses the whole plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    /// Counted from 0.
    pub step: u32,
    pub reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum Reason {
    EmptyPlan,
    UnknownEntry,
    /// A user setting sent to the worker, or a system setting to the app's own executor.
    WrongScope,
    /// Missing, not handed out for this entry, or replaced by a newer list.
    StaleToken,
    /// The entry has one fixed target, so a token is a mistake.
    UnexpectedToken,
    ValueNotPermitted,
    AlreadySet,
    SameTargetTwice,
    NotMet(Precondition),
    /// The value moved between the check and the change.
    Changed,
    Unreadable(Fault),
}

/// What has to be true on the PC before an entry may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precondition {
    /// Without DHCP or router advertisements, "automatic" would leave the adapter with no DNS at all.
    AddressIsAutomatic,
    /// A policy can make Windows ignore the user's own proxy settings.
    ProxyIsPerUser,
}

/// Why Windows did not do what was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Fault {
    AccessDenied,
    /// The adapter was unplugged, the file is gone.
    Gone,
    Timeout,
    /// A Windows error code.
    Os(u32),
}
