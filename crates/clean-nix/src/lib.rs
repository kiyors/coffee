//! Nix cleanup scope, safe owner command runner, and privileged `__nix-helper` protocol.

pub use clean_core::{accounting, config, plan, safety};
pub mod nix;
pub mod privilege;
pub mod scope;
