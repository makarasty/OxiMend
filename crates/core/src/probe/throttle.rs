//! What Windows knows about a processor held back. Facts only: the verdict is another rule's.

use serde::{Deserialize, Serialize};

use super::Answer;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThrottleFacts {
    pub power: Answer<PowerSource>,
    /// Time not spent idle, over all processors.
    pub load_percent: Answer<u32>,
    /// Speed while working, as a share of the base clock. Boost takes it above 100.
    pub clock_percent: Answer<u32>,
    /// The speed the processor guarantees now. Below 100 the power plan, a power budget, heat or
    /// a fault holds it back.
    pub limit_percent: Answer<u32>,
    /// Not 0 while something limits the processor. What each bit means is not documented.
    pub limit_flags: Answer<u32>,
    pub zones: Answer<Vec<ThermalZone>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerSource {
    /// `None` when Windows does not know.
    pub mains: Option<bool>,
    pub battery_saver: bool,
}

/// A place whose temperature the firmware reports. Many boards have none, or one that never moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThermalZone {
    pub name: String,
    pub celsius: Option<i32>,
    /// 100 while the zone holds nothing back.
    pub limit_percent: Option<u32>,
    pub reason: Option<ThrottleReason>,
}

/// As "Examples, requirements and diagnostics" on learn.microsoft.com lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThrottleReason {
    None,
    Heat,
    Current,
    Other,
}

impl ThrottleReason {
    pub fn from_flags(flags: u32) -> Self {
        match flags {
            0 => Self::None,
            1 | 3 => Self::Heat,
            2 => Self::Current,
            _ => Self::Other,
        }
    }
}

/// A zone counter in kelvin. Firmware without a sensor reports 0 or nonsense.
pub fn zone_celsius(kelvin: u32) -> Option<i32> {
    let celsius = i32::try_from(kelvin).ok()? - 273;
    (-40..=150).contains(&celsius).then_some(celsius)
}

#[cfg(test)]
mod tests {
    use super::{ThrottleReason, zone_celsius};

    #[test]
    fn zone_numbers_that_cannot_be_true_are_dropped() {
        assert_eq!(zone_celsius(300), Some(27));
        assert_eq!(zone_celsius(0), None);
        assert_eq!(zone_celsius(500), None);
        assert_eq!(zone_celsius(u32::MAX), None);
    }

    #[test]
    fn heat_wins_over_current() {
        let reasons = [0, 1, 2, 3, 4].map(ThrottleReason::from_flags);
        assert_eq!(
            reasons,
            [
                ThrottleReason::None,
                ThrottleReason::Heat,
                ThrottleReason::Current,
                ThrottleReason::Heat,
                ThrottleReason::Other,
            ]
        );
    }
}
