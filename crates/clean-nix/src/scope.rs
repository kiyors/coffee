//! Native Nix generation, GC-root, store GC, and store optimisation cleanup scope.
//!
//! Safety guarantees:
//! - Never invokes `nh`, `mo`, `nix-collect-garbage -d`, or direct store deletion.
//! - Never accepts or exposes `--delete-current`; the selected generation is always kept.
//! - Retention is the union of selected generation, newest `--keep` (>= 1), and
//!   generations newer than `--keep-since` (`0h` allowed).
//! - GC-root walks are fd-relative and no-follow, staying within one filesystem
//!   unless `cross_filesystems` is set.
//! - Dead GC roots are unlink candidates; live roots are kept unless `--direnv` is
//!   enabled, in which case live direnv roots follow the age policy and `--keep-one`.
//! - Unlinks recheck root identity, profile identity, selected generation, link
//!   identity, link target, ownership, whitelist, and denylist immediately before
//!   calling `unlink_symlink_beneath`.

pub use crate::nix::runner::{
    CommandOutput, CommandSpec, OwnerCommandRunner, SystemCommandRunner, DEFAULT_MAX_OUTPUT_BYTES,
    DEFAULT_OWNER_TIMEOUT, FIXED_PATH,
};
pub use crate::nix::{
    assert_no_forbidden_nix_command, direnv_project_key, parse_generation_link,
    parse_selected_generation, validate_max_size,
};

use crate::accounting::SizeEstimate;
use crate::nix::runner::{parse_nix_store_gc_output, reduced_nix_env};
use crate::nix::{
    inspect_gcroot_target, observed_age_secs, open_child_dir_no_follow, read_dir_entries_fd,
    resolve_symlink_target, TargetLiveness,
};
use crate::plan::{
    Action, ActionId, ActionKind, CommandKind, DryRunMode, Exclusion, ExclusionReason,
    FileIdentity, Guard, Outcome, OutputParser, Plan, PlanError, PolicySnapshot, Proof, Scope,
    Sink, TargetKind, TargetRef, Warning,
};
use crate::safety::deny::{Denylist, DENYLIST_VERSION};
use crate::safety::path::{
    self, fstat_fd, fstatat_nofollow, open_root_no_follow, readlinkat_os, unlink_symlink_beneath,
    volume_case_sensitive, EntryStat, PathErrorKind,
};
use crate::safety::whitelist::Whitelist;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CString, OsStr};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

/// Default number of newest generations retained per profile.
pub const DEFAULT_KEEP_GENERATIONS: u32 = 5;

/// Default age window string for retaining recent generations and direnv roots.
pub const DEFAULT_KEEP_SINCE: &str = "14d";

/// Default age window in seconds (14 days).
pub const DEFAULT_KEEP_SINCE_SECS: u64 = 14 * 86_400;

/// Fixed system profile directory enumerated by `--system` and the privileged helper.
pub const SYSTEM_PROFILES_DIR: &str = "/nix/var/nix/profiles";

/// Fixed per-user profile base directory enumerated by `--all-users` and the helper.
pub const PER_USER_PROFILES_DIR: &str = "/nix/var/nix/profiles/per-user";

/// Fixed system GC-roots directory enumerated by `--system` and the privileged helper.
pub const SYSTEM_GCROOTS_DIR: &str = "/nix/var/nix/gcroots";

/// Default Nix store path used as the declared root of store owner commands.
pub const NIX_STORE_DIR: &str = "/nix/store";

/// Default timeout for a single symlink unlink action.
pub const DEFAULT_UNLINK_TIMEOUT: Duration = Duration::from_secs(30);

/// Return the standard error rejecting `--delete-current`.
pub fn reject_delete_current() -> String {
    "coffee: --delete-current is not supported because removing the selected generation can leave the active profile dangling; switch the profile to a retained generation first".into()
}

/// Retention and action policy for the `nix` scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NixPolicy {
    pub keep: u32,
    pub keep_since_secs: u64,
    pub gc: bool,
    pub gcroots: bool,
    pub direnv: bool,
    #[serde(default)]
    pub build_results: bool,
    pub keep_one: bool,
    pub cross_filesystems: bool,
    pub optimise: bool,
    pub max_gc_bytes: Option<String>,
}

impl Default for NixPolicy {
    fn default() -> Self {
        Self {
            keep: DEFAULT_KEEP_GENERATIONS,
            keep_since_secs: DEFAULT_KEEP_SINCE_SECS,
            gc: true,
            gcroots: true,
            direnv: false,
            build_results: false,
            keep_one: false,
            cross_filesystems: false,
            optimise: false,
            max_gc_bytes: None,
        }
    }
}

impl NixPolicy {
    /// Validate policy invariants before planning or helper execution.
    pub fn validate(&self) -> Result<(), String> {
        if self.keep < 1 {
            return Err(
                "coffee: --keep must be at least 1; the selected generation is always preserved"
                    .into(),
            );
        }
        if self.keep_one && !self.direnv {
            return Err(
                "coffee: --keep-one requires --direnv; pass --direnv or remove --keep-one".into(),
            );
        }
        if self.max_gc_bytes.is_some() && !self.gc {
            return Err(
                "coffee: --max cannot be combined with --no-gc; remove --max or enable GC".into(),
            );
        }
        if let Some(ref max) = self.max_gc_bytes {
            let _ = validate_max_size(max)?;
        }
        Ok(())
    }
}

/// Profile and root selection mode for `coffee clean nix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NixTarget {
    /// Current user's default profile/gcroot discovery plus optional additive privileged roots.
    Default { system: bool, all_users: bool },
    /// One explicit user-owned profile symlink. Skips GC-root discovery and conflicts
    /// with `--system` and `--all-users`.
    Profile(PathBuf),
}

impl NixTarget {
    /// Construct and validate a target selection from CLI flags.
    pub fn from_flags(
        profile: Option<PathBuf>,
        system: bool,
        all_users: bool,
    ) -> Result<Self, String> {
        if let Some(path) = profile {
            if system || all_users {
                return Err(
                    "coffee: --profile cannot be combined with --system or --all-users; choose either a single profile or system/all-users discovery"
                        .into(),
                );
            }
            if path.as_os_str().is_empty() {
                return Err(
                    "coffee: --profile path cannot be empty; pass an explicit profile symlink path"
                        .into(),
                );
            }
            Ok(Self::Profile(path))
        } else {
            Ok(Self::Default { system, all_users })
        }
    }

    pub fn needs_helper(&self) -> bool {
        matches!(
            self,
            Self::Default { system: true, .. }
                | Self::Default {
                    all_users: true,
                    ..
                }
        )
    }
}

/// Root directories scanned by Nix discovery (injectable for temp-dir tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NixRoots {
    /// `$XDG_STATE_HOME/nix/profiles` or `~/.local/state/nix/profiles`.
    pub user_xdg_profiles: Option<PathBuf>,
    /// `/nix/var/nix/profiles/per-user/$USER`.
    pub user_per_user_profiles: Option<PathBuf>,
    /// User-readable GC-root directories to scan for user-owned links only.
    pub user_gcroots: Vec<PathBuf>,
    /// Fixed store path declared on `nix store gc` / `nix-store --optimise`.
    pub store_root: PathBuf,
}

impl NixRoots {
    /// Build default user-scope roots without scanning root-owned or other users' dirs.
    pub fn for_user(home: &Path, xdg_state_home: Option<&Path>, user: Option<&str>) -> Self {
        let user_xdg_profiles = xdg_state_home
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.join("nix").join("profiles"))
            .or_else(|| Some(home.join(".local/state/nix/profiles")));

        let user_per_user_profiles = user
            .filter(|u| !u.is_empty() && !u.contains('/') && *u != "." && *u != "..")
            .map(|u| PathBuf::from(PER_USER_PROFILES_DIR).join(u));

        let mut user_gcroots = Vec::new();
        if let Some(u) =
            user.filter(|u| !u.is_empty() && !u.contains('/') && *u != "." && *u != "..")
        {
            user_gcroots.push(PathBuf::from(SYSTEM_GCROOTS_DIR).join("per-user").join(u));
        }
        // `auto` may contain user-owned indirect GC roots (for example project `result` or
        // `.direnv` symlinks). Discovery filters strictly by `stat.uid == current_uid` so
        // root-owned and other users' links are never targeted.
        user_gcroots.push(PathBuf::from(SYSTEM_GCROOTS_DIR).join("auto"));

        Self {
            user_xdg_profiles,
            user_per_user_profiles,
            user_gcroots,
            store_root: PathBuf::from(NIX_STORE_DIR),
        }
    }
}

/// Classification of a discovered Nix symlink candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NixLinkKind {
    Generation,
    GcRoot,
}

/// Sealed identity record for one candidate Nix symlink (also used by the helper protocol).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NixLinkIdentity {
    pub root: PathBuf,
    pub relative: PathBuf,
    pub kind: NixLinkKind,
    pub owner_uid: u32,
    pub identity: FileIdentity,
    pub link_target: PathBuf,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub profile_identity: Option<FileIdentity>,
    #[serde(default)]
    pub generation: Option<u64>,
    #[serde(default)]
    pub selected_generation: Option<u64>,
    #[serde(default)]
    pub dangling: Option<bool>,
}

impl NixLinkIdentity {
    /// Deterministic sort key matching plan ordering.
    pub fn sort_key(&self) -> (&Path, &Path, NixLinkKind) {
        (self.root.as_path(), self.relative.as_path(), self.kind)
    }

    /// Strict field-by-field comparison used by the privileged helper before execution.
    pub fn matches_sealed(&self, observed: &Self) -> bool {
        self.root == observed.root
            && self.relative == observed.relative
            && self.kind == observed.kind
            && self.owner_uid == observed.owner_uid
            && self.identity.matches_exact(&observed.identity)
            && self.link_target == observed.link_target
            && self.profile_name == observed.profile_name
            && match (&self.profile_identity, &observed.profile_identity) {
                (Some(a), Some(b)) => a.matches_exact(b),
                (None, None) => true,
                _ => false,
            }
            && self.generation == observed.generation
            && self.selected_generation == observed.selected_generation
            && self.dangling == observed.dangling
    }
}

/// Inputs for native Nix discovery and plan construction.
pub struct NixDiscoveryContext<'a> {
    pub target: NixTarget,
    pub policy: NixPolicy,
    pub roots: NixRoots,
    pub current_uid: u32,
    pub current_user: Option<String>,
    pub config_fingerprint: String,
    pub whitelist: &'a Whitelist,
    pub denylist: &'a Denylist,
    pub now: SystemTime,
    pub nix_program: PathBuf,
    pub nix_store_program: PathBuf,
    pub owner_timeout: Duration,
}

impl<'a> NixDiscoveryContext<'a> {
    /// Build a context using standard `nix` and `nix-store` program names.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target: NixTarget,
        policy: NixPolicy,
        roots: NixRoots,
        current_uid: u32,
        current_user: Option<String>,
        config_fingerprint: String,
        whitelist: &'a Whitelist,
        denylist: &'a Denylist,
    ) -> Self {
        Self {
            target,
            policy,
            roots,
            current_uid,
            current_user,
            config_fingerprint,
            whitelist,
            denylist,
            now: SystemTime::now(),
            nix_program: PathBuf::from("nix"),
            nix_store_program: PathBuf::from("nix-store"),
            owner_timeout: DEFAULT_OWNER_TIMEOUT,
        }
    }
}

/// Output of Nix discovery before or alongside sealing into a [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NixDiscoveryResult {
    pub actions: Vec<Action>,
    pub exclusions: Vec<Exclusion>,
    pub warnings: Vec<Warning>,
    pub identities: Vec<NixLinkIdentity>,
    /// True if a selected root could not be read cleanly.
    pub incomplete: bool,
}

/// Internal candidate discovered from a profile or GC-root walk.
pub(crate) struct DiscoveredLink {
    pub identity: NixLinkIdentity,
    pub action: Action,
}

/// Internal accumulator used by both user-scope discovery and the privileged helper.
pub(crate) struct DiscoveryAccumulator<'a> {
    pub policy: &'a NixPolicy,
    pub config_fingerprint: &'a str,
    pub whitelist: &'a Whitelist,
    pub denylist: &'a Denylist,
    pub now: SystemTime,
    pub links: Vec<DiscoveredLink>,
    pub exclusions: Vec<Exclusion>,
    pub warnings: Vec<Warning>,
    pub incomplete: bool,
    next_id: u64,
}

impl<'a> DiscoveryAccumulator<'a> {
    pub fn new(
        policy: &'a NixPolicy,
        config_fingerprint: &'a str,
        whitelist: &'a Whitelist,
        denylist: &'a Denylist,
        now: SystemTime,
    ) -> Self {
        Self {
            policy,
            config_fingerprint,
            whitelist,
            denylist,
            now,
            links: Vec::new(),
            exclusions: Vec::new(),
            warnings: Vec::new(),
            incomplete: false,
            next_id: 1,
        }
    }

    fn alloc_id(&mut self, prefix: &str) -> ActionId {
        let id = ActionId(format!("{prefix}-{}", self.next_id));
        self.next_id += 1;
        id
    }

    fn exclude(&mut self, path: PathBuf, reason: ExclusionReason, detail: Option<String>) {
        self.exclusions.push(Exclusion {
            scope: Scope::Nix,
            path,
            reason,
            detail,
        });
    }

    fn warn(&mut self, code: &str, message: impl Into<String>) {
        self.warnings.push(Warning {
            scope: Some(Scope::Nix),
            code: code.to_string(),
            message: message.into(),
        });
    }

    fn check_whitelist_and_deny(
        &self,
        full_path: &Path,
        case_sensitive: Option<bool>,
    ) -> Result<(), (ExclusionReason, String)> {
        if let Some(hit) = self.whitelist.check(full_path, case_sensitive) {
            return Err((ExclusionReason::Whitelisted, hit.to_string()));
        }
        if let Some(hit) = self.denylist.check_link_entry(full_path) {
            return Err((ExclusionReason::SystemPath, hit.to_string()));
        }
        Ok(())
    }
}

fn is_not_found_error(msg: &str) -> bool {
    msg.contains("No such file or directory") || msg.contains("os error 2")
}

mod actions;
mod discover;
mod execute;
mod gcroots;
mod profiles;
mod unlink;

pub use actions::{build_gc_action, build_optimise_action};
pub use discover::{build_nix_plan, discover_nix};
pub use execute::preview_gc;
pub use execute::{execute_nix_owner_command, execute_nix_plan};
pub use unlink::execute_nix_unlink;

#[cfg(test)]
mod tests;
