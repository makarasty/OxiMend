//! One line of the journal.

use serde::{Deserialize, Serialize};

use crate::contract::{EntryId, Target, Value};

pub const SCHEMA: u32 = 1;

/// Counts up through the whole journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangeId(pub u64);

/// The changes of one plan. It is the id of the first of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub u64);

/// Every record repeats the whole change, so any one of them is enough to undo it, even in a version
/// whose catalogue has dropped the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub change: ChangeId,
    pub session: SessionId,
    pub user_sid: String,
    pub entry: EntryId,
    pub target: Target,
    pub old: Value,
    pub new: Value,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Written before anything is touched.
    Prepared,
    Applied,
    /// The old value is still there.
    NotApplied,
    /// After an interruption the target holds neither value, or cannot say what happened.
    Unclear,
    Verified,
    NotVerified,
    NeedsRestart,
    UndoPrepared,
    Undone,
}
