//! The worker's first answer. All other messages are those of `mend_core::contract`.

use mend_core::contract::Reply;
use serde::{Deserialize, Serialize};

/// `Reply::Hello` when the worker is ready, or has another protocol number and leaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Welcome {
    Contract(Reply),
    Trouble(Trouble),
}

/// What the contract has no word for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trouble {
    /// Another program holds a folder or file open where the protected folder has to be. Only its end
    /// or a restart of the PC helps.
    FolderHeld {},
}
