//! Native cleanup scope discovery and execution modules.

pub mod caches;
pub mod clutter;
#[cfg(target_os = "macos")]
pub mod system;
pub mod tmp;
pub(crate) mod tools;

use crate::plan::{Action, Exclusion, ExclusionReason, FileIdentity, Scope, Warning};
use crate::safety::path::EntryStat;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Results gathered by a single scope's discovery pass.
#[derive(Debug, Default)]
pub struct DiscoveryOutput {
    pub actions: Vec<Action>,
    pub exclusions: Vec<Exclusion>,
    pub warnings: Vec<Warning>,
    /// Planned allowed-root identities keyed by action id (before `Plan::seal` remaps ids).
    pub expected_roots: BTreeMap<String, FileIdentity>,
    /// Optional owner executable basenames that must be rechecked at execution time.
    pub blocking_exe_names: BTreeMap<String, Vec<&'static str>>,
    /// True when a selected root or inventory could not be fully read (causes exit code 1).
    pub incomplete: bool,
}

impl DiscoveryOutput {
    pub fn extend(&mut self, other: Self) {
        self.actions.extend(other.actions);
        self.exclusions.extend(other.exclusions);
        self.warnings.extend(other.warnings);
        self.expected_roots.extend(other.expected_roots);
        self.blocking_exe_names.extend(other.blocking_exe_names);
        self.incomplete |= other.incomplete;
    }
}

/// Whether `stat` carries the macOS/BSD `SF_DATALESS` cloud-evicted flag.
pub fn is_dataless(stat: &EntryStat) -> bool {
    stat.is_dataless()
}

pub(crate) fn permission_denied_warning(subject: &str, verb: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("Skipped {subject} (macOS denied access; grant Full Disk Access to {verb}).")
    } else {
        format!("Skipped {subject} (permission denied; check permissions to {verb}).")
    }
}

pub(crate) fn permission_denied_exclusion(verb: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("macOS denied access (grant Full Disk Access to {verb})")
    } else {
        format!("permission denied (check permissions to {verb})")
    }
}

pub(crate) fn permission_denied_error(subject: &str, verb: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("coffee: macOS denied access to {subject}; grant Full Disk Access to {verb}")
    } else {
        format!("coffee: permission denied accessing {subject}; check permissions to {verb}")
    }
}

pub use clean_core::fs_util::{read_file_bounded, read_file_bounded_nofollow, read_string_bounded};

/// A generated name alone is never authority to discard a checkout or credentials.
#[doc(hidden)]
pub fn sensitive_entry_name(name: &std::ffi::OsStr) -> Option<ExclusionReason> {
    if [".git", ".hg", ".svn"]
        .iter()
        .any(|v| name.eq_ignore_ascii_case(v))
    {
        Some(ExclusionReason::NestedRepo)
    } else if crate::safety::is_key_material_name(name) {
        Some(ExclusionReason::KeyMaterial)
    } else {
        None
    }
}

/// A generated name alone is never authority to discard a checkout or credentials.
#[doc(hidden)]
pub fn sensitive_entry(path: &Path) -> Option<ExclusionReason> {
    sensitive_entry_name(path.file_name()?)
}

/// Avoid spawning Git outside a working tree. A marker with an unreadable
/// index or a failed repository probe must never be treated as an untracked file.
#[doc(hidden)]
pub fn git_protection(path: &Path) -> Option<(ExclusionReason, String)> {
    use crate::safety::git::{
        check_candidate_git, GitVerdict, SystemGitRunner, DEFAULT_GIT_TIMEOUT,
    };
    for parent in path.ancestors().skip(1) {
        match parent.join(".git").symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Some((ExclusionReason::UnknownProbe, e.to_string())),
            Ok(_) => {}
        }
        return match check_candidate_git(
            &SystemGitRunner::default(),
            path,
            DEFAULT_GIT_TIMEOUT,
            None,
        ) {
            GitVerdict::Clean { .. } => None,
            GitVerdict::Tracked { .. } => {
                Some((ExclusionReason::Tracked, "contains tracked content".into()))
            }
            GitVerdict::OutsideRepo => Some((
                ExclusionReason::UnknownProbe,
                "cannot verify working tree".into(),
            )),
            GitVerdict::Unknown { reason } => Some((ExclusionReason::UnknownProbe, reason)),
        };
    }
    None
}

mod subtree;

pub use subtree::{
    check_target_subtree, check_target_subtree_at, read_dir_names_fd, SubtreeCheck, SubtreeReject,
};

/// Helper to push a standardized exclusion record.
pub fn exclude(
    out: &mut DiscoveryOutput,
    scope: Scope,
    path: PathBuf,
    reason: ExclusionReason,
    detail: impl Into<String>,
) {
    out.exclusions.push(Exclusion {
        scope,
        path,
        reason,
        detail: Some(detail.into()),
    });
}

pub mod external;
pub mod media;
pub use clean_nix::scope as nix;
pub mod orphans;
pub mod trash;

#[cfg(test)]
mod scope_tests {
    use crate::config;
    use crate::engine::PlanBuildInput;
    use crate::plan::Scope;
    use crate::safety::deny::Denylist;
    use crate::safety::path::{current_uid, test_helpers::TestDir};
    use std::time::{Duration, SystemTime};

    pub(super) fn with_home(scope: Scope, test: impl FnOnce(PlanBuildInput<'_>)) {
        let home = TestDir::new("isolated-scope");
        let config = config::load_optional(&home.path().join("config.toml"), home.path()).unwrap();
        test(PlanBuildInput {
            home: home.path(),
            scopes: &[scope],
            dry_run: false,
            permanent: false,
            tmp_min_age: Duration::from_secs(86400),
            expected_uid: current_uid(),
            config: &config,
            denylist: &Denylist::for_home(home.path()),
            cache_registry: None,
            tmp_roots: None,
            project_roots: None,
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        });
    }
}
