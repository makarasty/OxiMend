//! What a change needs from Windows. `mend-win` implements it; tests use a pretend PC.

use crate::contract::{Fault, Precondition, Target, Value};

pub trait Machine {
    /// `Value::Unknown` for a target with nothing to read.
    fn read(&mut self, target: &Target) -> Result<Value, Fault>;

    /// Writes `value` if the target still holds `expected`, and returns when it is in place. Reads right
    /// before the write, holding the file or key open where Windows allows it, and returns `false`
    /// without writing when something else is there: another program may have been faster.
    ///
    /// `Value::Done` runs the action. It has to work from its half-done state too: an adapter expected
    /// down is brought up.
    fn replace(&mut self, target: &Target, expected: &Value, value: &Value) -> Result<bool, Fault>;

    fn holds(&mut self, condition: Precondition, target: &Target) -> Result<bool, Fault>;
}
