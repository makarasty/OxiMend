//! Turns hundreds of log lines into a few with counts.

use crate::probe::LogEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folded {
    /// The newest event of the group, its message unchanged.
    pub last: LogEvent,
    pub count: u32,
    pub first_ms: i64,
}

/// Groups events that differ only in time, process ids, addresses and other numbers that are new each
/// time. The most serious group comes first, then the newest.
pub fn fold(events: &[LogEvent]) -> Vec<Folded> {
    let mut groups: Vec<(String, Folded)> = Vec::new();
    for event in events {
        let shape = shape(&event.message);
        let found = groups.iter_mut().find(|(other, group)| {
            let last = &group.last;
            (event.id, event.level, &event.provider) == (last.id, last.level, &last.provider)
                && shape == *other
        });
        let Some((_, group)) = found else {
            let group = Folded {
                last: event.clone(),
                count: 1,
                first_ms: event.unix_ms,
            };
            groups.push((shape, group));
            continue;
        };
        group.count += 1;
        group.first_ms = group.first_ms.min(event.unix_ms);
        if event.unix_ms > group.last.unix_ms {
            group.last = event.clone();
        }
    }
    let mut folded: Vec<Folded> = groups.into_iter().map(|(_, group)| group).collect();
    // Level 0 means the provider gave none.
    let rank = |level: u8| if level == 0 { u8::MAX } else { level };
    folded.sort_by_key(|g| (rank(g.last.level), std::cmp::Reverse(g.last.unix_ms)));
    folded
}

/// The message with every volatile number replaced by `#`. Short numbers stay: "disk 1" and "disk 2" are
/// different news.
fn shape(message: &str) -> String {
    let mut shape = String::with_capacity(message.len());
    // Windows puts invisible direction marks around the parts of a date.
    let mut rest = message.trim_start_matches(is_mark);
    while let Some(first) = rest.chars().next() {
        let word = rest
            .find(|c: char| !(c.is_alphanumeric() || is_mark(c) || "_-:./".contains(c)))
            .unwrap_or(rest.len());
        if word == 0 {
            shape.push(first);
            rest = &rest[first.len_utf8()..];
            continue;
        }
        push_word(&mut shape, &rest[..word]);
        rest = &rest[word..];
    }
    shape
}

fn is_mark(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}')
}

fn push_word(shape: &mut String, word: &str) {
    let clean: String = word.chars().filter(|c| !is_mark(*c)).collect();
    // `%%1053` is a message of Windows that the log did not look up.
    if shape.ends_with("%%") {
        shape.push_str(&clean);
        return;
    }
    if is_date_or_time(&clean) || is_guid(&clean) {
        shape.push('#');
        return;
    }
    for part in clean.split_inclusive(['-', ':', '.', '/']) {
        let name = part.trim_end_matches(['-', ':', '.', '/']);
        if is_volatile(name, shape.ends_with("address ")) {
            shape.push('#');
            shape.push_str(&part[name.len()..]);
        } else {
            shape.push_str(part);
        }
    }
}

/// `12:30:45`, `23.12.2026`, `2026-12-23T10:11:12.345Z`, but not `10.0.22621.1`.
fn is_date_or_time(word: &str) -> bool {
    let word = word.trim_end_matches(['.', ':', '-', '/', 'Z']);
    let groups: Vec<&str> = word.split(['.', ':', '-', '/', 'T']).collect();
    let numbers = groups
        .iter()
        .all(|g| (1..=9).contains(&g.len()) && g.bytes().all(|b| b.is_ascii_digit()));
    let date = groups.len() == 3 && groups.iter().filter(|g| g.len() == 4).count() == 1;
    numbers && groups.len() > 1 && (word.contains(':') || date)
}

fn is_guid(word: &str) -> bool {
    let groups: Vec<&str> = word.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups.concat().bytes().all(|b| b.is_ascii_hexdigit())
}

/// `c0000005`, `80070005`, or a stop code such as `0000009f` and `1000007e`.
fn is_error_code(hex: &str) -> bool {
    let known = ["c0", "C0", "800", "802", "0000", "1000"];
    hex.len() == 8 && known.iter().any(|start| hex.starts_with(start))
}

/// A process id, a handle, an address.
fn is_volatile(name: &str, address: bool) -> bool {
    let hex = name.bytes().all(|b| b.is_ascii_hexdigit());
    let digits = name.bytes().any(|b| b.is_ascii_digit());
    match name.strip_prefix("0x").or_else(|| name.strip_prefix("0X")) {
        Some(number) => {
            !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_hexdigit())
                && !is_error_code(number)
                // The top bit says "failure" in every code of Windows, such as 0x887a0005 for a lost
                // graphics device. A disk over a terabyte has block addresses like that, too.
                && (address || number.len() != 8 || number.starts_with(|c: char| c < '8'))
        }
        None => hex && digits && name.len() >= 4 && !is_error_code(name),
    }
}
