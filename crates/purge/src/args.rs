//! Clap arguments for `coffee purge` and `coffee purge roots`.
//!
//! These structs are self-contained library types ready to be wired into
//! `crates/coffee` after M1 integration.

use crate::registry;
use clap::{Args, Subcommand};
use clean::config::{
    self, Config, ConfigSnapshot, ResolvedProjectRoot, MAX_PURGE_DEPTH, MIN_PURGE_AGE_SECS,
    MIN_PURGE_DEPTH,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Arguments for `coffee purge [ROOT]... [OPTIONS]`.
#[derive(Debug, Clone, Default, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct PurgeArgs {
    /// Subcommand for managing configured scan roots (`coffee purge roots ...`).
    #[command(subcommand)]
    pub command: Option<PurgeCommand>,

    /// Optional project scan roots overriding config `[projects].roots` and compiled defaults.
    #[arg(value_name = "ROOT")]
    pub roots: Vec<PathBuf>,

    /// Build and print the plan without deleting anything.
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Purge all eligible artifacts without selection (required for non-TTY mutation).
    #[arg(short = 'y', long, default_value_t = false)]
    pub yes: bool,

    /// Minimum age (1h in the interactive picker, 7d for --yes or --dry-run unless configured).
    #[arg(long)]
    pub min_age: Option<String>,

    /// Maximum scan depth relative to each root (1-12).
    #[arg(long)]
    pub max_depth: Option<usize>,

    /// Include zero-size artifact directories in the plan.
    #[arg(long, default_value_t = false)]
    pub include_empty: bool,

    /// Permit an explicit or configured root under a cloud-synced path.
    #[arg(long, default_value_t = false)]
    pub allow_cloud: bool,

    /// Restrict discovery to the named target(s) from the registry (repeatable).
    #[arg(long = "target", value_name = "NAME")]
    pub targets: Vec<String>,

    /// Print the target registry with enabled/deferred status and proof summary without scanning.
    #[arg(long, default_value_t = false)]
    pub list_targets: bool,

    /// Emit one JSON document to stdout and disable live progress.
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Suppress routine human output and progress.
    #[arg(short = 'q', long, default_value_t = false)]
    pub quiet: bool,

    /// Disable live progress rendering even on a TTY.
    #[arg(long, default_value_t = false)]
    pub no_progress: bool,

    /// Disable color output.
    #[arg(long, default_value_t = false)]
    pub no_color: bool,

    /// Emit verbose diagnostics and exclusion details.
    #[arg(short = 'v', long, default_value_t = false)]
    pub verbose: bool,
}

/// Subcommands nested under `coffee purge`.
#[derive(Debug, Clone, Subcommand)]
pub enum PurgeCommand {
    /// Manage configured project scan roots in coffee's config.toml.
    Roots(PurgeRootsArgs),
}

/// Arguments for `coffee purge roots <list|add|remove>`.
#[derive(Debug, Clone, Args)]
pub struct PurgeRootsArgs {
    #[command(subcommand)]
    pub action: PurgeRootsCommand,
}

/// Actions supported by `coffee purge roots`.
#[derive(Debug, Clone, Subcommand)]
pub enum PurgeRootsCommand {
    /// List configured project scan roots and mark cloud-synced paths.
    List,
    /// Validate, canonicalize, and add a project scan root to config.toml.
    Add {
        /// Existing directory to add as a project scan root.
        path: PathBuf,
    },
    /// Remove a project scan root from config.toml.
    Remove {
        /// Stored or equivalent path to remove.
        path: PathBuf,
    },
}

/// Validated runtime options derived from [`PurgeArgs`].
#[derive(Debug, Clone)]
pub struct ValidatedPurgeArgs {
    pub min_age: Duration,
    pub max_depth: usize,
    pub targets: BTreeSet<&'static str>,
}

impl PurgeArgs {
    /// Validate CLI arguments (age >= 1h and non-zero, depth 1..=12, target names).
    pub fn validate(&self) -> Result<ValidatedPurgeArgs, String> {
        self.validate_with_config(&config::PurgeConfig::default())
    }

    pub fn validate_with_config(
        &self,
        defaults: &config::PurgeConfig,
    ) -> Result<ValidatedPurgeArgs, String> {
        self.validate_for_run(defaults, false)
    }

    pub(crate) fn validate_for_run(
        &self,
        defaults: &config::PurgeConfig,
        picker: bool,
    ) -> Result<ValidatedPurgeArgs, String> {
        let age = self
            .min_age
            .as_deref()
            .or(defaults.min_age.as_deref())
            .unwrap_or(if picker {
                "1h"
            } else {
                config::DEFAULT_PURGE_MIN_AGE
            });
        let max_depth = self.max_depth.unwrap_or(defaults.max_depth);
        let min_age = config::parse_duration(age).map_err(|e| e.message)?;
        if min_age.is_zero() || min_age.as_secs() < MIN_PURGE_AGE_SECS {
            return Err(format!(
                "coffee: --min-age `{}` is below the 1h minimum (0 is rejected); pass `1h` or longer",
                age
            ));
        }

        if !(MIN_PURGE_DEPTH..=MAX_PURGE_DEPTH).contains(&max_depth) {
            return Err(format!(
                "coffee: --max-depth {} must be between {MIN_PURGE_DEPTH} and {MAX_PURGE_DEPTH}",
                max_depth
            ));
        }

        let targets = registry::resolve_target_filter(&self.targets)?;

        Ok(ValidatedPurgeArgs {
            min_age,
            max_depth,
            targets,
        })
    }
}

/// Output record for `coffee purge roots list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedRoot {
    pub path: PathBuf,
    pub is_cloud: bool,
    pub exists: bool,
}

/// Execute `coffee purge roots list` against an explicit config path and home dir.
pub fn roots_list(config_path: &Path, home: &Path) -> Result<Vec<ListedRoot>, String> {
    let snap: ConfigSnapshot = config::load_optional(config_path, home).map_err(|e| e.message)?;
    let deny = clean::safety::deny::Denylist::for_home(home);
    let mut out = Vec::with_capacity(snap.config.projects.roots.len());
    for raw in &snap.config.projects.roots {
        let expanded = expand_home(raw, home);
        let is_cloud = deny.is_cloud_path(&expanded);
        let exists = expanded.is_dir();
        out.push(ListedRoot {
            path: PathBuf::from(raw),
            is_cloud,
            exists,
        });
    }
    Ok(out)
}

/// Format `roots_list` entries for human output.
pub fn format_roots_list(roots: &[ListedRoot]) -> String {
    if roots.is_empty() {
        return "No configured project roots (compiled defaults will be used).\n".to_string();
    }
    let mut out = String::new();
    for entry in roots {
        out.push_str(&entry.path.display().to_string());
        if entry.is_cloud {
            out.push_str(" [cloud]");
        }
        if !entry.exists {
            out.push_str(" [missing]");
        }
        out.push('\n');
    }
    out
}

/// Execute `coffee purge roots add <PATH>` atomically against an explicit config path and home dir.
pub fn roots_add(
    config_path: &Path,
    home: &Path,
    path: &Path,
) -> Result<ResolvedProjectRoot, String> {
    let snap = config::load_optional(config_path, home).map_err(|e| e.message)?;
    let mut cfg: Config = snap.config;
    let added = cfg.add_project_root(path, home).map_err(|e| e.message)?;
    let _fp = cfg.write_atomic(config_path, home).map_err(|e| e.message)?;
    Ok(added)
}

/// Execute `coffee purge roots remove <PATH>` atomically against an explicit config path and home dir.
pub fn roots_remove(config_path: &Path, home: &Path, path: &Path) -> Result<bool, String> {
    let snap = config::load_optional(config_path, home).map_err(|e| e.message)?;
    let mut cfg: Config = snap.config;
    let removed = cfg.remove_project_root(path, home);
    if removed {
        let _fp = cfg.write_atomic(config_path, home).map_err(|e| e.message)?;
    }
    Ok(removed)
}

/// Dispatch a [`PurgeRootsCommand`] using explicit config and home paths.
pub fn run_roots_command(
    action: &PurgeRootsCommand,
    config_path: &Path,
    home: &Path,
) -> Result<String, String> {
    match action {
        PurgeRootsCommand::List => {
            let roots = roots_list(config_path, home)?;
            Ok(format_roots_list(&roots))
        }
        PurgeRootsCommand::Add { path } => {
            let added = roots_add(config_path, home, path)?;
            if added.is_cloud {
                Ok(format!(
                    "Added {} [cloud] (requires --allow-cloud when purging)\n",
                    added.path.display()
                ))
            } else {
                Ok(format!("Added {}\n", added.path.display()))
            }
        }
        PurgeRootsCommand::Remove { path } => {
            let removed = roots_remove(config_path, home, path)?;
            if removed {
                Ok(format!("Removed {}\n", path.display()))
            } else {
                Err(format!(
                    "coffee: project root `{}` was not found in config.toml; run `coffee purge roots list` to check stored paths",
                    path.display()
                ))
            }
        }
    }
}

pub(crate) use clean::config::expand_home;
