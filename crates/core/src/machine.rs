//! What a change needs from Windows. `mend-win` implements it; tests use a pretend PC.

use crate::contract::{Fault, Precondition, Target, Value};

pub trait Machine {
    /// `Value::Unknown` for a target with nothing to read.
    fn read(&mut self, target: &Target) -> Result<Value, Fault>;

    /// Returns when the value is in place. `Value::Done` runs the action, and has to work from its
    /// half-done state too: an adapter found down is brought up.
    fn write(&mut self, target: &Target, value: &Value) -> Result<(), Fault>;

    fn holds(&mut self, condition: Precondition, target: &Target) -> Result<bool, Fault>;
}
