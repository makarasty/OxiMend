//! What to ask the event logs for, and which records speak about hardware.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    System,
    Application,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Application => "Application",
        }
    }
}

/// Critical and error.
pub const DEFAULT_LEVELS: [u8; 2] = [1, 2];

/// `None` for an empty list: it would ask for nothing and look like a quiet log.
pub fn level_query(levels: &[u8]) -> Option<String> {
    let levels: Vec<_> = levels
        .iter()
        .map(|level| format!("Level={level}"))
        .collect();
    (!levels.is_empty()).then(|| format!("*[System[({})]]", levels.join(" or ")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareEvent {
    Fatal,
    Corrected,
    /// The display driver hung and Windows restarted it.
    DisplayRecovered,
    /// A program was cut off from the graphics card after repeated hangs.
    DisplayBlockedProgram,
    DisplayDisabled,
    /// The display driver did not start and Windows uses its basic one.
    DisplayFallback,
}

/// Named in "Querying the System Event Log for Hardware Error Events" on learn.microsoft.com.
const WHEA: &str = "Microsoft-Windows-WHEA-Logger";
const DISPLAY: &str = "Display";

/// The ids and their meaning are those of the providers' own message files on Windows 11 25H2:
/// whealogr.dll (`wevtutil gp Microsoft-Windows-WHEA-Logger /ge /gm`) and dxgwdi.dll.
const HARDWARE_EVENTS: [(&str, HardwareEvent, &[u16]); 6] = [
    // 29 is logged as a warning although it is fatal, so the level does not tell.
    (
        WHEA,
        HardwareEvent::Fatal,
        &[1, 16, 18, 20, 22, 24, 26, 29, 40, 42, 44, 46, 48],
    ),
    (
        WHEA,
        HardwareEvent::Corrected,
        &[2, 17, 19, 21, 23, 25, 27, 28, 41, 43, 45, 47, 49],
    ),
    (DISPLAY, HardwareEvent::DisplayRecovered, &[4097, 4101]),
    (DISPLAY, HardwareEvent::DisplayBlockedProgram, &[4109]),
    (DISPLAY, HardwareEvent::DisplayDisabled, &[4113]),
    (DISPLAY, HardwareEvent::DisplayFallback, &[4115]),
];

pub fn hardware_event(provider: &str, id: u16) -> Option<HardwareEvent> {
    HARDWARE_EVENTS
        .iter()
        .find(|(name, _, ids)| *name == provider && ids.contains(&id))
        .map(|&(_, event, _)| event)
}

/// Finds every record that `hardware_event` knows, at any level. Windows allows few terms in one
/// condition, so it asks for ranges and may return a few records more.
pub fn hardware_query() -> String {
    format!(
        "*[System[(Provider[@Name='{WHEA}'] and EventID<=49) \
         or (Provider[@Name='{DISPLAY}'] and EventID>=4097 and EventID<=4115)]]"
    )
}

/// `filetime` counts 100 ns steps since 1601.
pub fn unix_ms(filetime: u64) -> i64 {
    const FROM_1601_TO_1970: i64 = 11_644_473_600_000;
    // A quotient by 10,000 always fits.
    i64::try_from(filetime / 10_000).unwrap_or(i64::MAX) - FROM_1601_TO_1970
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_counts_only_with_its_provider() {
        let cases = [
            (WHEA, 18, Some(HardwareEvent::Fatal)),
            (WHEA, 29, Some(HardwareEvent::Fatal)),
            (WHEA, 19, Some(HardwareEvent::Corrected)),
            (WHEA, 3, None),
            (DISPLAY, 4101, Some(HardwareEvent::DisplayRecovered)),
            (DISPLAY, 4115, Some(HardwareEvent::DisplayFallback)),
            (DISPLAY, 18, None),
            ("Microsoft-Windows-WindowsUpdateClient", 19, None),
            (WHEA, 4101, None),
        ];
        for (provider, id, event) in cases {
            assert_eq!(hardware_event(provider, id), event, "{provider} {id}");
        }
    }

    #[test]
    fn the_query_covers_the_table() {
        // Reads the query back: each half names a provider and the bounds of its ids.
        let query = hardware_query();
        let finds = |provider: &str, id: u16| {
            query.split(" or ").any(|half| {
                let bound = |sign| {
                    let (_, rest) = half.split_once(sign)?;
                    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
                    digits.parse::<u16>().ok()
                };
                half.contains(&format!("@Name='{provider}'"))
                    && bound("EventID>=").is_none_or(|least| id >= least)
                    && bound("EventID<=").is_none_or(|most| id <= most)
            })
        };
        for (provider, _, ids) in HARDWARE_EVENTS {
            for &id in ids {
                assert!(finds(provider, id), "{provider} {id}");
            }
        }
        assert!(!finds(WHEA, 50) && !finds(DISPLAY, 4116) && !finds(DISPLAY, 18));
    }

    #[test]
    fn levels_become_a_query() {
        assert_eq!(
            level_query(&DEFAULT_LEVELS).as_deref(),
            Some("*[System[(Level=1 or Level=2)]]")
        );
        assert_eq!(level_query(&[]), None);
    }

    #[test]
    fn windows_time_becomes_unix_time() {
        assert_eq!(unix_ms(116_444_736_000_000_000), 0);
        assert_eq!(unix_ms(133_485_408_000_000_000), 1_704_067_200_000);
        let _ = (unix_ms(0), unix_ms(u64::MAX));
    }
}
