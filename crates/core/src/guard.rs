//! Keeps the agent from going in circles.

use serde_json::Value;

const STEPS_PER_CYCLE: u8 = 8;
const FAILURES_IN_A_ROW: u8 = 3;

/// Why the agent stops and the user takes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandOver {
    TooManySteps,
    BadArgumentsTwice,
    SameErrorTwice,
    ThreeFailures,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Already asked, and nothing on the PC has changed since. Another call may go on.
    Repeat,
    HandOver(HandOver),
}

/// How a permitted call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended<'a> {
    Worked,
    /// The arguments did not fit the tool, so it did not run.
    BadArguments,
    Failed(&'a str),
}

#[derive(Debug, Default)]
pub struct Guard {
    /// Calls made since the PC last changed, or since the user last answered. See `new_cycle`.
    seen: Vec<(String, Value)>,
    /// Tool and text of every error in this cycle.
    errors: Vec<(String, String)>,
    /// Tools that got bad arguments and have not worked since. Each has one retry.
    retrying: Vec<String>,
    steps: u8,
    failures: u8,
    over: Option<HandOver>,
}

impl Guard {
    /// Ask before every tool call. A refused call is a step and a failure too, or a model that repeats
    /// itself would never stop.
    pub fn call(&mut self, tool: &str, arguments: &Value) -> Result<(), Refused> {
        if self.over.is_none() && self.steps == STEPS_PER_CYCLE {
            self.over = Some(HandOver::TooManySteps);
        }
        self.check()?;
        self.steps += 1;
        if self.seen.iter().any(|(t, a)| t == tool && a == arguments) {
            self.fail(tool, "repeat");
            self.check()?;
            return Err(Refused::Repeat);
        }
        self.seen.push((tool.into(), arguments.clone()));
        Ok(())
    }

    /// Report how a permitted call ended. An error means the cycle is over.
    pub fn ended(&mut self, tool: &str, ended: Ended<'_>) -> Result<(), HandOver> {
        match ended {
            Ended::Worked => {
                self.failures = 0;
                self.retrying.retain(|retrying| retrying != tool);
            }
            Ended::BadArguments => {
                if self.retrying.iter().any(|retrying| retrying == tool) {
                    self.over.get_or_insert(HandOver::BadArgumentsTwice);
                }
                self.retrying.push(tool.into());
                self.count_failure();
            }
            Ended::Failed(error) => self.fail(tool, error),
        }
        self.over.map_or(Ok(()), Err)
    }

    /// Something on the PC is different now, so every question may be asked again.
    pub fn pc_changed(&mut self) {
        self.seen.clear();
    }

    /// The user answered. Calls of the tool `reads` stay known: it would read the same again. Any other call
    /// is a conclusion, and what the user said may make the same one right.
    pub fn new_cycle(&mut self, reads: &str) {
        let mut seen = std::mem::take(&mut self.seen);
        seen.retain(|(tool, _)| tool == reads);
        *self = Self {
            seen,
            ..Self::default()
        };
    }

    fn check(&self) -> Result<(), Refused> {
        self.over.map_or(Ok(()), |why| Err(Refused::HandOver(why)))
    }

    fn fail(&mut self, tool: &str, error: &str) {
        let error = (tool.to_owned(), error.to_owned());
        if self.errors.contains(&error) {
            self.over.get_or_insert(HandOver::SameErrorTwice);
        }
        self.errors.push(error);
        self.count_failure();
    }

    fn count_failure(&mut self) {
        self.failures += 1;
        if self.failures == FAILURES_IN_A_ROW {
            self.over.get_or_insert(HandOver::ThreeFailures);
        }
    }
}
