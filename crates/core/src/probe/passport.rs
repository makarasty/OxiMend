//! The PC in a few facts.

use serde::{Deserialize, Serialize};

use super::{Answer, u32_at};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    /// The part of the build number that monthly updates raise.
    pub revision: Option<u32>,
    /// Such as "24H2". Missing before 20H2.
    pub release: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    /// PCI vendor and device. Missing for a virtual display.
    pub pci: Option<PciId>,
    pub driver_version: Option<String>,
    /// Device Manager code, such as 43. Missing when the device works.
    pub problem: Option<u32>,
    /// Windows runs it with its fallback driver: no acceleration.
    pub basic_driver: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PciId {
    pub vendor: u16,
    pub device: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// Such as `C:\`.
    pub root: String,
    /// Windows is on it.
    pub system: bool,
    pub space: Answer<Space>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub total_bytes: u64,
    /// What this user may still write, quota included.
    pub free_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPlan {
    pub id: String,
    /// What Windows or its maker has called it. Missing for one of the `STANDARD` plans, which Windows names in
    /// its own language, and when it could not be read.
    pub name: Option<String>,
    /// Missing when a custom plan does not say what it is built on.
    pub kind: Option<PlanKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanKind {
    PowerSaver,
    HighPerformance,
    Balanced,
}

impl PowerPlan {
    /// Balanced, high performance and power saver, as every Windows has them. Any other plan, also one that
    /// is built on them, has a name of its own.
    pub const STANDARD: [&str; 3] = [
        "381b4222-f694-41f0-9685-ff5bb260df2e",
        "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
        "a1841308-3541-4fab-bc81-f71556f20b4a",
    ];
}

impl PlanKind {
    /// The index Windows stores for `GUID_POWERSCHEME_PERSONALITY`, as `powercfg /q` lists it.
    pub fn from_index(index: u32) -> Option<Self> {
        match index {
            0 => Some(Self::PowerSaver),
            1 => Some(Self::HighPerformance),
            2 => Some(Self::Balanced),
            _ => None,
        }
    }
}

/// Counts the records of `GetLogicalProcessorInformationEx(RelationProcessorCore)`: one per core.
/// `None` when the buffer does not add up.
pub fn count_cores(buffer: &[u8]) -> Option<u32> {
    let (mut at, mut cores) = (0, 0);
    while at < buffer.len() {
        let relation = u32_at(buffer, at)?;
        let size = usize::try_from(u32_at(buffer, at + 4)?).ok()?;
        if size < 8 || size > buffer.len() - at {
            return None;
        }
        // RelationProcessorCore is 0.
        cores += u32::from(relation == 0);
        at += size;
    }
    (cores > 0).then_some(cores)
}

/// Reads `PCI\VEN_10DE&DEV_2684&...`.
pub fn pci_id(instance: &str) -> Option<PciId> {
    let instance = instance.to_ascii_uppercase();
    let rest = instance.strip_prefix(r"PCI\VEN_")?;
    let vendor = u16::from_str_radix(rest.get(..4)?, 16).ok()?;
    let rest = rest.get(4..)?.strip_prefix("&DEV_")?;
    let device = u16::from_str_radix(rest.get(..4)?, 16).ok()?;
    Some(PciId { vendor, device })
}

#[cfg(test)]
mod tests {
    use super::{PciId, count_cores, pci_id};
    use crate::probe::tests::noise;

    fn record(relation: u32, size: u32) -> Vec<u8> {
        let mut bytes = relation.to_le_bytes().to_vec();
        bytes.extend(size.to_le_bytes());
        bytes.resize(size as usize, 0);
        bytes
    }

    #[test]
    fn cores_are_counted_by_record() {
        let mut buffer = record(0, 48);
        buffer.extend(record(0, 64));
        buffer.extend(record(3, 48));
        assert_eq!(count_cores(&buffer), Some(2));
    }

    #[test]
    fn a_broken_core_list_is_no_number() {
        assert_eq!(count_cores(&[]), None);
        let mut short = record(0, 48);
        short.pop();
        assert_eq!(count_cores(&short), None);
        let mut endless = record(0, 48);
        endless[4..8].fill(0);
        assert_eq!(count_cores(&endless), None);
        let mut huge = record(0, 48);
        huge[4..8].fill(0xFF);
        assert_eq!(count_cores(&huge), None);
        for bytes in noise(256) {
            let _ = count_cores(&bytes);
        }
    }

    #[test]
    fn pci_ids_come_from_the_instance_name() {
        assert_eq!(
            pci_id(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_A1\4&0&0&0008"),
            Some(PciId {
                vendor: 0x10DE,
                device: 0x2684
            })
        );
        for other in [
            r"ROOT\DISPLAY\0000",
            r"PCI\VEN_10",
            r"PCI\VEN_10DE&DEV_",
            "PCI\\VEN_10D\u{e9}",
            "",
        ] {
            assert_eq!(pci_id(other), None, "{other}");
        }
    }
}
