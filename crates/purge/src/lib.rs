//! Native project-artifact purge library (milestone M4, plan sections 7.3 & 9.2).
//!
//! Provides:
//! - Compiled target registry ([`registry`]): 34 enabled names + 8 deferred names
//! - Clap argument types and `coffee purge roots` helpers ([`args`])
//! - Deterministic no-follow discovery walk ([`walk`])
//! - Per-target manifest and `node_modules` workspace proofs ([`proof`])
//! - Process, key-material, cloud/dataless, and subtree guards ([`guards`])
//! - Read-only Git probes with process-group timeouts ([`git`])
//! - macOS LaunchAgent plist snapshot and reference guard ([`launchd`])
//! - Sealed plan builder and fd-relative direct-delete executor ([`execute`])
//!
//! This module never invokes `mo`, `nh`, `nix-collect-garbage`, `brew cleanup`,
//! `nb cleanup`, `pnpm store prune`, or `std::fs::remove_dir_all`.

pub mod args;
pub mod execute;
pub mod guards;
pub mod proof;
pub mod registry;
pub mod run;
pub mod walk;

pub use clean::apps::launchd;
pub use clean::safety::git;

#[cfg(test)]
mod tests;

pub use args::{
    format_roots_list, roots_add, roots_list, roots_remove, run_roots_command, ListedRoot,
    PurgeArgs, PurgeCommand, PurgeRootsArgs, PurgeRootsCommand, ValidatedPurgeArgs,
};
pub use clean::apps::launchd::{LaunchAgentSnapshot, LaunchdVerdict, PlistFingerprint};
pub use clean::safety::git::{
    check_candidate_git, fixed_git_prefix, reduced_git_env, GitOutput, GitRunner, GitVerdict,
    SystemGitRunner, DEFAULT_GIT_TIMEOUT,
};
pub use execute::{
    build_purge_plan, execute_purge_plan, has_partial_or_failed, DeleteError, DeleteSink,
    DirectDeleteSink, RevalidateFn,
};
pub use guards::{
    audit_candidate_subtree, check_age_ns, is_authored_root_manifest, is_dataless_flag,
    is_key_material_name, is_macos_sf_dataless, is_node_modules_cache_exempt_dir,
    system_time_to_ns, AuditOptions, AuditViolation, NoProcessProbe, ProcessProbe, ProcessVerdict,
    SubtreeAudit, MACOS_SF_DATALESS, NODE_MODULES_CACHE_EXEMPT_DIRS,
    NODE_MODULES_CACHE_EXEMPT_FILE,
};
pub use proof::{prove_target, ManifestProof, ProofFailure};
pub use registry::{
    deferred_targets, enabled_targets, format_targets_table, list_targets_info, lookup_target,
    resolve_target_filter, ProofKind, PurgeTargetEntry, TargetInfo, TargetStatus,
    DEFERRED_TARGET_COUNT, ENABLED_TARGET_COUNT, PURGE_TARGETS, TOTAL_TARGET_COUNT,
};
pub use run::{run_purge, LivePurgeProbe};
pub use walk::{
    discover_purge_candidates, resolve_effective_roots, DiscoveryContext, DiscoveryResult,
    EffectiveRoot, ResolvedRoots, RootSource, DEFAULT_AUDIT_TIMEOUT, DEFAULT_PURGE_ACTION_TIMEOUT,
};
