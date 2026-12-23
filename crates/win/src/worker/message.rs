//! What the two sides say. The first line each way is fixed here; the rest is a type of the caller.

use serde::{Deserialize, Serialize};

pub const PROTOCOL: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    En,
    Ru,
}

/// The app's first line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Opening {
    Hello { protocol: u32, language: Language },
}

/// The worker's answer to it. After anything but `Ready` the worker leaves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Welcome {
    Ready {},
    /// Another worker holds the lock.
    Busy {},
    /// Another program holds a folder or file open where the protected folder has to be. Only its end
    /// or a restart of the PC helps.
    FolderHeld {},
    WrongProtocol {
        protocol: u32,
    },
    /// The protected folder cannot be used.
    Failed {
        error: String,
    },
}

/// What the app may say while a request runs. The worker acts on it at once and does not queue it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    /// Stop every request sent so far.
    Cancel {},
}

// The empty braces matter: serde does not refuse extra fields on a variant without them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Ping {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Pong {},
}
