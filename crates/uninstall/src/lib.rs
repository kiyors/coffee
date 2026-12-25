//! Native macOS application uninstaller (`coffee uninstall`, plan section 9.3).

pub mod args;
pub mod cask;
pub mod data;
pub mod engine;
pub mod launchd;
pub mod matching;
pub mod run;

pub use clean::apps::{family, inventory, plist};

#[cfg(test)]
mod tests;

pub use args::UninstallArgs;
pub use data::DataMode;
pub use run::run_uninstall;
