//! Every decision `OxiMend` makes, free of OS calls so it can be tested anywhere.
#![forbid(unsafe_code)]

pub mod contract;
pub mod journal;
pub mod probe;
