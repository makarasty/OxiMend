//! Drive health: the parsing of what the drives themselves report.

use serde::{Deserialize, Serialize};

use super::{Answer, u32_at};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drive {
    pub model: Answer<Model>,
    pub health: Answer<Health>,
}

/// Leaves the serial number out on purpose: nothing needs it and it identifies the PC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    pub bus: Bus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bus {
    Nvme,
    Sata,
    /// Behind a RAID driver, such as Intel RST: the drive itself may be of either kind.
    Raid,
    Usb,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Nvme(NvmeHealth),
    Sata(SataHealth),
    /// Windows has switched the drive off to save power. It was not asked: that would wake it.
    Asleep,
}

/// Facts from the SMART / Health Information log of an `NVMe` drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvmeHealth {
    pub warnings: Vec<NvmeWarning>,
    /// Missing when the drive has no sensor.
    pub celsius: Option<i32>,
    pub spare_percent: u8,
    pub spare_threshold_percent: u8,
    /// Of the write life the vendor promised. May pass 100.
    pub used_percent: u8,
    pub power_on_hours: u64,
    pub unsafe_shutdowns: u64,
    pub media_errors: u64,
    /// Minutes spent above the warning and the critical temperature.
    pub hot_minutes: u32,
    pub critical_minutes: u32,
}

/// What the drive itself calls critical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NvmeWarning {
    SpareLow,
    Temperature,
    Unreliable,
    ReadOnly,
    MemoryBackupFailed,
    /// The persistent memory region turned read-only or unreliable.
    PersistentMemory,
    /// A bit that had no meaning when this was written.
    Other,
}

/// In the order of the bits of `CriticalWarning` in `NVME_HEALTH_INFO_LOG`. Windows' header stops at
/// the fifth; the sixth is `NVME_SMART_CRIT_PMR_RO` in libnvme.
const WARNINGS: [NvmeWarning; 8] = [
    NvmeWarning::SpareLow,
    NvmeWarning::Temperature,
    NvmeWarning::Unreliable,
    NvmeWarning::ReadOnly,
    NvmeWarning::MemoryBackupFailed,
    NvmeWarning::PersistentMemory,
    NvmeWarning::Other,
    NvmeWarning::Other,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SataHealth {
    /// The drive's own verdict.
    pub predicts_failure: Answer<bool>,
    pub attributes: Answer<Vec<SataAttribute>>,
}

/// One SMART attribute. The meaning of `raw` is the vendor's; 5, 197 and 198 count bad sectors on
/// nearly every drive, 199 counts errors on the cable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SataAttribute {
    pub id: u8,
    pub value: u8,
    pub worst: u8,
    pub raw: u64,
}

const SECTOR: usize = 512;

/// Reads a `STORAGE_DEVICE_DESCRIPTOR`.
pub fn parse_model(buffer: &[u8]) -> Option<Model> {
    let text = |field| {
        let start = usize::try_from(u32_at(buffer, field)?).ok()?;
        // 0 means the drive did not say.
        let rest = buffer.get(start..).filter(|_| start != 0)?;
        let end = rest.iter().position(|&byte| byte == 0)?;
        Some(String::from_utf8_lossy(&rest[..end]).trim().to_owned())
    };
    let vendor = text(12).unwrap_or_default();
    let product = text(16).unwrap_or_default();
    // The numbers are STORAGE_BUS_TYPE.
    let bus = match u32_at(buffer, 28)? {
        17 => Bus::Nvme,
        3 | 11 => Bus::Sata,
        8 => Bus::Raid,
        7 => Bus::Usb,
        _ => Bus::Other,
    };
    Some(Model {
        name: format!("{vendor} {product}").trim().to_owned(),
        bus,
    })
}

/// Reads a `STORAGE_PROTOCOL_DATA_DESCRIPTOR` that carries an `NVME_HEALTH_INFO_LOG`.
pub fn parse_nvme(buffer: &[u8]) -> Option<NvmeHealth> {
    // The offset counts from STORAGE_PROTOCOL_SPECIFIC_DATA, which follows version and size.
    const DATA: usize = 8;
    const DATA_SIZE: usize = 40;
    let offset = usize::try_from(u32_at(buffer, DATA + 16)?).ok()?;
    let length = usize::try_from(u32_at(buffer, DATA + 20)?).ok()?;
    if offset < DATA_SIZE || length < SECTOR {
        return None;
    }
    let start = DATA.checked_add(offset)?;
    let log = buffer.get(start..start.checked_add(SECTOR)?)?;
    // A driver that only pretends to know the command returns zeros. A real drive has some spare.
    if log.iter().all(|&byte| byte == 0) {
        return None;
    }
    let kelvin = i32::from(u16::from_le_bytes([log[1], log[2]]));
    Some(NvmeHealth {
        warnings: (0..)
            .zip(WARNINGS)
            .filter(|(bit, _)| log[0] >> bit & 1 == 1)
            .map(|(_, warning)| warning)
            .collect(),
        celsius: (kelvin != 0).then_some(kelvin - 273),
        spare_percent: log[3],
        spare_threshold_percent: log[4],
        used_percent: log[5],
        power_on_hours: counter(log, 128)?,
        unsafe_shutdowns: counter(log, 144)?,
        media_errors: counter(log, 160)?,
        hot_minutes: u32_at(log, 192)?,
        critical_minutes: u32_at(log, 196)?,
    })
}

/// A 128-bit counter, held at the largest `u64`.
fn counter(log: &[u8], at: usize) -> Option<u64> {
    let bytes: [u8; 16] = log.get(at..at + 16)?.try_into().ok()?;
    Some(u64::try_from(u128::from_le_bytes(bytes)).unwrap_or(u64::MAX))
}

/// Reads a `STORAGE_PREDICT_FAILURE`: the verdict, and the attributes where the driver passes the
/// drive's SMART sector along.
pub fn parse_prediction(buffer: &[u8]) -> Option<(bool, Option<Vec<SataAttribute>>)> {
    let verdict = u32_at(buffer, 0)? != 0;
    Some((verdict, buffer.get(4..).and_then(parse_attributes)))
}

/// Reads the `SENDCMDOUTPARAMS` that `SMART_RCV_DRIVE_DATA` returns.
pub fn parse_smart_reply(buffer: &[u8]) -> Option<Vec<SataAttribute>> {
    // DRIVERSTATUS starts with the driver's error code.
    if *buffer.get(4)? != 0 {
        return None;
    }
    parse_attributes(buffer.get(16..)?)
}

/// Reads the drive's SMART sector. `None` when its checksum is wrong or it names no attribute.
fn parse_attributes(sector: &[u8]) -> Option<Vec<SataAttribute>> {
    let sector = sector.get(..SECTOR)?;
    if sector
        .iter()
        .fold(0_u8, |sum, &byte| sum.wrapping_add(byte))
        != 0
    {
        return None;
    }
    let attributes: Vec<_> = sector[2..362]
        .as_chunks::<12>()
        .0
        .iter()
        .filter(|entry| entry[0] != 0)
        .map(|entry| SataAttribute {
            id: entry[0],
            value: entry[3],
            worst: entry[4],
            raw: entry[5..11]
                .iter()
                .rev()
                .fold(0, |raw, &byte| raw << 8 | u64::from(byte)),
        })
        .collect();
    (!attributes.is_empty()).then_some(attributes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::tests::noise;

    // Every fixture is made up.

    fn nvme(edit: impl FnOnce(&mut [u8])) -> Vec<u8> {
        let mut log = [0; SECTOR];
        log[1..3].copy_from_slice(&313_u16.to_le_bytes());
        log[3..6].copy_from_slice(&[90, 10, 7]);
        log[128..130].copy_from_slice(&1234_u16.to_le_bytes());
        log[144] = 5;
        log[160] = 2;
        log[192] = 60;
        log[196] = 3;
        edit(&mut log);
        let mut buffer = Vec::new();
        for field in [48_u32, 48, 3, 2, 2, 0, 40, 512, 0, 0, 0, 0] {
            buffer.extend(field.to_le_bytes());
        }
        buffer.extend(log);
        buffer
    }

    fn sector(attributes: &[[u8; 12]]) -> Vec<u8> {
        let mut sector = vec![0; SECTOR];
        sector[0] = 16;
        for (slot, attribute) in sector[2..362].chunks_mut(12).zip(attributes) {
            slot.copy_from_slice(attribute);
        }
        let sum = sector
            .iter()
            .fold(0_u8, |sum, &byte| sum.wrapping_add(byte));
        sector[SECTOR - 1] = 0_u8.wrapping_sub(sum);
        sector
    }

    const BAD_SECTORS: [u8; 12] = [5, 0x33, 0, 98, 97, 0x10, 0x27, 0, 0, 0, 0, 0];

    #[test]
    fn a_healthy_nvme_log_is_read() {
        let health = parse_nvme(&nvme(|_| {})).unwrap();
        assert_eq!(
            health,
            NvmeHealth {
                warnings: vec![],
                celsius: Some(40),
                spare_percent: 90,
                spare_threshold_percent: 10,
                used_percent: 7,
                power_on_hours: 1234,
                unsafe_shutdowns: 5,
                media_errors: 2,
                hot_minutes: 60,
                critical_minutes: 3,
            }
        );
    }

    #[test]
    fn nvme_warnings_and_odd_values_are_kept_apart() {
        let health = parse_nvme(&nvme(|log| log[0] = 0b1101)).unwrap();
        assert_eq!(
            health.warnings,
            [
                NvmeWarning::SpareLow,
                NvmeWarning::Unreliable,
                NvmeWarning::ReadOnly
            ]
        );
        let health = parse_nvme(&nvme(|log| log[0] = 0b1010_0000)).unwrap();
        assert_eq!(
            health.warnings,
            [NvmeWarning::PersistentMemory, NvmeWarning::Other]
        );
        let health = parse_nvme(&nvme(|log| {
            log[1..3].fill(0);
            log[160..176].fill(0xFF);
        }))
        .unwrap();
        assert_eq!((health.celsius, health.media_errors), (None, u64::MAX));
    }

    #[test]
    fn a_short_or_corrupt_nvme_answer_is_refused() {
        let whole = nvme(|_| {});
        for length in 0..whole.len() {
            assert_eq!(parse_nvme(&whole[..length]), None, "{length}");
        }
        assert_eq!(parse_nvme(&nvme(|log| log.fill(0))), None);
        // Offset, then length.
        for (at, value) in [
            (24, 0),
            (24, 39),
            (24, 41),
            (24, u32::MAX),
            (28, 511),
            (28, 0),
        ] {
            let mut broken = whole.clone();
            broken[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
            assert_eq!(parse_nvme(&broken), None, "{at} {value}");
        }
    }

    #[test]
    fn sata_attributes_are_read_from_both_sources() {
        let want = vec![SataAttribute {
            id: 5,
            value: 98,
            worst: 97,
            raw: 10_000,
        }];
        let sector = sector(&[BAD_SECTORS]);
        let mut prediction = 1_u32.to_le_bytes().to_vec();
        prediction.extend(&sector);
        assert_eq!(
            parse_prediction(&prediction),
            Some((true, Some(want.clone())))
        );

        let mut reply = vec![0; 16];
        reply.extend(&sector);
        assert_eq!(parse_smart_reply(&reply), Some(want));
        reply[4] = 1;
        assert_eq!(parse_smart_reply(&reply), None);
    }

    #[test]
    fn a_wrong_checksum_keeps_only_the_verdict() {
        let mut prediction = vec![0; 4];
        prediction.extend(sector(&[BAD_SECTORS]));
        prediction[20] ^= 1;
        assert_eq!(parse_prediction(&prediction), Some((false, None)));
        // Zeros have a right checksum and no attributes.
        assert_eq!(parse_prediction(&[0; 516]), Some((false, None)));
        assert_eq!(parse_prediction(&[1, 0, 0, 0]), Some((true, None)));
        assert_eq!(parse_prediction(&[1, 0, 0]), None);
    }

    #[test]
    fn the_model_is_read_without_the_serial_number() {
        let mut buffer = vec![0; 36];
        buffer[16] = 36;
        buffer[24] = 48;
        buffer[28] = 17;
        buffer.extend(b"Example SSD\0SERIAL\0");
        let model = parse_model(&buffer).unwrap();
        assert_eq!((model.name.as_str(), model.bus), ("Example SSD", Bus::Nvme));
        // The name runs off the end.
        assert_eq!(parse_model(&buffer[..40]).unwrap().name, "");
        assert_eq!(parse_model(&buffer[..31]), None);
    }

    #[test]
    fn no_buffer_breaks_the_parsers() {
        for bytes in noise(700) {
            let _ = parse_model(&bytes);
            let _ = parse_nvme(&bytes);
            let _ = parse_prediction(&bytes);
            let _ = parse_smart_reply(&bytes);
        }
        // Whole answers with a few bytes changed get past the first checks.
        let (nvme, mut smart) = (nvme(|_| {}), vec![0; 16]);
        smart.extend(sector(&[BAD_SECTORS]));
        for bytes in noise(8) {
            for whole in [&nvme, &smart] {
                let mut broken = whole.clone();
                for pair in bytes.as_chunks::<2>().0 {
                    let at = usize::from(pair[0]) % broken.len();
                    broken[at] = pair[1];
                }
                let _ = parse_model(&broken);
                let _ = parse_nvme(&broken);
                let _ = parse_prediction(&broken);
                let _ = parse_smart_reply(&broken);
            }
        }
    }
}
