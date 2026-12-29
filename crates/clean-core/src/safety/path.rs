//! Fd-relative, no-follow path inspection and deletion primitives.
//!
//! All traversals pin directory file descriptors with `O_NOFOLLOW | O_DIRECTORY`
//! (and `openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS` on Linux where
//! supported) and inspect entries via `fstatat(..., AT_SYMLINK_NOFOLLOW)`.
//! `std::fs::remove_dir_all` is never used here.

use crate::accounting::{InodeLedger, SizeEstimate};
use crate::plan::FileIdentity;
use std::collections::BTreeSet;
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Captured `lstat`/`fstatat` metadata for a single filesystem entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryStat {
    pub identity: FileIdentity,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u64,
    /// Allocated 512-byte blocks (`st_blocks`).
    pub blocks: u64,
    /// Platform file flags (`st_flags` on macOS/BSD, 0 on Linux).
    pub flags: u32,
}

impl EntryStat {
    #[allow(clippy::unnecessary_cast)]
    fn from_raw(raw: &libc::stat) -> Self {
        let mtime_ns = i128::from(raw.st_mtime) * 1_000_000_000 + i128::from(raw.st_mtime_nsec);
        let ctime_ns = i128::from(raw.st_ctime) * 1_000_000_000 + i128::from(raw.st_ctime_nsec);
        let blocks = u64::try_from(raw.st_blocks).unwrap_or(0);

        #[cfg(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        ))]
        let flags = raw.st_flags as u32;
        #[cfg(not(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd"
        )))]
        let flags = 0u32;

        Self {
            identity: FileIdentity {
                dev: raw.st_dev as u64,
                ino: raw.st_ino as u64,
                mode: raw.st_mode as u32,
                size: u64::try_from(raw.st_size).unwrap_or(0),
                mtime_ns,
                ctime_ns,
            },
            uid: raw.st_uid as u32,
            gid: raw.st_gid as u32,
            nlink: raw.st_nlink as u64,
            blocks,
            flags,
        }
    }

    pub const fn is_symlink(&self) -> bool {
        self.identity.is_symlink()
    }

    pub const fn is_dir(&self) -> bool {
        self.identity.is_dir()
    }

    pub const fn is_file(&self) -> bool {
        self.identity.is_file()
    }

    /// Allocated bytes computed from POSIX 512-byte blocks (`st_blocks * 512`).
    pub const fn allocated_bytes(&self) -> u64 {
        self.blocks.saturating_mul(512)
    }

    /// Whether this entry carries the macOS/BSD `SF_DATALESS` cloud-placeholder flag.
    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    pub const fn is_dataless(&self) -> bool {
        const SF_DATALESS: u32 = 0x4000_0000;
        (self.flags & SF_DATALESS) != 0
    }

    /// Whether this entry carries the macOS/BSD `SF_DATALESS` cloud-placeholder flag.
    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    pub const fn is_dataless(&self) -> bool {
        false
    }

    /// Whether macOS/BSD file flags (`UF_IMMUTABLE`, `SF_IMMUTABLE`, and on
    /// macOS `SF_RESTRICTED` / `SF_NOUNLINK`) prevent unlinking this entry.
    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    #[allow(clippy::unnecessary_cast)]
    pub const fn is_unlink_protected(&self) -> bool {
        #[cfg(target_os = "macos")]
        const MACOS_PROTECTED: u32 = 0x0008_0000 | 0x0010_0000; // SF_RESTRICTED | SF_NOUNLINK
        #[cfg(not(target_os = "macos"))]
        const MACOS_PROTECTED: u32 = 0;
        let mask = (libc::SF_IMMUTABLE | libc::UF_IMMUTABLE) as u32 | MACOS_PROTECTED;
        (self.flags & mask) != 0
    }

    /// Whether OS file flags prevent unlinking this entry (always false on Linux here).
    #[cfg(not(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    pub const fn is_unlink_protected(&self) -> bool {
        false
    }
}

/// Errors returned by fd-relative path safety checks and deletions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSafetyError {
    pub kind: PathErrorKind,
    pub path: PathBuf,
    pub message: String,
    /// True only when at least one `unlinkat` succeeded before failure.
    pub partial: bool,
    /// Underlying errno when the failure came from an OS call.
    pub raw_os_error: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathErrorKind {
    InvalidPath,
    NotFound,
    SymlinkEncountered,
    IdentityMismatch,
    MountCrossing,
    OwnershipMismatch,
    Protected,
    Io,
}

impl PathSafetyError {
    fn new(kind: PathErrorKind, path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            kind,
            path: path.into(),
            message: message.into(),
            partial: false,
            raw_os_error: None,
        }
    }

    fn with_partial(mut self, partial: bool) -> Self {
        self.partial = partial;
        self
    }

    /// True when the OS denied access (`EPERM` or `EACCES`), such as macOS SIP,
    /// Data Vaults, or Full Disk Access restrictions.
    pub const fn is_permission_denied(&self) -> bool {
        matches!(self.raw_os_error, Some(libc::EPERM | libc::EACCES))
    }

    fn io(path: impl Into<PathBuf>, err: io::Error, action: &str) -> Self {
        let p = path.into();
        let raw_os_error = err.raw_os_error();
        let kind = match raw_os_error {
            Some(libc::ENOENT) => PathErrorKind::NotFound,
            Some(libc::ELOOP) => PathErrorKind::SymlinkEncountered,
            _ => PathErrorKind::Io,
        };
        Self {
            kind,
            message: format!("coffee: failed to {action} `{}`: {err}", p.display()),
            path: p,
            partial: false,
            raw_os_error,
        }
    }
}

impl fmt::Display for PathSafetyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PathSafetyError {}

/// Outcome of a verified recursive delete or unlink operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteReport {
    pub estimate: SizeEstimate,
    pub unlinked_dirs: u64,
    pub unlinked_symlinks: u64,
}

/// Callback invoked on relative paths under the root during preflight and deletion.
/// The second argument is true when the entry itself is a symlink; callers must
/// then only protect the directory entry and its parent, not the link destination.
/// Returning `Some(reason)` refuses deletion with [`PathErrorKind::Protected`].
pub type PathGuard<'a> = dyn Fn(&Path, bool) -> Option<String> + 'a;

/// Options governing verified deletion beneath an allowed root.
pub struct DeleteOptions<'a> {
    /// Expected root directory identity captured during planning.
    pub expected_root: Option<FileIdentity>,
    /// Expected target entry identity captured during planning.
    pub expected_target: FileIdentity,
    /// Expected owner UID for the target and every descendant.
    pub expected_uid: u32,
    /// Optional guard callback invoked on each relative path under the root
    /// (including the target itself and every descendant).
    pub guard: Option<&'a PathGuard<'a>>,
}

/// Return the effective UID of the current process.
pub fn current_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and always succeeds.
    unsafe { libc::geteuid() }
}

/// Validate that `relative` is non-empty, strictly relative, contains only normal
/// path components (no `.`, `..`, root dir, or prefixes), and has no interior NULs.
pub fn validate_relative_components(relative: &Path) -> Result<Vec<CString>, PathSafetyError> {
    if relative.as_os_str().is_empty() {
        return Err(PathSafetyError::new(
            PathErrorKind::InvalidPath,
            relative,
            "coffee: target path equals its allowed root; targets must be strictly beneath the root",
        ));
    }
    if relative.is_absolute() {
        return Err(PathSafetyError::new(
            PathErrorKind::InvalidPath,
            relative,
            format!(
                "coffee: expected relative path beneath allowed root, got absolute path `{}`",
                relative.display()
            ),
        ));
    }
    let bytes = relative.as_os_str().as_bytes();
    if bytes.starts_with(b"/") || bytes.ends_with(b"/") {
        return Err(PathSafetyError::new(
            PathErrorKind::InvalidPath,
            relative,
            format!(
                "coffee: relative path `{}` must not have leading or trailing slashes",
                relative.display()
            ),
        ));
    }
    let mut parts = Vec::new();
    for seg in bytes.split(|&b| b == b'/') {
        if seg.is_empty() || seg == b"." || seg == b".." {
            return Err(PathSafetyError::new(
                PathErrorKind::InvalidPath,
                relative,
                format!(
                    "coffee: relative path `{}` contains disallowed traversal component; keep targets strictly beneath their root",
                    relative.display()
                ),
            ));
        }
        let c = CString::new(seg).map_err(|_| {
            PathSafetyError::new(
                PathErrorKind::InvalidPath,
                relative,
                format!(
                    "coffee: path component `{}` contains an interior NUL byte",
                    relative.display()
                ),
            )
        })?;
        parts.push(c);
    }
    if parts.is_empty() {
        return Err(PathSafetyError::new(
            PathErrorKind::InvalidPath,
            relative,
            "coffee: target path has no descendant component",
        ));
    }
    Ok(parts)
}

/// Validate that `root` is an absolute path with only root + normal components.
/// Checks raw `/` segments on Unix so interior `.` and `..` cannot be silently dropped
/// by `Path::components()`.
fn split_absolute_components(root: &Path) -> Result<Vec<CString>, PathSafetyError> {
    if !root.is_absolute() {
        return Err(PathSafetyError::new(
            PathErrorKind::InvalidPath,
            root,
            format!(
                "coffee: allowed root `{}` must be an absolute path",
                root.display()
            ),
        ));
    }
    let mut parts = Vec::new();
    for seg in root.as_os_str().as_bytes().split(|&b| b == b'/') {
        if seg.is_empty() {
            continue;
        }
        if seg == b"." || seg == b".." {
            return Err(PathSafetyError::new(
                PathErrorKind::InvalidPath,
                root,
                format!(
                    "coffee: allowed root `{}` contains disallowed traversal component; canonicalize the root first",
                    root.display()
                ),
            ));
        }
        let c = CString::new(seg).map_err(|_| {
            PathSafetyError::new(
                PathErrorKind::InvalidPath,
                root,
                format!(
                    "coffee: root path `{}` contains an interior NUL byte",
                    root.display()
                ),
            )
        })?;
        parts.push(c);
    }
    Ok(parts)
}

/// Open a direct child directory beneath `parent` without following symlinks,
/// returning the raw `io::Error` for callers that handle `ENOENT`/`ELOOP` directly.
mod delete;
mod inspect;
mod open;

pub use delete::{delete_verified_beneath, unlink_symlink_beneath};
pub(crate) use inspect::inspect_entry_at;
#[cfg(test)]
use inspect::unlink_at;
pub use inspect::{inspect_beneath, inspect_with_ledger, verify_same_filesystem};
pub use open::{
    capture_identity, clear_errno, fstat_fd, fstatat_nofollow, open_dir_at_nofollow,
    open_dir_beneath_no_follow, open_dir_nofollow_raw, open_parent_and_leaf, open_root_no_follow,
    path_case_sensitive, read_dir_entries, readlinkat_os, verify_identity, volume_case_sensitive,
};

#[cfg(any(test, feature = "test-utils"))]
pub mod test_helpers;

#[cfg(test)]
mod tests;
