//! Native cleanup engine, safety guards, accounting, plan builder, and CLI entry points.

pub use clean_core::{accounting, apps, config, notify, plan, report, safety};
pub use clean_nix::{nix, privilege};
pub mod args;
pub mod engine;
pub mod registry;
pub mod scopes;
pub mod tmp;

pub use args::{CleanArgs, CleanScope, CleanSubcommand, SkipTarget, WhitelistCommand};
pub use engine::CleanExitCode;

use crate::args::ValidatedCleanPlan;
use crate::plan::Scope;
use crate::report::RunStatusKind;
use crate::safety::deny::Denylist;
use crate::safety::path::current_uid;
use crate::safety::process::LiveProcessProbe;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

/// Execute the hidden `coffee __nix-helper` subcommand.
pub fn run_nix_helper() -> ExitCode {
    ExitCode::from(privilege::run_nix_helper_stdio() as u8)
}

/// Execute `coffee clean` (or `coffee clean whitelist ...`) and return the exit code.
pub fn run(args: &CleanArgs) -> ExitCode {
    if let Some(CleanSubcommand::Whitelist(ref wl_cmd)) = args.subcommand {
        return ExitCode::from(run_whitelist(wl_cmd).as_u8());
    }

    let validated = match args.validate() {
        Ok(v) => v,
        Err(msg) => {
            emit_error(&msg, args.json, &[]);
            return ExitCode::from(CleanExitCode::UsageOrConfig.as_u8());
        }
    };

    ExitCode::from(run_validated(&validated).as_u8())
}

/// Manage `[clean].whitelist` in coffee's own config (`~/.config/coffee/config.toml`).
pub fn run_whitelist(cmd: &WhitelistCommand) -> CleanExitCode {
    let home = match std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        Some(h) => PathBuf::from(h),
        None => {
            eprintln!("coffee: HOME is not set; cannot locate config.toml");
            return CleanExitCode::UsageOrConfig;
        }
    };
    let path = match config::default_config_path() {
        Ok(p) => p,
        Err(err) => {
            eprintln!("{err}");
            return CleanExitCode::UsageOrConfig;
        }
    };

    run_whitelist_at(cmd, &path, &home)
}

/// Manage `[clean].whitelist` at an explicit config path and home directory (for tests).
pub fn run_whitelist_at(
    cmd: &WhitelistCommand,
    path: &std::path::Path,
    home: &std::path::Path,
) -> CleanExitCode {
    let mut snap = match config::load_optional(path, home) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("{err}");
            return CleanExitCode::UsageOrConfig;
        }
    };

    match cmd {
        WhitelistCommand::List => {
            for pattern in &snap.config.clean.whitelist {
                println!("{pattern}");
            }
            CleanExitCode::Complete
        }
        WhitelistCommand::Add { pattern } => {
            if let Err(err) = snap.config.add_whitelist_pattern(pattern, home) {
                eprintln!("{err}");
                return CleanExitCode::UsageOrConfig;
            }
            if let Err(err) = snap.config.write_atomic(path, home) {
                eprintln!("{err}");
                return CleanExitCode::UsageOrConfig;
            }
            CleanExitCode::Complete
        }
        WhitelistCommand::Remove { pattern } => {
            let removed = snap.config.remove_whitelist_pattern(pattern);
            if !removed {
                eprintln!(
                    "coffee: whitelist pattern `{pattern}` was not found in `{}`",
                    path.display()
                );
                return CleanExitCode::UsageOrConfig;
            }
            if let Err(err) = snap.config.write_atomic(path, home) {
                eprintln!("{err}");
                return CleanExitCode::UsageOrConfig;
            }
            CleanExitCode::Complete
        }
    }
}

mod clean_run;

use clean_run::run_validated;

fn emit_error(msg: &str, as_json: bool, scopes: &[Scope]) {
    emit_status_error(msg, as_json, scopes, RunStatusKind::Error);
}

fn emit_status_error(msg: &str, as_json: bool, scopes: &[Scope], status: RunStatusKind) {
    report::emit_status(plan::CommandKind::Clean, scopes, msg, as_json, status);
}
