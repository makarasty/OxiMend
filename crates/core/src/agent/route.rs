//! From the words of a complaint to a playbook, without the model. An unsure answer is "ask the model": a
//! wrong playbook costs the person more time than the model does.

use serde::{Deserialize, Serialize};

use super::look::Check;

named! {
    /// Checks that code makes by itself, one after the other. What they show decides about the end.
    Playbook {
        NoInternet "no_internet" "",
        FailingDrive "failing_drive" "",
        FullDisk "full_disk" "",
        Graphics "graphics" "",
        Crashes "crashes" "",
        Overheating "overheating" "",
        Slow "slow" "",
    }
}

impl Playbook {
    pub fn checks(self) -> &'static [Check] {
        match self {
            Self::NoInternet => &[Check::Network],
            Self::FailingDrive => &[Check::Drives, Check::SystemLog],
            Self::FullDisk => &[Check::DiskSpace],
            Self::Graphics => &[Check::Graphics, Check::HardwareEvents],
            Self::Crashes => &[Check::HardwareEvents, Check::Drives, Check::SystemLog],
            Self::Overheating => &[Check::Processor],
            Self::Slow => &[
                Check::Memory,
                Check::Drives,
                Check::DiskSpace,
                Check::Processor,
                Check::Startup,
            ],
        }
    }
}

/// The best playbook for a complaint. `None` when nothing in it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub playbook: Playbook,
    pub score: i32,
    /// The score is high enough to go without the model.
    pub sure: bool,
}

/// A code, a driver or an event speaks for itself.
const CODE: i32 = 10;
/// Not enough alone.
const HINT: i32 = 2;
const ENOUGH: i32 = 3;
const LEAD: i32 = 2;

const WORDS: &str = include_str!("../../data/agent-words.txt");

pub fn route(complaint: &str) -> Option<Route> {
    // The dictionary has the Russian letter "yo" as "ye", as most people type it.
    let lower = complaint.to_lowercase().replace('\u{451}', "\u{435}");
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let mut scores = Playbook::ALL
        .iter()
        .map(|&playbook| (playbook, 0))
        .collect::<Vec<_>>();
    for (playbook, weight, terms) in WORDS.lines().filter_map(entry) {
        for term in terms.split(',') {
            if says(&words, term) {
                add(&mut scores, playbook, weight);
            }
        }
    }
    let crashed = words.contains(&"stop")
        || scores
            .iter()
            .any(|&(playbook, score)| playbook == Playbook::Crashes && score > 0);
    for (playbook, weight) in codes(&lower, crashed) {
        add(&mut scores, playbook, weight);
    }
    scores.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    let (playbook, score) = *scores.first()?;
    let second = scores.get(1).map_or(0, |&(_, score)| score.max(0));
    (score > 0).then_some(Route {
        playbook,
        score,
        sure: score >= ENOUGH && score - second >= LEAD,
    })
}

fn add(scores: &mut [(Playbook, i32)], playbook: Playbook, weight: i32) {
    for (_, score) in scores.iter_mut().filter(|(other, _)| *other == playbook) {
        *score += weight;
    }
}

/// A line of the dictionary. `None` for a comment, an empty line and one that cannot be read; a test
/// keeps the last kind out.
fn entry(line: &str) -> Option<(Playbook, i32, &str)> {
    let (head, terms) = line.split_once(':')?;
    let (playbook, weight) = head.split_once(' ')?;
    Some((Playbook::find(playbook)?, weight.parse().ok()?, terms))
}

/// Whether the words of `term` stand in a row. A star at the end of one stands for any ending, which is all
/// the grammar this needs: Russian changes the ends of its words.
fn says(words: &[&str], term: &str) -> bool {
    let term: Vec<&str> = term.split_whitespace().collect();
    !term.is_empty()
        && words.windows(term.len()).any(|window| {
            window.iter().zip(&term).all(|(word, wanted)| {
                wanted
                    .strip_suffix('*')
                    .map_or(word == wanted, |stem| word.starts_with(stem))
            })
        })
}

/// Names and the start of names that Windows, browsers and drivers use, in lower case.
const NAMES: [(Playbook, &[&str]); 5] = [
    (
        Playbook::NoInternet,
        &[
            "err_proxy_",
            "err_name_not_resolved",
            "err_internet_disconnected",
            "err_connection_",
            "err_address_unreachable",
            "err_tunnel_connection_failed",
            "dns_probe_",
        ],
    ),
    (
        Playbook::Graphics,
        &[
            "nvlddmkm",
            "amdkmdag",
            "amduw23g",
            "atikmdag",
            "atikmpag",
            "igdkmd",
            "dxgkrnl",
            "dxgmms",
            "dxgi_error_",
            "video_tdr_",
            "video_scheduler_",
        ],
    ),
    (
        Playbook::FailingDrive,
        &[
            "ntfs_file_system",
            "kernel_data_inpage_error",
            "unexpected_store_exception",
            "inaccessible_boot_device",
            "stornvme",
            "storahci",
            "iastor",
        ],
    ),
    (
        Playbook::Crashes,
        &[
            "whea_uncorrectable_error",
            "machine_check_exception",
            "critical_process_died",
            "memory_management",
            "irql_not_less_or_equal",
            "driver_irql_not_less_or_equal",
            "page_fault_in_nonpaged_area",
            "system_service_exception",
            "system_thread_exception_not_handled",
            "kmode_exception_not_handled",
            "kernel_security_check_failure",
            "clock_watchdog_timeout",
            "dpc_watchdog_violation",
            "bad_pool_",
        ],
    ),
    (Playbook::FullDisk, &["error_disk_full"]),
];

/// The source of an event and its ids. Ids repeat across sources (DECISIONS D20), so a bare number counts
/// only when it is known by itself: those have an empty source.
const EVENTS: [(Playbook, &str, &[u32]); 8] = [
    (Playbook::Crashes, "", &[41, 6008]),
    (Playbook::Crashes, "kernel-power", &[41]),
    (
        Playbook::Crashes,
        "whea-logger",
        &[1, 17, 18, 19, 20, 46, 47],
    ),
    (Playbook::Graphics, "", &[4101]),
    (Playbook::Graphics, "display", &[4101, 4109, 4113, 4115]),
    (Playbook::FailingDrive, "disk", &[7, 11, 51, 52, 153, 154]),
    (Playbook::FailingDrive, "ntfs", &[55]),
    (Playbook::NoInternet, "", &[1014]),
];

/// Every playbook that a code in the text speaks for, each once with its weight. `crashed` says that the
/// words around it are about a blue screen: a stop code alone looks like any short error, such as 0x0000011b
/// of a printer.
fn codes(lower: &str, crashed: bool) -> Vec<(Playbook, i32)> {
    let tokens: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|token| !token.is_empty())
        .collect();
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let named = NAMES
            .iter()
            .filter(|(_, names)| names.iter().any(|name| token.starts_with(name)))
            .map(|&(playbook, _)| (playbook, CODE));
        found.extend(named);
        let code = token.strip_prefix("0x").and_then(number);
        found.extend(code.map(|playbook| match playbook {
            Playbook::Crashes if !crashed => (playbook, HINT),
            _ => (playbook, CODE),
        }));
        if let Ok(id) = token.parse() {
            let event = event(&tokens[at.saturating_sub(3)..at], id);
            found.extend(event.map(|playbook| (playbook, CODE)));
        }
    }
    found.sort_by_key(|&(_, weight)| std::cmp::Reverse(weight));
    let mut once: Vec<(Playbook, i32)> = Vec::new();
    for (playbook, weight) in found {
        if !once.iter().any(|(other, _)| *other == playbook) {
            once.push((playbook, weight));
        }
    }
    once
}

/// An event id, with up to three words before it: "event id 41", "kernel-power 41", "disk id 7". A source farther away
/// needs the word "event" too: "my disk has 7 GB left" tells of no event.
fn event(before: &[&str], id: u32) -> Option<Playbook> {
    // English, and the start of the Russian word.
    let event = ["event", "\u{441}\u{43e}\u{431}\u{44b}\u{442}"];
    let says_event = before
        .iter()
        .any(|word| event.iter().any(|start| word.starts_with(start)));
    let next = before.strip_suffix(&["id"]).unwrap_or(before).last();
    let fits = |source: &str| {
        if source.is_empty() {
            says_event
        } else {
            next == Some(&source) || (says_event && before.contains(&source))
        }
    };
    let found = EVENTS
        .iter()
        .find(|(_, source, ids)| ids.contains(&id) && fits(source));
    found.map(|&(playbook, ..)| playbook)
}

/// The digits after `0x`: an error of Windows, or the stop code of a blue screen.
fn number(hex: &str) -> Option<Playbook> {
    let code = u32::from_str_radix(hex, 16).ok()?;
    Some(match code {
        // WinINet and WinHTTP errors, such as "name not resolved".
        0x8007_2EE0..=0x8007_2FFF => Playbook::NoInternet,
        // ERROR_DISK_FULL
        0x8007_0070 => Playbook::FullDisk,
        // ERROR_CRC, ERROR_IO_DEVICE; NTFS_FILE_SYSTEM, KERNEL_DATA_INPAGE_ERROR, INACCESSIBLE_BOOT_DEVICE
        0x8007_0017 | 0x8007_045D | 0x24 | 0x7A | 0x7B => Playbook::FailingDrive,
        // DXGI_ERROR_DEVICE_REMOVED and its kin
        0x887A_0005..=0x887A_0007 | 0x113..=0x119 => Playbook::Graphics,
        // Any other stop code. They are written with eight digits or as a short number.
        0x1..=0x1FF => Playbook::Crashes,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dictionary_can_be_read() {
        let lines = WORDS
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        for line in lines {
            let (_, weight, terms) = entry(line).unwrap_or_else(|| panic!("{line}"));
            assert!((-3..=3).contains(&weight), "{line}");
            assert!(!terms.contains('\u{451}'), "{line}: it can never match");
            assert_eq!(terms.to_lowercase(), terms, "{line}");
            for term in terms.split(',') {
                assert!(!term.trim().is_empty(), "{line}");
                let bare = term.replace('*', "");
                let plain = |c: char| c.is_alphanumeric() || c == ' ';
                assert!(bare.chars().all(plain), "{term}: it can never match");
            }
        }
    }

    #[test]
    fn a_star_stands_for_an_ending_and_words_stand_in_a_row() {
        let words = ["my", "old", "drives", "are", "clicking"];
        assert!(says(&words, "old drive*"));
        assert!(says(&words, "drive*"));
        assert!(!says(&words, "old drive"));
        assert!(!says(&words, "drive* old"));
        assert!(!says(&words, "old clicking"));
        assert!(!says(&[], "old"));
        assert!(!says(&words, " "));
    }
}
