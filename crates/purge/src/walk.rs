//! Deterministic, depth-bounded, no-follow discovery walk for project purge.

use crate::args::expand_home;
use crate::guards::{
    audit_candidate_subtree, check_age_ns, read_dir_entries_fd, AuditOptions, AuditViolation,
    ProcessProbe, ProcessVerdict,
};
use crate::proof::prove_target;
use crate::registry::{self, PurgeTargetEntry, TargetStatus};
use clean::apps::launchd::{LaunchAgentSnapshot, LaunchdVerdict};
use clean::config::{Config, DEFAULT_PROJECT_ROOTS};
use clean::plan::{
    Action, ActionId, ActionKind, Exclusion, ExclusionReason, Guard, Proof, Scope, Sink,
    TargetKind, TargetRef, Warning,
};
use clean::safety::deny::{DenyContext, Denylist, DENYLIST_VERSION};
use clean::safety::git::{check_candidate_git, GitRunner, GitVerdict};
use clean::safety::path::{
    current_uid, fstat_fd, fstatat_nofollow, open_root_no_follow, volume_case_sensitive,
};
use clean::safety::whitelist::Whitelist;
use std::collections::BTreeSet;
use std::ffi::{CStr, OsStr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// Default per-action deletion timeout for a single purge artifact (5 minutes).
pub const DEFAULT_PURGE_ACTION_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Default per-candidate inspection timeout (30 seconds).
pub const DEFAULT_AUDIT_TIMEOUT: Duration = Duration::from_secs(30);

/// VCS metadata directories always skipped during project discovery.
const SKIP_VCS_DIRS: &[&str] = &[".git", ".hg", ".svn"];

mod candidates;
mod discover;
mod revalidate;
mod roots;

pub use discover::{
    discover_purge_candidates, discover_purge_candidates_with_progress, DiscoveryContext,
    DiscoveryResult,
};
pub(super) use revalidate::revalidate_candidate;
pub use roots::{resolve_effective_roots, EffectiveRoot, ResolvedRoots, RootSource};
