//! What a probe can answer.

use serde::{Deserialize, Serialize};

/// A refused or late answer must never read as "nothing found": the agent would call the PC healthy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum Answer<T> {
    Data(T),
    Empty,
    AccessDenied,
    Timeout,
    /// This PC or Windows version has no such source.
    Unsupported,
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::Answer;

    #[test]
    fn every_answer_has_its_own_status_and_survives_json() {
        let cases = [
            (Answer::Data(7), r#"{"status":"data","data":7}"#),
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
        }
    }
}
