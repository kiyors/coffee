//! Shared helpers used across `coffee`'s crates.

pub mod cmd;
pub mod log;
pub mod notify;
pub mod proc_exec;
#[cfg(feature = "sri")]
pub mod sri;
pub mod tool;
