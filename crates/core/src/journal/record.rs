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

/// Names one start of Windows: the same until the next real restart, different after it. Shutting down
/// with fast startup only puts the kernel to sleep, so it must not change this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BootId(pub String);

/// Every record repeats the whole change, so any one of them is enough to undo it, even in a version
/// whose catalogue has dropped the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub change: ChangeId,
    pub session: SessionId,
    /// When this record was written.
    pub boot: BootId,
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

impl State {
    /// Whether a record with this state can come right after `earlier` of the same change.
    pub(super) fn follows(self, earlier: Option<Self>) -> bool {
        use State::{
            Applied, NeedsRestart, NotApplied, NotVerified, Prepared, Unclear, UndoPrepared,
            Undone, Verified,
        };
        match earlier {
            None => self == Prepared,
            Some(Prepared) => matches!(self, Applied | NeedsRestart | NotApplied | Unclear),
            Some(Applied) => {
                matches!(self, NeedsRestart | NotVerified | Verified | UndoPrepared)
            }
            Some(NeedsRestart) => matches!(self, NotVerified | Verified | UndoPrepared),
            Some(NotVerified) => matches!(self, Verified | UndoPrepared),
            Some(Verified | Unclear) => self == UndoPrepared,
            Some(UndoPrepared) => matches!(self, Undone | Unclear),
            Some(NotApplied | Undone) => false,
        }
    }
}

/// The line of a record: a checksum, a space, the record as JSON.
pub(super) fn encode(record: &Record) -> serde_json::Result<Vec<u8>> {
    let json = serde_json::to_vec(record)?;
    let mut line = format!("{:08x} ", crc32(&json)).into_bytes();
    line.extend(json);
    line.push(b'\n');
    Ok(line)
}

/// The JSON of a line whose checksum is right and whose end is there.
pub(super) fn intact(line: &[u8]) -> Option<&[u8]> {
    let (sum, json) = line.strip_suffix(b"\n")?.split_at_checked(9)?;
    (sum == format!("{:08x} ", crc32(json)).as_bytes()).then_some(json)
}

/// The checksum of zip and PNG files.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |sum, &byte| {
        (0..8).fold(sum ^ u32::from(byte), |sum, _| {
            (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg())
        })
    })
}

#[cfg(test)]
mod tests {
    /// The check value that every description of this checksum gives.
    #[test]
    fn the_checksum_is_the_usual_one() {
        assert_eq!(super::crc32(b"123456789"), 0xcbf4_3926);
    }
}
