//! Windows behind safe functions. The only crate with `unsafe`.
#![cfg(windows)]

pub mod change;
pub(crate) fn mutant(name: &str) -> bool {
    std::env::var("MUTANT").is_ok_and(|m| m == name)
}
pub mod dll;
#[cfg(test)]
#[path = "../tests/pc_support/mod.rs"]
mod pc_support;
pub mod probe;
mod reg;
pub mod worker;
