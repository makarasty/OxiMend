//! Programs that start with Windows.

use serde::{Deserialize, Serialize};

use super::Answer;

/// One place Windows starts programs from. Each answers for itself, so a refused one is seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupSource {
    pub place: StartupPlace,
    pub entries: Answer<Vec<StartupEntry>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupPlace {
    UserRun,
    UserRunOnce,
    UserPolicy,
    UserFolder,
    MachineRun,
    MachineRunOnce,
    MachinePolicy,
    MachineFolder,
    /// The keys 32-bit installers write to.
    MachineRun32,
    MachineRunOnce32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupEntry {
    pub name: String,
    /// The name holds a zero character: Windows starts the entry, but Registry Editor and most
    /// tools do not show it. Malware hides like this.
    pub hidden: bool,
    /// The command line, or the file in a start-up folder. It may hold paths and keys: it goes
    /// through the sanitiser before anything leaves the PC. `None` when it could not be read.
    pub command: Option<String>,
    /// Switched off in Task Manager. `None` when its list could not be read.
    pub disabled: Option<bool>,
}

/// Reads what Task Manager keeps in `StartupApproved` for an entry. The format is not documented:
/// Windows 10 and 11 write an odd first byte for "disabled" and an even one for "enabled".
pub fn is_disabled(record: &[u8]) -> bool {
    record.first().is_some_and(|first| first & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::is_disabled;

    #[test]
    fn only_an_odd_record_is_disabled() {
        assert!(is_disabled(&[3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
        assert!(is_disabled(&[7]));
        assert!(!is_disabled(&[2, 0, 0, 0]));
        assert!(!is_disabled(&[6, 0, 0, 0]));
        assert!(!is_disabled(&[]));
    }
}
