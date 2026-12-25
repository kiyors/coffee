//! Reusable collision-safe, same-volume Trash sink (plan sections 8.4, 9.3, and 9.8).
//!
//! Used by M5 native `uninstall` and M6 `orphans`.
//!
//! Safety guarantees:
//! - Pins the allowed root and Trash directory with `open_root_no_follow`.
//! - Verifies planned identity, ownership, and same-filesystem containment before moving.
//! - Rejects symlinked Trash roots and cross-volume moves (`EXDEV`); NEVER falls back
//!   to copy+delete or direct deletion.
//! - Uses atomic no-replace rename on macOS (`renameatx_np` with `RENAME_EXCL`) and
//!   Linux (`renameat2` with `RENAME_NOREPLACE`), refusing other platforms cleanly.
//! - Reports [`Outcome::Trashed`] so Trash bytes are never counted as freed space.

use crate::accounting::SizeEstimate;
use crate::plan::{FileIdentity, Outcome};
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_root_no_follow, verify_identity, EntryStat, PathErrorKind,
    PathSafetyError,
};
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum number of collision-suffix attempts before failing closed.
const MAX_COLLISION_ATTEMPTS: u32 = 1000;

/// Classification of Trash sink failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashErrorKind {
    CrossVolume,
    RenameFailed,
    InvalidPath,
    SymlinkEncountered,
    IdentityMismatch,
    OwnershipMismatch,
    PermissionDenied,
    Io,
}

/// Error returned by [`move_to_trash_beneath`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashError {
    pub kind: TrashErrorKind,
    pub path: PathBuf,
    pub message: String,
    pub partial: bool,
}

impl TrashError {
    fn new(kind: TrashErrorKind, path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            kind,
            path: path.into(),
            message: message.into(),
            partial: false,
        }
    }

    fn from_path_err(err: PathSafetyError) -> Self {
        let kind = match err.kind {
            PathErrorKind::InvalidPath => TrashErrorKind::InvalidPath,
            PathErrorKind::SymlinkEncountered => TrashErrorKind::SymlinkEncountered,
            PathErrorKind::IdentityMismatch => TrashErrorKind::IdentityMismatch,
            PathErrorKind::MountCrossing => TrashErrorKind::CrossVolume,
            PathErrorKind::OwnershipMismatch => TrashErrorKind::OwnershipMismatch,
            PathErrorKind::Protected => TrashErrorKind::PermissionDenied,
            PathErrorKind::Io | PathErrorKind::NotFound => TrashErrorKind::Io,
        };
        Self {
            kind,
            path: err.path,
            message: err.message,
            partial: err.partial,
        }
    }

    /// Whether this error should be reported as `Outcome::Skipped` rather than `Outcome::Failed`.
    pub const fn is_skip(&self) -> bool {
        matches!(
            self.kind,
            TrashErrorKind::IdentityMismatch
                | TrashErrorKind::SymlinkEncountered
                | TrashErrorKind::OwnershipMismatch
        )
    }
}

impl fmt::Display for TrashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TrashError {}

/// Successful result of moving a target into Trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashReceipt {
    pub original: PathBuf,
    pub trashed_path: PathBuf,
    pub estimate: SizeEstimate,
}

impl TrashReceipt {
    /// Convert this receipt into an [`Outcome::Trashed`] (never `Outcome::Removed`).
    pub fn into_outcome(self) -> Outcome {
        Outcome::Trashed {
            logical: self.estimate.logical,
            allocated: self.estimate.allocated,
            files: self.estimate.files,
        }
    }
}

/// Options governing a single verified Trash move.
pub struct TrashOptions {
    /// Optional expected allowed-root identity captured during planning.
    pub expected_root: Option<FileIdentity>,
    /// Expected target entry identity captured during planning.
    pub expected_target: FileIdentity,
    /// Expected owner UID for the target entry.
    pub expected_uid: u32,
    /// Reject moving a symlink target itself.
    pub reject_symlink_target: bool,
    /// Whether to measure the target subtree before moving.
    /// Set to `false` when Full Disk Access is absent for protected containers.
    pub measure_size: bool,
    /// Timestamp used for collision-safe naming.
    pub now: SystemTime,
}

/// Return the user's platform Trash contents directory.
///
/// - macOS: `<home>/.Trash`
/// - Linux: `$XDG_DATA_HOME/Trash/files` (when absolute and non-empty), else
///   `<home>/.local/share/Trash/files`
pub fn resolve_user_trash_dir(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join(".Trash")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local").join("share"));
        base.join("Trash").join("files")
    }
}

/// Return the freedesktop Trash `info/` sibling directory for a `.../Trash/files` dir,
/// if applicable.
pub fn freedesktop_info_dir(trash_files_dir: &Path) -> Option<PathBuf> {
    if trash_files_dir.file_name() == Some(OsStr::new("files")) {
        let trash_root = trash_files_dir.parent()?;
        if trash_root.file_name() == Some(OsStr::new("Trash")) {
            return Some(trash_root.join("info"));
        }
    }
    None
}

/// Format a collision candidate filename by inserting `suffix` before the last extension
/// (preserving `.app` bundles and multi-byte names without lossy UTF-8 conversion),
/// truncating the stem when necessary so the result fits within `NAME_MAX` (255 bytes).
pub fn format_collision_candidate(name: &OsStr, suffix: &str) -> OsString {
    const MAX_NAME_BYTES: usize = 255;
    let bytes = name.as_bytes();
    // Keep dotfiles like `.foo` intact by searching only after byte 0.
    let dot_pos = bytes
        .iter()
        .rposition(|&b| b == b'.')
        .filter(|&pos| pos > 0 && pos + 1 < bytes.len());
    let (stem, ext) = match dot_pos {
        Some(pos) => (&bytes[..pos], &bytes[pos..]),
        None => (bytes, &[][..]),
    };
    let suffix_bytes = suffix.as_bytes();
    let max_stem = MAX_NAME_BYTES.saturating_sub(suffix_bytes.len() + ext.len());
    let stem_slice = if stem.len() > max_stem {
        // Avoid slicing inside a UTF-8 codepoint when the stem is valid UTF-8.
        let mut end = max_stem;
        if let Ok(s) = std::str::from_utf8(stem) {
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
        }
        &stem[..end]
    } else {
        stem
    };
    let mut out = Vec::with_capacity(stem_slice.len() + suffix_bytes.len() + ext.len());
    out.extend_from_slice(stem_slice);
    out.extend_from_slice(suffix_bytes);
    out.extend_from_slice(ext);
    OsString::from_vec(out)
}

/// Format a UTC timestamp as `YYYY-MM-DD HH.MM.SS` without extra crates.
pub fn format_trash_timestamp(now: SystemTime) -> String {
    let (year, month, day, hour, min, sec) = utc_components(now);
    format!("{year:04}-{month:02}-{day:02} {hour:02}.{min:02}.{sec:02}")
}

/// Format an ISO-8601 UTC timestamp for freedesktop `.trashinfo` files.
fn format_iso8601_utc(now: SystemTime) -> String {
    let (year, month, day, hour, min, sec) = utc_components(now);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}")
}

fn utc_components(now: SystemTime) -> (i64, u32, u32, u64, u64, u64) {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, hour, min, sec)
}

// Howard Hinnant's civil-from-days algorithm (public domain).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

mod fs;
mod sink;

pub use sink::move_to_trash_beneath;

#[cfg(test)]
mod tests;
