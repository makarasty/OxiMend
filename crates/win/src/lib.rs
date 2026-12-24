//! Windows behind safe functions. The only crate with `unsafe`.
#![cfg(windows)]

pub mod change;
pub mod dll;
#[cfg(test)]
#[path = "../tests/pc_support/mod.rs"]
mod pc_support;
pub mod probe;
mod reg;
pub mod repair;
pub mod worker;
