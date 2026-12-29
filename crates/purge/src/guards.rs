//! Per-candidate safety guards and fd-relative subtree audit for project purge.
//!
//! Covers:
//! - Process holder probe trait (`ProcessProbe`) with `NoProcessProbe` test double
//! - Key-material / secret-name detection (names only; never reads contents)
//! - Cloud-root and dataless (`SF_DATALESS` on macOS) checks
//! - Exact top-level `node_modules` cache exemptions (mtime only, never pruning safety checks)
//! - Single-pass fd-relative, no-follow subtree audit verifying ownership, mount boundary,
//!   nested `.git`, key material, dataless flags, whitelist, authored manifests, and size estimate.

use clean::accounting::{InodeLedger, SizeEstimate};
use clean::plan::FileIdentity;
use clean::safety::path::{
    fstat_fd, fstatat_nofollow, open_dir_beneath_no_follow, open_root_no_follow,
    validate_relative_components, EntryStat,
};
use clean::safety::whitelist::Whitelist;
use std::collections::BTreeSet;
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// macOS BSD `SF_DATALESS` stat flag (indicates an evicted CloudStorage/iCloud placeholder).
pub const MACOS_SF_DATALESS: u32 = 0x4000_0000;

/// Exact top-level directories inside `node_modules` exempt from the newer-than-install-record check.
///
/// Safety checks (ownership, mount crossing, nested `.git`, key material, dataless, whitelist)
/// still recurse into these directories.
pub const NODE_MODULES_CACHE_EXEMPT_DIRS: &[&str] =
    &[".cache", ".vite", ".vite-temp", ".vitest-cache", ".astro"];

/// Exact top-level file inside `node_modules` exempt from the newer-than-install-record check.
pub const NODE_MODULES_CACHE_EXEMPT_FILE: &str = ".DS_Store";

/// Top-level manifest filenames that indicate authored source if found directly inside a candidate.
const AUTHORED_ROOT_MANIFESTS: &[&str] = &[
    "Cargo.toml",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "Package.swift",
    "pyproject.toml",
];

/// Outcome of probing whether any current-user process holds a target or owning project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessVerdict {
    /// A running process holds the candidate or project.
    Held(String),
    /// No running process holds the candidate or project.
    Clear { snapshot_id: String },
    /// Probe was incomplete, timed out, or unreadable (fail closed: keep).
    Unknown(String),
}

/// Injected process-holder guard (wired to M1's `safety::process` during integration).
pub trait ProcessProbe: Send + Sync {
    fn holds(
        &self,
        target: &Path,
        project: Option<&Path>,
        kind: &str,
    ) -> Result<ProcessVerdict, String>;
}

/// Conservative test double that reports no holding processes.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProcessProbe;

impl ProcessProbe for NoProcessProbe {
    fn holds(
        &self,
        _target: &Path,
        _project: Option<&Path>,
        _kind: &str,
    ) -> Result<ProcessVerdict, String> {
        Ok(ProcessVerdict::Clear {
            snapshot_id: "no-process-probe".to_string(),
        })
    }
}

/// Return true if a stat `st_flags` value indicates a dataless placeholder file.
pub const fn is_dataless_flag(flags: u32) -> bool {
    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    {
        (flags & MACOS_SF_DATALESS) != 0
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    {
        let _ = flags;
        false
    }
}

/// Platform-neutral helper for testing the macOS `SF_DATALESS` bit directly.
pub const fn is_macos_sf_dataless(flags: u32) -> bool {
    (flags & MACOS_SF_DATALESS) != 0
}

pub use clean::safety::{is_key_material_name, system_time_to_ns};

/// Return true if a top-level entry name inside a candidate represents an authored manifest.
pub fn is_authored_root_manifest(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| AUTHORED_ROOT_MANIFESTS.contains(&s))
}

/// Return true if `entry_name` is an exact top-level `node_modules` cache directory
/// whose contents are exempt from the install-record mtime check.
pub fn is_node_modules_cache_exempt_dir(entry_name: &OsStr) -> bool {
    entry_name
        .to_str()
        .is_some_and(|s| NODE_MODULES_CACHE_EXEMPT_DIRS.contains(&s))
}

/// Evaluate whether `mtime_ns` is strictly older than `min_age` relative to `now`.
///
/// Rejects future timestamps (returns `Err`) so skewed mtimes fail closed.
pub fn check_age_ns(mtime_ns: i128, now: SystemTime, min_age: Duration) -> Result<u64, String> {
    let now_ns = system_time_to_ns(now)
        .ok_or_else(|| "current system clock is out of range for age comparison".to_string())?;
    if mtime_ns > now_ns {
        return Err("target timestamp is in the future".to_string());
    }
    let elapsed_ns = now_ns.saturating_sub(mtime_ns);
    let elapsed_secs = u64::try_from(elapsed_ns / 1_000_000_000).unwrap_or(u64::MAX);
    if elapsed_secs < min_age.as_secs() {
        return Err(format!(
            "age {}s is below minimum {}s",
            elapsed_secs,
            min_age.as_secs()
        ));
    }
    Ok(elapsed_secs)
}

mod audit;

pub(crate) use audit::read_dir_entries_fd;
pub use audit::{audit_candidate_subtree, AuditOptions, AuditViolation, SubtreeAudit};
