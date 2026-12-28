//! Whether the hardware is to blame, and how sure that is.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Confirmed,
    Suspected,
    Normal,
    /// Never shown as "fine".
    NotEnoughEvidence,
}

/// One fact behind a verdict. A source that gave no answer is simply not in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Evidence {
    SavingPlan(bool),
    LoadPercent(u8),
    Clock { mhz: u32, base_mhz: u32 },
    ThrottleFlag(bool),
    TemperatureC(i16),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub status: Status,
    pub evidence: Vec<Evidence>,
}

/// Processor facts read at the same moment. `None` is for a source that is missing, refused or late.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThrottleFacts {
    /// The power plan, or the power mode on top of it, trades speed for battery.
    pub saving_plan: Option<bool>,
    pub load_percent: Option<u8>,
    pub mhz: Option<u32>,
    pub base_mhz: Option<u32>,
    pub throttle_flag: Option<bool>,
    pub temperature_c: Option<i16>,
}

/// Processors slow themselves down at a limit that differs by model: usually 100 to 110 on Intel, 95 on
/// recent AMD desktops.
pub const HOT_C: i16 = 95;

/// A clock this close to its base is at its base. The board's clock moves by half a percent on purpose,
/// Windows rounds its counters to whole percents, and nobody feels the rest.
const MARGIN_PERCENT: u64 = 5;

pub fn throttling(facts: &ThrottleFacts) -> Verdict {
    let clock = facts.mhz.zip(facts.base_mhz.filter(|&base| base > 0));
    let evidence = [
        facts.saving_plan.map(Evidence::SavingPlan),
        facts.load_percent.map(Evidence::LoadPercent),
        clock.map(|(mhz, base_mhz)| Evidence::Clock { mhz, base_mhz }),
        facts.throttle_flag.map(Evidence::ThrottleFlag),
        facts.temperature_c.map(Evidence::TemperatureC),
    ];
    let loaded = facts.load_percent.is_some_and(|load| load > 50);
    let cause =
        facts.throttle_flag == Some(true) || facts.temperature_c.is_some_and(|t| t >= HOT_C);
    let slow =
        clock.map(|(mhz, base)| u64::from(mhz) * 100 < u64::from(base) * (100 - MARGIN_PERCENT));
    let status = match (slow, facts.saving_plan, cause) {
        // An idle processor slows down by itself, so nothing can be said without load.
        _ if !loaded => Status::NotEnoughEvidence,
        // It holds its speed, however hot it is.
        (Some(false), _, _) => Status::Normal,
        (Some(true), Some(false), true) => Status::Confirmed,
        (Some(true), Some(false), false) | (Some(true), None, true) => Status::Suspected,
        // The clock is not known, or a saving plan is reason enough for it.
        _ => Status::NotEnoughEvidence,
    };
    Verdict {
        status,
        evidence: evidence.into_iter().flatten().collect(),
    }
}
