//! Every decision `OxiMend` makes, free of OS calls so it can be tested anywhere.
#![forbid(unsafe_code)]

pub mod agent;
pub mod catalogue;
pub mod contract;
pub mod fold;
pub mod guard;
pub mod hardware;
pub mod hosts;
pub mod journal;
pub mod machine;
pub mod policy;
pub mod probe;
pub mod repair;
pub mod sanitise;
