//! What the model may choose from, and the check of what it chose. The schema makes a wrong answer unlikely,
//! `accept` makes it harmless: whatever is not in the offer is no step.

use serde::Deserialize;
use serde_json::{Value, json};

use super::look::{Check, Guide, Notice, Remedy};
use crate::catalogue;

pub const CHECK: &str = "check";
pub const CHANGE: &str = "propose_change";
pub const STEPS: &str = "propose_manual_steps";
pub const NOT_ENOUGH: &str = "not_enough_evidence";

/// Longest reason in characters. The person reads it.
pub const MOST_REASON: usize = 200;

named! {
    /// Why nothing can be said.
    NotEnough {
        ComplaintUnclear "complaint_unclear" "the words do not say what is wrong: ask the person for more",
        NothingFound "nothing_found" "the checks that fit were made and show nothing wrong",
    }
}

/// What the present phase allows.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    /// Those not made yet.
    pub checks: Vec<Check>,
    /// Changes that a check has given a reason for, by the name the model uses.
    pub changes: Vec<(String, Notice)>,
    pub not_enough: Vec<NotEnough>,
}

/// An answer of the model, not checked yet.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Said {
    pub reason: String,
    pub tool: String,
    pub what: String,
}

/// An answer that is in the offer.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Check(Check),
    Change(Notice),
    Steps(Guide),
    NotEnough(NotEnough),
}

/// The changes that the notices of every check propose, by the name the model uses. One entry may fit two
/// adapters, so the second gets a number. Changes are left out only after this, or the same name would mean
/// the other adapter from one question to the next.
pub(super) fn named_changes<'a>(
    notices: impl Iterator<Item = &'a Notice>,
) -> Vec<(String, Notice)> {
    let mut changes: Vec<(String, Notice)> = Vec::new();
    for notice in notices {
        let Some(entry) = proposed(notice) else {
            continue;
        };
        let same = changes
            .iter()
            .filter(|(_, other)| proposed(other) == Some(entry))
            .count();
        let name = match same {
            0 => entry.to_owned(),
            _ => format!("{entry}_{}", same + 1),
        };
        changes.push((name, notice.clone()));
    }
    changes
}

impl Offer {
    /// `changes` come without those that were declined or did not help.
    pub fn new(made: &[Check], changes: Vec<(String, Notice)>) -> Self {
        let checks = Check::ALL.iter().copied();
        Self {
            checks: checks.filter(|check| !made.contains(check)).collect(),
            changes,
            not_enough: match made {
                [] => vec![NotEnough::ComplaintUnclear],
                _ => NotEnough::ALL.to_vec(),
            },
        }
    }

    /// Each tool with everything it may be given. A tool with nothing to choose is not there.
    pub fn tools(&self) -> Vec<(&'static str, Vec<&str>)> {
        let mut tools = vec![
            (CHECK, self.checks.iter().map(|one| one.id()).collect()),
            (
                CHANGE,
                self.changes.iter().map(|(name, _)| name.as_str()).collect(),
            ),
            // Always there, so the model is never forced to pick a wrong tool.
            (STEPS, Guide::ALL.iter().map(|one| one.id()).collect()),
            (
                NOT_ENOUGH,
                self.not_enough.iter().map(|one| one.id()).collect(),
            ),
        ];
        tools.retain(|(_, what): &(_, Vec<&str>)| !what.is_empty());
        tools
    }

    /// The engine writes the fields in the order they have here, so the reason comes before the tool.
    /// The names also sort that way: `serde_json` sorts them unless told otherwise.
    pub fn schema(&self) -> Value {
        let tool = |(name, what): (&str, Vec<&str>)| {
            json!({
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "maxLength": MOST_REASON },
                    "tool": { "const": name },
                    "what": { "enum": what },
                },
                "required": ["reason", "tool", "what"],
                "additionalProperties": false,
            })
        };
        json!({ "anyOf": self.tools().into_iter().map(tool).collect::<Vec<_>>() })
    }

    pub fn accept(&self, said: &Said) -> Option<Step> {
        let what = said.what.as_str();
        match said.tool.as_str() {
            CHECK => Check::find(what)
                .filter(|check| self.checks.contains(check))
                .map(Step::Check),
            CHANGE => {
                let found = self.changes.iter().find(|(name, _)| name == what);
                found.map(|(_, notice)| Step::Change(notice.clone()))
            }
            STEPS => Guide::find(what).map(Step::Steps),
            NOT_ENOUGH => NotEnough::find(what)
                .filter(|why| self.not_enough.contains(why))
                .map(Step::NotEnough),
            _ => None,
        }
    }
}

/// The entry a notice proposes. The state is read back from a file, so it is held against the catalogue.
pub(super) fn proposed(notice: &Notice) -> Option<&str> {
    let Remedy::Change { entry, targets, .. } = &notice.remedy else {
        return None;
    };
    let known = catalogue::find(entry)?;
    let fits = !targets.is_empty() && targets.iter().all(|target| known.target.fits(target));
    fits.then_some(entry)
}
