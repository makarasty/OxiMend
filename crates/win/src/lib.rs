//! Windows behind safe functions. The only crate with `unsafe`.
#![cfg(windows)]

pub mod change;
pub mod dll;
pub mod engine;
pub mod help;
pub mod model;
#[cfg(test)]
#[path = "../../core/tests/net_facts/mod.rs"]
mod net_facts;
#[cfg(test)]
#[path = "../tests/pc_support/mod.rs"]
mod pc_support;
pub mod probe;
mod reg;
pub mod repair;
pub mod screen;
mod winhttp;
pub mod worker;
