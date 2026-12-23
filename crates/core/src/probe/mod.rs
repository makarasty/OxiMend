//! What a probe can answer.

pub mod drive;
pub mod events;
mod id;
pub mod network;
pub mod passport;
pub mod startup;
pub mod throttle;

use std::time::Duration;

pub use id::ProbeId;

use serde::{Deserialize, Serialize};

/// What a probe may spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    /// Longest list it may return; a longer one is cut and marked `Partial`.
    pub items: usize,
}

/// A refused or late answer must never read as "nothing found": the agent would call the PC healthy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum Answer<T> {
    Data(T),
    /// Real data, but not all of it: cut at a limit, or a part could not be read.
    Partial(T),
    Empty,
    AccessDenied,
    Timeout,
    /// This PC or Windows version has no such source.
    Unsupported,
    Failed(String),
}

impl<T> Answer<T> {
    /// The answer without its data, for tables and logs that must not carry facts about a PC.
    pub fn status(&self) -> &'static str {
        match self {
            Self::Data(_) => "data",
            Self::Partial(_) => "partial",
            Self::Empty => "empty",
            Self::AccessDenied => "access_denied",
            Self::Timeout => "timeout",
            Self::Unsupported => "unsupported",
            Self::Failed(_) => "failed",
        }
    }

    pub fn data(&self) -> Option<&T> {
        match self {
            Self::Data(data) | Self::Partial(data) => Some(data),
            _ => None,
        }
    }
}

impl<T> Answer<Vec<T>> {
    /// Collects a list read item by item. A bad item costs only itself and makes the list `Partial`;
    /// when nothing else is there, the answer is why the first one was refused.
    ///
    /// Reading may hang, so at the limit nothing more is read. The iterator's upper size bound then
    /// tells whether something was left: one that cannot say "none" makes the list `Partial`.
    pub fn gather(read: impl IntoIterator<Item = Result<T, Refusal>>, most: usize) -> Self {
        let mut read = read.into_iter();
        let (mut items, mut refused) = (Vec::new(), None);
        let cut = loop {
            if items.len() == most {
                break read.size_hint().1 != Some(0);
            }
            match read.next() {
                Some(Ok(item)) => items.push(item),
                Some(Err(refusal)) => {
                    refused.get_or_insert(refusal);
                }
                None => break false,
            }
        };
        match refused {
            Some(refusal) if items.is_empty() && !cut => refusal.into(),
            refused => Self::list(items, cut || refused.is_some()),
        }
    }

    /// `cut` says that the source had more than `items`, even when nothing at all fitted.
    pub fn list(items: Vec<T>, cut: bool) -> Self {
        match (items.is_empty(), cut) {
            (_, true) => Self::Partial(items),
            (true, false) => Self::Empty,
            (false, false) => Self::Data(items),
        }
    }
}

/// Why a source gave nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    AccessDenied,
    Timeout,
    Unsupported,
    Failed(String),
}

impl Refusal {
    /// `code` as `GetLastError` returns it. `call` names the function in the message.
    pub fn from_win32(call: &str, code: u32) -> Self {
        match code {
            // ERROR_ACCESS_DENIED, ERROR_ELEVATION_REQUIRED, ERROR_PRIVILEGE_NOT_HELD
            5 | 740 | 1314 => Self::AccessDenied,
            // ERROR_SEM_TIMEOUT, WAIT_TIMEOUT, ERROR_TIMEOUT
            121 | 258 | 1460 => Self::Timeout,
            // ERROR_INVALID_FUNCTION, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_NOT_SUPPORTED,
            // ERROR_CALL_NOT_IMPLEMENTED, ERROR_EVT_CHANNEL_NOT_FOUND
            1 | 2 | 3 | 50 | 120 | 15007 => Self::Unsupported,
            _ => Self::Failed(format!("{call}: Windows error {code}")),
        }
    }

    /// An `HRESULT` that wraps a Win32 code is read as that code.
    pub fn from_hresult(call: &str, result: i32) -> Self {
        let bits = result.cast_unsigned();
        if bits >> 16 == 0x8007 {
            Self::from_win32(call, bits & 0xFFFF)
        } else {
            Self::Failed(format!("{call}: HRESULT {bits:#010x}"))
        }
    }
}

impl<T> From<Refusal> for Answer<T> {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::AccessDenied => Self::AccessDenied,
            Refusal::Timeout => Self::Timeout,
            Refusal::Unsupported => Self::Unsupported,
            Refusal::Failed(why) => Self::Failed(why),
        }
    }
}

impl<T> From<Result<T, Refusal>> for Answer<T> {
    fn from(result: Result<T, Refusal>) -> Self {
        result.map_or_else(Self::from, Self::Data)
    }
}

/// One Windows event log record. Match events by provider and id together: ids repeat across providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEvent {
    pub provider: String,
    pub id: u16,
    /// 1 critical, 2 error, 3 warning, 4 information.
    pub level: u8,
    pub unix_ms: i64,
    pub message: String,
}

/// Text up to the first zero, or all of it when there is none.
pub fn utf16_text(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// A Windows string list: each string ends with a zero, an empty one ends the list.
pub fn utf16_list(units: &[u16]) -> Vec<String> {
    units
        .split(|&u| u == 0)
        .take_while(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// Little-endian bytes to UTF-16 units. An odd last byte is dropped.
pub fn utf16_units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect()
}

fn u32_at(buffer: &[u8], at: usize) -> Option<u32> {
    let bytes = buffer.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::{Answer, Refusal, utf16_list, utf16_text, utf16_units};

    /// Random buffers of 0 to `longest` bytes, the same on every run.
    pub(super) fn noise(longest: usize) -> impl Iterator<Item = Vec<u8>> {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        };
        (0..20_000).map(move |_| {
            let [a, b, ..] = next();
            let length = usize::from(u16::from_le_bytes([a, b])) % (longest + 1);
            let mut bytes = Vec::with_capacity(length + 8);
            while bytes.len() < length {
                let block = next();
                // Small numbers look like lengths and offsets, so parsers get past their first check.
                let mask = if block[7] & 1 == 0 { 0xFF } else { 0x03 };
                bytes.extend(block.map(|byte| byte & mask));
            }
            bytes.truncate(length);
            bytes
        })
    }

    #[test]
    fn every_answer_has_its_own_status_and_survives_json() {
        let cases = [
            (Answer::Data(7), r#"{"status":"data","data":7}"#),
            (Answer::Partial(7), r#"{"status":"partial","data":7}"#),
            (Answer::Empty, r#"{"status":"empty"}"#),
            (Answer::AccessDenied, r#"{"status":"access_denied"}"#),
            (Answer::Timeout, r#"{"status":"timeout"}"#),
            (Answer::Unsupported, r#"{"status":"unsupported"}"#),
            (
                Answer::Failed("gone".into()),
                r#"{"status":"failed","data":"gone"}"#,
            ),
        ];
        for (answer, json) in cases {
            assert_eq!(serde_json::to_string(&answer).unwrap(), json);
            assert_eq!(serde_json::from_str::<Answer<i32>>(json).unwrap(), answer);
            assert!(json.contains(&format!(r#""status":"{}""#, answer.status())));
        }
    }

    #[test]
    fn a_cut_list_is_partial_even_when_nothing_fitted() {
        assert_eq!(Answer::list(vec![1], false), Answer::Data(vec![1]));
        assert_eq!(Answer::list(vec![1], true), Answer::Partial(vec![1]));
        assert_eq!(Answer::<Vec<i32>>::list(vec![], false), Answer::Empty);
        assert_eq!(
            Answer::<Vec<i32>>::list(vec![], true),
            Answer::Partial(vec![])
        );
    }

    #[test]
    fn a_bad_item_costs_only_itself() {
        let bad = || Err(Refusal::AccessDenied);
        let gather = |read: Vec<Result<i32, Refusal>>, most| Answer::gather(read, most);
        assert_eq!(gather(vec![Ok(1), Ok(2)], 2), Answer::Data(vec![1, 2]));
        assert_eq!(gather(vec![Ok(1), Ok(2)], 1), Answer::Partial(vec![1]));
        assert_eq!(gather(vec![Ok(1)], 0), Answer::Partial(vec![]));
        assert_eq!(
            gather(vec![Ok(1), bad(), Ok(2)], 9),
            Answer::Partial(vec![1, 2])
        );
        assert_eq!(gather(vec![bad(), bad()], 9), Answer::AccessDenied);
        assert_eq!(gather(vec![], 9), Answer::Empty);
        assert_eq!(gather(vec![], 0), Answer::Empty);
    }

    #[test]
    fn nothing_is_read_past_the_limit() {
        let read = |ids: &'static [i32]| {
            ids.iter().map(|&id| {
                assert_ne!(id, 2, "it would hang");
                Ok(id)
            })
        };
        assert_eq!(Answer::gather(read(&[1, 2]), 1), Answer::Partial(vec![1]));
        assert_eq!(Answer::gather(read(&[1]), 1), Answer::Data(vec![1]));
    }

    #[test]
    fn no_windows_error_reads_as_empty() {
        for code in 0..20_000 {
            let answer = Answer::<Vec<i32>>::from(Refusal::from_win32("Call", code));
            assert!(answer.data().is_none());
            assert_ne!(answer, Answer::Empty, "{code}");
        }
        assert_eq!(Refusal::from_win32("Call", 5), Refusal::AccessDenied);
        assert_eq!(Refusal::from_win32("Call", 1460), Refusal::Timeout);
        assert_eq!(Refusal::from_win32("Call", 2), Refusal::Unsupported);
        assert_eq!(
            Refusal::from_win32("Call", 87),
            Refusal::Failed("Call: Windows error 87".into())
        );
        assert_eq!(
            Refusal::from_hresult("Call", 0x8007_0005_u32.cast_signed()),
            Refusal::AccessDenied
        );
        assert_eq!(
            Refusal::from_hresult("Call", 0x8000_4005_u32.cast_signed()),
            Refusal::Failed("Call: HRESULT 0x80004005".into())
        );
    }

    #[test]
    fn windows_strings_end_where_they_say() {
        let units: Vec<u16> = "one\0two\0\0three\0".encode_utf16().collect();
        assert_eq!(utf16_text(&units), "one");
        assert_eq!(utf16_list(&units), ["one", "two"]);
        assert_eq!(utf16_text(&[0x41, 0x42]), "AB");
        assert_eq!(utf16_list(&[0x41]), ["A"]);
        assert_eq!(utf16_units(&[0x41, 0, 0x42]), [0x41]);
        for bytes in noise(64) {
            let units = utf16_units(&bytes);
            let _ = (utf16_text(&units), utf16_list(&units));
        }
    }
}
