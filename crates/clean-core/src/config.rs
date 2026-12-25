//! Coffee's own cleanup configuration (`$XDG_CONFIG_HOME/coffee/config.toml`).
//!
//! Coffee never reads, migrates, or mutates `~/.config/mole/*`. Unknown keys,
//! wrong types, unsupported schema versions, and unreadable files fail closed.

use crate::safety::deny::Denylist;
use crate::safety::whitelist::Whitelist;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Current configuration schema version.
pub const CONFIG_VERSION: u32 = 1;

/// Minimum allowed `--min-age` duration for project purge (1 hour).
pub const MIN_PURGE_AGE_SECS: u64 = 3600;

/// Minimum and maximum allowed scan depth for project purge.
pub const MIN_PURGE_DEPTH: usize = 1;
pub const MAX_PURGE_DEPTH: usize = 12;

/// Default minimum age string for `[purge].min_age`.
pub const DEFAULT_PURGE_MIN_AGE: &str = "7d";

/// Default maximum depth for `[purge].max_depth`.
pub const DEFAULT_PURGE_MAX_DEPTH: usize = 6;

/// Compiled default project scan roots shared by `purge` and `clutter`
/// (relative to `$HOME`), per plan section 7.3.
pub const DEFAULT_PROJECT_ROOTS: &[&str] = &[
    "www",
    "dev",
    "Projects",
    "GitHub",
    "Code",
    "Workspace",
    "Repos",
    "Development",
    "Developer",
    ".codex/worktrees",
    ".claude/worktrees",
    ".t3/worktrees",
    ".local/share/opencode/repos",
    "workspace",
    "personal/projects",
];

/// Top-level `~/.config/coffee/config.toml` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub projects: ProjectsConfig,
    #[serde(default)]
    pub clean: CleanConfig,
    #[serde(default)]
    pub purge: PurgeConfig,
    #[serde(default)]
    pub ui: UiConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            projects: ProjectsConfig::default(),
            clean: CleanConfig::default(),
            purge: PurgeConfig::default(),
            ui: UiConfig::default(),
        }
    }
}

/// `[projects]` table shared by `purge` and `clutter`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectsConfig {
    #[serde(default)]
    pub roots: Vec<String>,
}

/// `[clean]` table — additive protection only.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanConfig {
    #[serde(default)]
    pub whitelist: Vec<String>,
}

/// `[purge]` defaults (overridden by CLI flags).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PurgeConfig {
    #[serde(default = "default_purge_min_age")]
    pub min_age: String,
    #[serde(default = "default_purge_max_depth")]
    pub max_depth: usize,
}

fn default_purge_min_age() -> String {
    DEFAULT_PURGE_MIN_AGE.to_string()
}

const fn default_purge_max_depth() -> usize {
    DEFAULT_PURGE_MAX_DEPTH
}

impl Default for PurgeConfig {
    fn default() -> Self {
        Self {
            min_age: default_purge_min_age(),
            max_depth: default_purge_max_depth(),
        }
    }
}

/// Display mode for color and live progress output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DisplayMode {
    #[default]
    Auto,
    Always,
    Never,
}

/// `[ui]` preferences.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    #[serde(default)]
    pub color: DisplayMode,
    #[serde(default)]
    pub progress: DisplayMode,
}

/// An entry in `[projects].roots` with cloud detection metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProjectRoot {
    pub path: PathBuf,
    pub is_cloud: bool,
}

/// Atomic snapshot of loaded config and its SHA-256 fingerprint.
#[derive(Debug, Clone)]
pub struct ConfigSnapshot {
    pub config: Config,
    pub whitelist: Whitelist,
    pub fingerprint: String,
    pub source_path: Option<PathBuf>,
    pub loaded_from_disk: bool,
}

impl ConfigSnapshot {
    /// Re-read the source file (if any) and verify the config fingerprint has not changed.
    ///
    /// Fails closed if the file became unreadable, invalid, or drifted after planning.
    pub fn verify_unchanged(&self, home: &Path) -> Result<(), ConfigError> {
        let current = match &self.source_path {
            Some(path) if self.loaded_from_disk => load_from_path(path, home)?,
            Some(path) => load_optional(path, home)?,
            None => return Ok(()),
        };
        if current.fingerprint != self.fingerprint {
            return Err(ConfigError::new(format!(
                "coffee: configuration changed after planning (expected {}, found {}); rerun discovery to build a fresh plan",
                self.fingerprint, current.fingerprint
            )));
        }
        Ok(())
    }
}

/// Configuration error whose message starts with `coffee:` and names a next action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub message: String,
}

impl ConfigError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

mod load;
mod parse;
mod paths;

pub use load::{load_from_path, load_optional};
pub use parse::expand_home;
pub use paths::{config_path_from, default_config_path, parse_duration};

#[cfg(test)]
mod tests;
