//! Native `tmp` scope discovery for `/tmp` (physical `/private/tmp` on macOS) and `$TMPDIR`
//! (plan section 9.5).
//!
//! Rules:
//! - `/tmp`: only known junk prefixes/exact names, owned by current user, older than `min_age`,
//!   not protected.
//! - `$TMPDIR`: current-user entries older than `min_age`, excluding protected names, sockets,
//!   locks, special files, and active process holders.
//! - Physical roots are deduplicated so `/tmp` and `/private/tmp` (or `$TMPDIR=/tmp`) are
//!   scanned once, with the stricter `/tmp` junk-only rule taking precedence.
//! - Symlinks are unlinked as links, never followed.

use crate::accounting::InodeLedger;
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, Guard, Proof, Scope, Sink, TargetKind,
    TargetRef, Warning,
};
use crate::safety::deny::{DenyContext, Denylist, DENYLIST_VERSION};
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_root_no_follow, readlinkat_os, volume_case_sensitive,
    EntryStat, PathErrorKind,
};
use crate::safety::process::ProcessSnapshot;
use crate::safety::whitelist::Whitelist;
use crate::scopes::{exclude, read_dir_names_fd, DiscoveryOutput, SubtreeReject};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Default minimum age for `tmp` entries (24 hours).
pub const DEFAULT_MIN_AGE: u64 = 86_400;

/// Minimum allowed `--min-age` for `tmp` (1 hour). `0` is rejected.
pub const MIN_ALLOWED_AGE: u64 = 3_600;

/// Default per-action timeout for temp entry removals.
pub const DEFAULT_TMP_TIMEOUT: Duration = Duration::from_secs(30);

const PROTECTED_PREFIXES: &[&str] = &[
    "tmux-",
    "aerospace",
    "zsh-fzf-tab",
    ".com.apple",
    "com.apple.",
    ".X11-unix",
    ".ICE-unix",
    ".XIM-unix",
    ".font-unix",
    "systemd-private-",
    "hypr",
    "wayland-",
    "dbus-",
    "ssh-",
    "gpg-agent",
    "zombie-reaper",
    "system-cleanup",
    "coffee",
];

const PROTECTED_SUFFIXES: &[&str] = &[".sock"];
const PROTECTED_EXACT: &[&str] = &["powerlog"];

const LOCK_SUFFIXES: &[&str] = &[".lock", ".lck", ".pid"];
const LOCK_EXACT: &[&str] = &[
    "SingletonLock",
    "SingletonSocket",
    "SingletonCookie",
    "lockfile",
];

const JUNK_PREFIXES: &[&str] = &["nix-develop-", "nix-shell.", "chromalayer-vectors-"];
const JUNK_EXACT: &[&str] = &["dbg.rs", "msg.txt"];

/// Whether `name` must be left alone regardless of age or root.
pub fn is_protected(name: &str) -> bool {
    PROTECTED_EXACT.contains(&name)
        || PROTECTED_SUFFIXES.iter().any(|s| name.ends_with(s))
        || PROTECTED_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Whether `name` looks like a lock file that must be skipped under `$TMPDIR`.
pub fn is_lock_name(name: &str) -> bool {
    LOCK_EXACT.contains(&name) || LOCK_SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// Whether `name` is known `/tmp` junk. Protection always wins.
pub fn is_junk(name: &str) -> bool {
    !is_protected(name)
        && (JUNK_EXACT.contains(&name) || JUNK_PREFIXES.iter().any(|p| name.starts_with(p)))
}

/// Whether `stat` represents a POSIX Unix socket (`S_IFSOCK`).
#[cfg(unix)]
// `mode_t` is `u16` on Darwin and `u32` on Linux.
#[allow(clippy::unnecessary_cast)]
pub const fn is_socket(stat: &EntryStat) -> bool {
    (stat.identity.mode & libc::S_IFMT as u32) == libc::S_IFSOCK as u32
}

/// Which classification rule applies to a tmp root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmpRootKind {
    /// Shared `/tmp`: known junk names only.
    SharedSystemTmp,
    /// Per-user `$TMPDIR`: any stale user entry except protected/locks/sockets/holders.
    UserTmpDir,
}

/// One root to scan for `tmp`.
#[derive(Debug, Clone)]
pub struct TmpRoot {
    pub path: PathBuf,
    pub kind: TmpRootKind,
}

/// Inputs for `tmp` discovery (injectable for tests).
pub struct TmpDiscoveryContext<'a> {
    pub roots: Vec<TmpRoot>,
    pub min_age: Duration,
    pub now: SystemTime,
    pub expected_uid: u32,
    pub config_fingerprint: &'a str,
    pub denylist: &'a Denylist,
    pub whitelist: &'a Whitelist,
    pub processes: &'a ProcessSnapshot,
    pub timeout: Duration,
}

/// Build the default `/tmp` + `$TMPDIR` roots from the environment.
pub fn default_roots() -> Vec<TmpRoot> {
    let mut roots = vec![TmpRoot {
        path: PathBuf::from("/tmp"),
        kind: TmpRootKind::SharedSystemTmp,
    }];
    if let Some(tmpdir) = std::env::var_os("TMPDIR").filter(|v| !v.is_empty()) {
        roots.push(TmpRoot {
            path: PathBuf::from(tmpdir),
            kind: TmpRootKind::UserTmpDir,
        });
    }
    roots
}

/// Discover stale entries in `/tmp` and `$TMPDIR`.
pub fn discover(
    min_age: Duration,
    expected_uid: u32,
    config_fingerprint: &str,
    denylist: &Denylist,
    whitelist: &Whitelist,
    processes: &ProcessSnapshot,
) -> DiscoveryOutput {
    let ctx = TmpDiscoveryContext {
        roots: default_roots(),
        min_age,
        now: SystemTime::now(),
        expected_uid,
        config_fingerprint,
        denylist,
        whitelist,
        processes,
        timeout: DEFAULT_TMP_TIMEOUT,
    };
    discover_with(&ctx)
}

/// Discover stale temp entries using caller-supplied roots and clock.
mod discover;
mod readonly;

pub use discover::discover_with;
pub use readonly::scan_readonly;
