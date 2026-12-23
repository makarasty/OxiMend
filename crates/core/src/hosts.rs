//! How lines of the hosts file are counted: the same for the probe that finds one and the repair that
//! switches it off.

use std::ops::Range;

/// Where each line is, without its line end. Counted from 0. A byte order mark is not a part of the
/// first line.
pub fn lines(text: &[u8]) -> impl Iterator<Item = Range<usize>> {
    let mut next = if text.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    text[next..]
        .split_inclusive(|&b| b == b'\n')
        .map(move |line| {
            let start = next;
            next += line.len();
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            start..start + line.len()
        })
}

#[cfg(test)]
mod tests {
    use super::lines;
    use crate::{
        catalogue,
        contract::{Bytes, Value},
        probe::network::parse_hosts,
    };

    /// The number in a finding of the probe names the line that the repair switches off.
    #[test]
    fn the_probe_and_the_repair_count_alike() {
        let repair = catalogue::find("hosts_line_off").unwrap();
        for text in [
            &b"\xef\xbb\xbf192.0.2.1 a\r\n\r\n# note\n\t192.0.2.2 b # why\n192.0.2.3 c"[..],
            b"\n\n192.0.2.1 a\n",
            b"192.0.2.1 a",
        ] {
            let line = |number: u32| {
                let span = lines(text).nth(number as usize).unwrap();
                Value::Line(Bytes(text[span].to_vec()))
            };
            let count = u32::try_from(lines(text).count()).unwrap();
            let repaired: Vec<u32> = (0..count)
                .filter(|&number| repair.new_value(&line(number)).is_ok())
                .collect();
            let answer = parse_hosts(text, false, 10);
            let entries = &answer.data().unwrap().entries;
            let found: Vec<u32> = entries.iter().map(|entry| entry.line).collect();
            assert_eq!(found, repaired);
            for entry in entries {
                let Value::Line(Bytes(bytes)) = line(entry.line) else {
                    continue;
                };
                let text = String::from_utf8(bytes).unwrap();
                assert!(text.trim_start().starts_with(&entry.address.to_string()));
            }
        }
    }
}
