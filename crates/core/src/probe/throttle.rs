//! What Windows knows about a processor held back. Facts only: the verdict is another rule's.

use serde::{Deserialize, Serialize};

use super::{Answer, Refusal};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThrottleFacts {
    pub power: Answer<PowerSource>,
    /// The mode set on top of the power plan. It can hold the processor back under any plan.
    pub mode: Answer<PowerMode>,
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

/// The effective power mode: the slider of the Settings app and the battery saver together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerMode {
    BatterySaver,
    BetterBattery,
    Balanced,
    HighPerformance,
    MaxPerformance,
    Other,
}

impl PowerMode {
    /// `mode` is an `EFFECTIVE_POWER_MODE`.
    pub fn from_number(mode: i32) -> Self {
        match mode {
            0 => Self::BatterySaver,
            1 => Self::BetterBattery,
            2 => Self::Balanced,
            3 => Self::HighPerformance,
            4 => Self::MaxPerformance,
            _ => Self::Other,
        }
    }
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

/// The values of one counter by zone name.
type ByZone = Result<Vec<(String, u32)>, Refusal>;

/// Joins the three zone counters. One that is refused or lacks a zone leaves the field empty and
/// the answer `Partial`; only when all are refused is there no list.
pub fn join_zones(
    kelvin: ByZone,
    limit: ByZone,
    reasons: ByZone,
    most: usize,
) -> Answer<Vec<ThermalZone>> {
    let counters = [kelvin, limit, reasons];
    if let [Err(refusal), Err(_), Err(_)] = counters {
        return refusal.into();
    }
    let mut whole = counters.iter().all(Result::is_ok);
    let [kelvin, limit, reasons] = counters.map(Result::unwrap_or_default);
    let mut names: Vec<&String> = Vec::new();
    for (name, _) in kelvin.iter().chain(&limit).chain(&reasons) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let of = |values: &[(String, u32)], zone: &str| {
        let found = values.iter().find(|(name, _)| name == zone);
        found.map(|(_, value)| *value)
    };
    // A zone may come or go between two counters.
    whole &= [&kelvin, &limit, &reasons]
        .iter()
        .all(|values| names.iter().all(|name| of(values, name).is_some()));
    let zones = names
        .iter()
        .take(most)
        .map(|name| ThermalZone {
            name: (*name).clone(),
            celsius: of(&kelvin, name).and_then(zone_celsius),
            limit_percent: of(&limit, name),
            reason: of(&reasons, name).map(ThrottleReason::from_flags),
        })
        .collect();
    Answer::list(zones, !whole || names.len() > most)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_zone_counter_costs_only_its_field() {
        let one = |value| Ok(vec![("TZ".to_owned(), value)]);
        let gone = || Err(Refusal::Unsupported);
        let zone = |celsius, limit_percent, reason| ThermalZone {
            name: "TZ".into(),
            celsius,
            limit_percent,
            reason,
        };
        assert_eq!(
            join_zones(one(300), one(100), one(0), 9),
            Answer::Data(vec![zone(Some(27), Some(100), Some(ThrottleReason::None))])
        );
        assert_eq!(
            join_zones(one(300), one(80), gone(), 9),
            Answer::Partial(vec![zone(Some(27), Some(80), None)])
        );
        assert_eq!(
            join_zones(gone(), gone(), one(1), 9),
            Answer::Partial(vec![zone(None, None, Some(ThrottleReason::Heat))])
        );
        assert_eq!(
            join_zones(one(300), Ok(vec![]), one(0), 9),
            Answer::Partial(vec![zone(Some(27), None, Some(ThrottleReason::None))])
        );
        assert_eq!(join_zones(gone(), gone(), gone(), 9), Answer::Unsupported);
        assert_eq!(
            join_zones(one(300), one(100), one(0), 0),
            Answer::Partial(vec![])
        );
        assert_eq!(
            join_zones(Ok(vec![]), Ok(vec![]), Ok(vec![]), 9),
            Answer::Empty
        );
    }

    #[test]
    fn power_modes_have_their_numbers() {
        let modes = [0, 1, 2, 3, 4, 5].map(PowerMode::from_number);
        assert_eq!(
            modes,
            [
                PowerMode::BatterySaver,
                PowerMode::BetterBattery,
                PowerMode::Balanced,
                PowerMode::HighPerformance,
                PowerMode::MaxPerformance,
                PowerMode::Other,
            ]
        );
    }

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
