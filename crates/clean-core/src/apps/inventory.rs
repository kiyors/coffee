//! Read-only macOS app bundle inventory with `Info.plist` parsing, localized
//! display-name resolution, embedded extension discovery, and FDA-safe sizing.
//!
//! Security and hygiene rules (plan section 9.3):
//! - Scans `/Applications`, `~/Applications`, and `/System/Applications` read-only.
//! - Apps under `/System/Applications` are marked `protected` and `read_only`.
//! - Rejects symlinked scan roots and symlinked `.app` bundles.
//! - Rejects item-replacement folders, other macOS installations, and network
//!   volume locations.
//! - Preserves raw display name bytes for matching; callers sanitize ONLY when
//!   rendering to a terminal.
//! - Container/bundle sizing fails closed (`SizeEstimate::unknown = true`) on
//!   Full Disk Access (`EPERM`/`EACCES`) or read errors; apps are still listed.
//! - No size cache persists across invocations.

use super::plist::{parse_plist_file, parse_strings_file, PlistValue};
use crate::accounting::{InodeLedger, SizeEstimate};
use crate::plan::FileIdentity;
use crate::safety::deny::{normalize_lexical, resolve_physical_best_effort};
use crate::safety::path::{capture_identity, fstat_fd, fstatat_nofollow, open_root_no_follow};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// One root directory scanned for `.app` bundles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppScanRoot {
    pub path: PathBuf,
    /// True for system-protected roots like `/System/Applications`.
    pub protected: bool,
    /// True when the root is read-only / non-removable by coffee.
    pub read_only: bool,
}

impl AppScanRoot {
    /// Default macOS application scan roots for `home`.
    pub fn defaults_for_home(home: &Path) -> Vec<Self> {
        vec![
            Self {
                path: PathBuf::from("/Applications"),
                protected: false,
                read_only: false,
            },
            Self {
                path: home.join("Applications"),
                protected: false,
                read_only: false,
            },
            Self {
                path: PathBuf::from("/System/Applications"),
                protected: true,
                read_only: true,
            },
        ]
    }
}

/// Metadata collected for a single installed `.app` bundle.
///
/// All name strings keep their original un-sanitized bytes for exact matching.
/// Use `ui::text::sanitize_terminal` only at render sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    /// Root directory containing this `.app` bundle (e.g. `/Applications`).
    pub root: PathBuf,
    /// Relative path beneath `root` (e.g. `Example.app`).
    pub relative: PathBuf,
    /// Listed full path (`root.join(relative)`).
    pub path: PathBuf,
    /// Physical canonical path (without following a symlinked `.app` itself).
    pub physical_path: PathBuf,
    /// Directory identity captured via `lstat`.
    pub identity: FileIdentity,
    /// Owner UID of the `.app` directory.
    pub owner_uid: u32,
    /// True when the app resides in a protected root (e.g. `/System/Applications`).
    pub protected: bool,
    /// True when the app cannot be removed by `coffee uninstall`.
    pub read_only: bool,
    /// `CFBundleIdentifier` from `Contents/Info.plist`.
    pub bundle_id: Option<String>,
    /// `CFBundleExecutable` from `Contents/Info.plist`.
    pub executable: Option<String>,
    /// Raw resolved display name (localized precedence -> Info.plist -> `.app` stem).
    pub display_name: String,
    /// Raw `CFBundleName` if present.
    pub bundle_name: Option<String>,
    /// `.app` directory stem (without trailing `.app`).
    pub stem: String,
    /// `CFBundleShortVersionString`.
    pub short_version: Option<String>,
    /// `CFBundleVersion`.
    pub build_version: Option<String>,
    /// Embedded extension / helper / login-item / XPC / framework bundle IDs owned by this app.
    pub embedded_bundle_ids: Vec<String>,
    /// Product family identifier derived from bundle ID and name.
    pub family_id: String,
    /// App bundle size estimate (`unknown = true` if unreadable / FDA denied).
    pub estimate: SizeEstimate,
}

impl InstalledApp {
    /// Full path to the main executable if `CFBundleExecutable` is declared and safe.
    pub fn executable_path(&self) -> Option<PathBuf> {
        let exe = self.executable.as_deref()?;
        if exe.is_empty()
            || exe.contains('/')
            || exe.contains("..")
            || exe.chars().any(|c| c.is_control())
        {
            return None;
        }
        Some(self.path.join("Contents").join("MacOS").join(exe))
    }

    /// Best human-readable version string (`short_version (build_version)` or single).
    pub fn version_label(&self) -> Option<String> {
        match (self.short_version.as_deref(), self.build_version.as_deref()) {
            (Some(s), Some(b)) if !s.is_empty() && !b.is_empty() && s != b => {
                Some(format!("{s} ({b})"))
            }
            (Some(s), _) if !s.is_empty() => Some(s.to_string()),
            (_, Some(b)) if !b.is_empty() => Some(b.to_string()),
            _ => None,
        }
    }

    /// All bundle IDs owned directly by this app (main bundle ID + embedded extension IDs).
    pub fn owned_bundle_ids(&self) -> Vec<&str> {
        let mut ids = Vec::new();
        if let Some(id) = self.bundle_id.as_deref().filter(|s| !s.is_empty()) {
            ids.push(id);
        }
        for ext in &self.embedded_bundle_ids {
            if !ext.is_empty() && !ids.contains(&ext.as_str()) {
                ids.push(ext.as_str());
            }
        }
        ids
    }
}

/// Snapshot of installed apps discovered across all configured roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInventory {
    pub snapshot_id: String,
    pub apps: Vec<InstalledApp>,
    pub scanned_roots: Vec<PathBuf>,
    /// True when at least one root or app bundle could not be fully read.
    pub incomplete: bool,
    pub errors: Vec<String>,
}

impl AppInventory {
    pub fn from_apps(
        mut apps: Vec<InstalledApp>,
        scanned_roots: Vec<PathBuf>,
        incomplete: bool,
        errors: Vec<String>,
    ) -> Self {
        apps.sort_by(|a, b| a.path.cmp(&b.path));
        let snapshot_id = compute_snapshot_id(&apps, incomplete);
        Self {
            snapshot_id,
            apps,
            scanned_roots,
            incomplete,
            errors,
        }
    }
}

/// Abstraction over app inventory scanning so guards and tests can re-inventory deterministically.
pub trait AppInventoryProvider {
    fn scan(&self) -> AppInventory;
}

/// Production filesystem app inventory scanner.
#[derive(Debug, Clone)]
pub struct SystemAppInventory {
    roots: Vec<AppScanRoot>,
    preferred_locales: Vec<String>,
    measure_sizes: bool,
}

impl SystemAppInventory {
    pub fn new(roots: Vec<AppScanRoot>, preferred_locales: Vec<String>) -> Self {
        Self {
            roots,
            preferred_locales,
            measure_sizes: true,
        }
    }

    pub fn default_for_home(home: &Path) -> Self {
        Self::new(
            AppScanRoot::defaults_for_home(home),
            detect_preferred_locales(),
        )
    }

    pub fn with_measure_sizes(mut self, measure: bool) -> Self {
        self.measure_sizes = measure;
        self
    }

    pub fn roots(&self) -> &[AppScanRoot] {
        &self.roots
    }
}

impl AppInventoryProvider for SystemAppInventory {
    fn scan(&self) -> AppInventory {
        scan_roots(&self.roots, &self.preferred_locales, self.measure_sizes)
    }
}

mod details;
mod measure;
mod scan;

use measure::compute_snapshot_id;

pub use details::resolve_localized_display_name;
pub use measure::{
    is_item_replacement_or_temp_name, is_rejected_root_path, measure_container_fda_safe,
    measure_dir_fda_safe,
};
pub use scan::{detect_preferred_locales, scan_roots};
