//! Windows behind safe functions. The only crate with `unsafe`.
#![cfg(windows)]

pub mod change;
pub mod dll;
pub mod probe;
pub mod worker;
