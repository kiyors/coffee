//! Native `external` scope discovery and pre-delete revalidation (plan sections 8.4, 9.9, 11 M6).
//!
//! Validates a single mounted external volume on macOS via bounded `diskutil info -plist`
//! converted through `/usr/bin/plutil -convert json -o - -` (no extra dependencies),
//! cross-checked against live `fstatfs` and parent `st_dev` mount-point verification.
//!
//! Removes only `.DS_Store`, AppleDouble `._*` regular files, and `.TemporaryItems`
//! strictly beneath the validated volume root. Prunes `.Trashes`, `.Spotlight-V100`,
//! `.fseventsd`, `.DocumentRevisions-V100`, `.Trash*`, and other system roots.
//!
//! Fails closed on any unknown, partial, malformed, timed-out, internal, network,
//! read-only, symlinked, or unmounted volume. Linux external-volume validation is
//! deferred and refuses explicitly.

#[cfg(any(target_os = "macos", test))]
use crate::accounting::{InodeLedger, SizeEstimate};
use crate::engine::PlanBuildInput;
use crate::plan::Action;
#[cfg(any(target_os = "macos", test))]
use crate::plan::{
    ActionId, ActionKind, ExclusionReason, Guard, Proof, Scope, Sink, TargetKind, TargetRef,
};
#[cfg(any(target_os = "macos", test))]
use crate::safety::deny::{DenyContext, Denylist, DENYLIST_VERSION};
#[cfg(any(target_os = "macos", test))]
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_dir_beneath_no_follow, volume_case_sensitive, EntryStat,
    PathErrorKind,
};
use crate::safety::process::ProcessSnapshot;
#[cfg(any(target_os = "macos", test))]
use crate::safety::whitelist::{Whitelist, WhitelistHitKind};
use crate::scopes::DiscoveryOutput;
#[cfg(any(target_os = "macos", test))]
use crate::scopes::{exclude, is_dataless, read_dir_names_fd};
#[cfg(any(target_os = "macos", test))]
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", test))]
use std::collections::BTreeSet;
#[cfg(any(target_os = "macos", test))]
use std::ffi::{CStr, OsStr};
#[cfg(target_os = "macos")]
use std::os::fd::AsRawFd;
#[cfg(any(target_os = "macos", test))]
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// Default per-action timeout for external metadata removals.
pub const DEFAULT_EXTERNAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Default timeout for each bounded volume probe subprocess (`diskutil` / `plutil`).
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum directory depth relative to the volume root during metadata traversal.
pub const MAX_EXTERNAL_DEPTH: usize = 64;

/// Maximum captured stdout/stderr bytes from a volume probe subprocess (1 MiB).
pub const MAX_PROBE_OUTPUT_BYTES: usize = 1024 * 1024;

/// Name of the [`Guard::TargetSpecific`] record pinning the validated external volume.
pub const VOLUME_GUARD_NAME: &str = "external-volume";

/// Refused `BusProtocol` tokens (checked ASCII case-insensitively as substrings).
const REFUSED_BUS_PROTOCOLS: &[&str] = &[
    "network",
    "smb",
    "cifs",
    "nfs",
    "afp",
    "webdav",
    "dav",
    "ftp",
    "sftp",
    "ssh",
    "iscsi",
    "fuse",
    "cloud",
    "remote",
    "http",
    "virtual",
    "disk image",
];

/// Refused filesystem types (checked ASCII case-insensitively for exact match or prefix).
const REFUSED_FS_TYPES: &[&str] = &[
    "smbfs", "nfs", "afpfs", "webdav", "ftpfs", "cifs", "sshfs", "fuse", "macfuse", "osxfuse",
    "autofs", "devfs", "synthfs", "acfs", "lifs", "tmpfs", "procfs", "fdescfs",
];

/// System and recoverable-data directory names pruned at any depth (matched ASCII case-insensitively).
const PRUNED_DIR_NAMES: &[&str] = &[
    ".trashes",
    ".trash",
    ".spotlight-v100",
    ".fseventsd",
    ".documentrevisions-v100",
    ".hfs+ private directory data\r",
    "\0\0\0\0hfs+ private data",
    ".pkinstallsandboxmanager",
    ".pkinstallsandboxmanager-systemsoftware",
    ".mobilebackups",
    ".mobilebackups.trash",
    ".timemachine",
    "backups.backupdb",
    "system",
    "library",
    "private",
    ".bzvol",
];

/// Structured, validated metadata for an external volume.
///
/// Human-readable volume labels (`VolumeName`) are deliberately excluded so they
/// can never be used as authorization evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub mount_point: PathBuf,
    pub device_node: String,
    pub device_identifier: String,
    pub internal: bool,
    pub bus_protocol: String,
    pub writable: bool,
    pub volume_uuid: Option<String>,
    pub filesystem_type: Option<String>,
}

/// Evidence serialized into [`Guard::TargetSpecific`] and rechecked in [`revalidate`].
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct VolumeIdentityEvidence {
    mount_point: PathBuf,
    device_node: String,
    device_identifier: String,
    bus_protocol: String,
    volume_uuid: Option<String>,
    root_dev: u64,
    root_ino: u64,
    root_mode: u32,
}

mod discover;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod temporary;
mod volume;
#[cfg(any(target_os = "macos", test))]
mod walk;

pub use discover::{discover, revalidate};
pub use volume::{
    is_pruned_dir_name, is_refused_bus_protocol, is_refused_fs_type,
    is_removable_metadata_file_name, is_removable_metadata_name, parse_and_validate_volume_json,
};
#[cfg(any(target_os = "macos", test))]
pub(crate) use volume::{normalize_mount_path, validate_volume_path_syntax};

#[cfg(any(target_os = "macos", test))]
use temporary::*;
#[cfg(any(target_os = "macos", test))]
use volume::*;
#[cfg(any(target_os = "macos", test))]
use walk::*;

#[cfg(test)]
mod tests;
