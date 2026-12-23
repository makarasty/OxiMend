//! The gate between a plan and the PC. The other side of the pipe is treated as hostile.

use crate::{
    catalogue::{self, Entry},
    contract::{EntryId, Plan, Reason, Refusal, Scope, Step, Target, Token, Value},
    machine::Machine,
};

/// The tokens the worker has handed out.
#[derive(Debug)]
pub struct Tokens {
    worker: u64,
    next: u64,
    live: Vec<(Token, EntryId, Target)>,
}

impl Tokens {
    /// `worker` has to differ for each run, so take it from the system's random numbers.
    pub fn new(worker: u64) -> Self {
        Self {
            worker,
            next: 0,
            live: Vec::new(),
        }
    }

    /// Replaces every earlier token of this entry.
    pub fn hand_out(&mut self, entry: &Entry, targets: Vec<Target>) -> Vec<(Token, Target)> {
        self.live.retain(|(_, id, _)| id.0 != entry.id);
        let mut offers = Vec::new();
        for target in targets {
            let token = Token {
                worker: self.worker,
                number: self.next,
            };
            self.next += 1;
            self.live
                .push((token, EntryId(entry.id.into()), target.clone()));
            offers.push((token, target));
        }
        offers
    }

    fn target(&self, token: Token, entry: &Entry) -> Option<Target> {
        self.live
            .iter()
            .find(|(live, id, target)| {
                *live == token && id.0 == entry.id && entry.target.fits(target)
            })
            .map(|(_, _, target)| target.clone())
    }
}

/// A step that passed. Only `check` makes one, so whatever can apply a `Change` stays inside the
/// catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    entry: &'static Entry,
    target: Target,
    old: Value,
    new: Value,
}

impl Change {
    pub fn entry(&self) -> &'static Entry {
        self.entry
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn old(&self) -> &Value {
        &self.old
    }
    pub fn new_value(&self) -> &Value {
        &self.new
    }

    /// Time passes while the user reads the dialog, so the same questions are asked again right before
    /// the change.
    pub fn still_true(&self, machine: &mut impl Machine) -> Result<(), Reason> {
        if ready(self.entry, &self.target, machine)? == self.old {
            Ok(())
        } else {
            Err(Reason::Changed)
        }
    }
}

/// Checks a whole plan and reads the present values the user has to see before agreeing. `side` is what
/// the caller may change: the app `User`, the worker `System`.
pub fn check(
    plan: &Plan,
    side: Scope,
    tokens: &Tokens,
    machine: &mut impl Machine,
) -> Result<Vec<Change>, Refusal> {
    let mut changes: Vec<Change> = Vec::new();
    for (number, step) in (0..).zip(&plan.steps) {
        let change = check_step(step, side, tokens, machine)
            .and_then(|change| {
                if changes.iter().any(|c| c.target == change.target) {
                    return Err(Reason::SameTargetTwice);
                }
                Ok(change)
            })
            .map_err(|reason| Refusal {
                step: number,
                reason,
            })?;
        changes.push(change);
    }
    if changes.is_empty() {
        return Err(Refusal {
            step: 0,
            reason: Reason::EmptyPlan,
        });
    }
    Ok(changes)
}

fn check_step(
    step: &Step,
    side: Scope,
    tokens: &Tokens,
    machine: &mut impl Machine,
) -> Result<Change, Reason> {
    let entry = catalogue::find(&step.entry.0).ok_or(Reason::UnknownEntry)?;
    if entry.scope != side {
        return Err(Reason::WrongScope);
    }
    let target = match (entry.target.fixed(), step.token) {
        (Some(target), None) => target,
        (Some(_), Some(_)) => return Err(Reason::UnexpectedToken),
        (None, token) => token
            .and_then(|token| tokens.target(token, entry))
            .ok_or(Reason::StaleToken)?,
    };
    let old = ready(entry, &target, machine)?;
    if entry.new_value(&old).as_ref() != Some(&step.value) {
        return Err(Reason::ValueNotPermitted);
    }
    if old == step.value {
        return Err(Reason::AlreadySet);
    }
    Ok(Change {
        entry,
        target,
        old,
        new: step.value.clone(),
    })
}

fn ready(entry: &Entry, target: &Target, machine: &mut impl Machine) -> Result<Value, Reason> {
    for &condition in entry.preconditions {
        if !machine
            .holds(condition, target)
            .map_err(Reason::Unreadable)?
        {
            return Err(Reason::NotMet(condition));
        }
    }
    machine.read(target).map_err(Reason::Unreadable)
}
