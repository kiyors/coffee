//! Compiled hard denylist and allowed-root containment checks.
//!
//! User configuration can add protection via the whitelist, but it can never
//! remove an entry from this denylist. Checks run on both lexical and physical
//! paths, and refuse targets that are equal to or ancestors of protected paths.

use std::fmt;
use std::path::{Component, Path, PathBuf};

/// Version recorded in [`crate::plan::Guard::NotSystemPath`] evidence.
pub const DENYLIST_VERSION: u32 = 1;

/// How a protected path constrains candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMode {
    /// Refuse the protected path itself and any ancestor of it, while allowing
    /// explicitly scoped children beneath it (for example `~/Library/Caches/npm`
    /// beneath `~/Library/Caches`).
    ExactOrAncestor,
    /// Refuse the protected path itself, any ancestor of it, and any descendant
    /// beneath it (for example `/System`, `/nix/store`, `~/.ssh`, `~/Documents`).
    SubtreeAndAncestor,
}

/// A compiled protected path rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyRule {
    pub path: PathBuf,
    pub mode: MatchMode,
    pub label: &'static str,
}

/// Contextual exceptions allowed only by specific scopes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DenyContext {
    /// Permit an explicitly matched `.app` bundle directly under `/Applications`.
    pub allow_app_bundle: bool,
    /// Permit entries strictly beneath `~/.Trash` (used exclusively by the `trash` scope).
    pub allow_trash_contents: bool,
    /// Permit entries strictly beneath fixed WhatsApp media / Downloads cleanup roots
    /// (used exclusively by the confirmation-gated `media` scope).
    pub allow_media_contents: bool,
    /// Permit targets beneath known cloud-synced roots (requires `--allow-cloud`).
    pub allow_cloud: bool,
}

/// Evidence returned when a candidate is refused by the denylist or root check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyMatch {
    pub matched_rule: PathBuf,
    pub mode: MatchMode,
    pub label: &'static str,
    pub via_physical_path: bool,
}

impl fmt::Display for DenyMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let which = if self.via_physical_path {
            "physical path"
        } else {
            "lexical path"
        };
        write!(
            f,
            "coffee: refused protected path `{}` ({}) matched via {which}",
            self.matched_rule.display(),
            self.label,
        )
    }
}

/// Compiled denylist anchored to a user's home directory.
#[derive(Debug, Clone)]
pub struct Denylist {
    rules: Vec<DenyRule>,
    cloud_roots: Vec<PathBuf>,
    cloud_roots_phys: Vec<PathBuf>,
    home: PathBuf,
    home_phys: PathBuf,
}

/// Known cloud-synced directory names directly under `$HOME`.
const HOME_CLOUD_SUBDIRS: &[&str] = &[
    "Library/CloudStorage",
    "Library/Mobile Documents",
    "Dropbox",
    "Google Drive",
    "OneDrive",
    "Box",
    "pCloud",
    "Syncthing",
];

mod list;
mod paths;

pub use paths::{
    is_equal_or_ancestor, is_equal_or_beneath, is_strictly_beneath, normalize_lexical,
    require_strictly_beneath_root, resolve_physical_best_effort,
};

#[cfg(test)]
mod tests;
