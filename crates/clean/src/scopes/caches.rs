//! Native `caches` scope discovery backed by the compiled exact target registry.

use crate::accounting::InodeLedger;
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, Guard, Proof, Scope, Sink, TargetKind,
    TargetRef, Warning,
};
use crate::registry::caches::{
    active_registry, is_browser_profile_dir, CacheMatchKind, CacheTargetSpec,
    BROWSER_CACHE_SUBTREES,
};
use crate::safety::deny::{DenyContext, Denylist, DENYLIST_VERSION};
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_dir_beneath_no_follow, open_root_no_follow,
    volume_case_sensitive, PathErrorKind,
};
use crate::safety::process::ProcessSnapshot;
use crate::safety::whitelist::Whitelist;
use crate::scopes::{exclude, read_dir_names_fd, DiscoveryOutput, SubtreeReject};
use std::collections::BTreeSet;
use std::ffi::{CString, OsStr};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default per-action timeout for cache removals.
pub const DEFAULT_CACHE_TIMEOUT: Duration = Duration::from_secs(60);

/// Inputs for `caches` discovery (injectable for isolated tests).
pub struct CacheDiscoveryContext<'a> {
    pub home: &'a Path,
    pub registry: &'a [&'static CacheTargetSpec],
    pub expected_uid: u32,
    pub config_fingerprint: &'a str,
    pub denylist: &'a Denylist,
    pub whitelist: &'a Whitelist,
    pub processes: &'a ProcessSnapshot,
    pub timeout: Duration,
}

/// Discover exact cache actions using the active platform registry.
pub fn discover(
    home: &Path,
    expected_uid: u32,
    config_fingerprint: &str,
    denylist: &Denylist,
    whitelist: &Whitelist,
    processes: &ProcessSnapshot,
) -> DiscoveryOutput {
    let registry = active_registry();
    let ctx = CacheDiscoveryContext {
        home,
        registry: &registry,
        expected_uid,
        config_fingerprint,
        denylist,
        whitelist,
        processes,
        timeout: DEFAULT_CACHE_TIMEOUT,
    };
    discover_with(&ctx)
}

/// Discover exact cache actions against an explicit registry and home path.
pub fn discover_with(ctx: &CacheDiscoveryContext<'_>) -> DiscoveryOutput {
    let mut out = DiscoveryOutput::default();
    let mut ledger = InodeLedger::new();
    let mut seen_nodes: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut next_idx = 1usize;

    for spec in ctx.registry {
        let raw_root = spec.allowed_root(ctx.home);
        // Missing allowed roots are normal and skipped silently.
        let root_meta = match std::fs::symlink_metadata(&raw_root) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                out.warnings.push(Warning {
                    scope: Some(Scope::Caches),
                    code: "cache-protected".into(),
                    message: format!(
                        "Skipped {} (macOS denied access; grant Full Disk Access to inspect).",
                        spec.label
                    ),
                });
                exclude(
                    &mut out,
                    Scope::Caches,
                    raw_root,
                    ExclusionReason::ProtectedPath,
                    "macOS denied access (grant Full Disk Access to inspect)",
                );
                continue;
            }
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Caches,
                    raw_root,
                    ExclusionReason::UnknownProbe,
                    format!("failed to inspect cache root: {err}"),
                );
                continue;
            }
        };

        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            exclude(
                &mut out,
                Scope::Caches,
                raw_root,
                ExclusionReason::ProtectedPath,
                "cache parent root is a symlink or not a directory",
            );
            continue;
        }

        let canonical_root = match std::fs::canonicalize(&raw_root) {
            Ok(p) => p,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Caches,
                    raw_root,
                    ExclusionReason::UnknownProbe,
                    format!("failed to resolve cache root: {err}"),
                );
                continue;
            }
        };

        // Nested registry parents must not escape through an intermediate symlink.
        if !std::fs::canonicalize(ctx.home)
            .is_ok_and(|home| home.join(spec.allowed_root_rel) == canonical_root)
        {
            exclude(
                &mut out,
                Scope::Caches,
                raw_root,
                ExclusionReason::ProtectedPath,
                "symlink in cache parent path",
            );
            continue;
        }
        let root_fd = match open_root_no_follow(&canonical_root) {
            Ok(fd) => fd,
            Err(err) => {
                if err.kind == PathErrorKind::SymlinkEncountered {
                    exclude(
                        &mut out,
                        Scope::Caches,
                        raw_root,
                        ExclusionReason::ProtectedPath,
                        err.message,
                    );
                } else if err.is_permission_denied() {
                    out.warnings.push(Warning {
                        scope: Some(Scope::Caches),
                        code: "cache-protected".into(),
                        message: format!(
                            "Skipped {} (macOS denied access; grant Full Disk Access to inspect).",
                            spec.label
                        ),
                    });
                    exclude(
                        &mut out,
                        Scope::Caches,
                        raw_root,
                        ExclusionReason::ProtectedPath,
                        "macOS denied access (grant Full Disk Access to inspect)",
                    );
                } else {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Caches,
                        raw_root,
                        ExclusionReason::UnknownProbe,
                        err.message,
                    );
                }
                continue;
            }
        };

        let root_stat = match fstat_fd(root_fd.as_fd(), &canonical_root) {
            Ok(s) => s,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Caches,
                    canonical_root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        let case_sensitive = volume_case_sensitive(root_fd.as_fd());

        let relatives = match spec.match_kind {
            CacheMatchKind::Exact => vec![PathBuf::from(spec.target_rel)],
            CacheMatchKind::NamedChildren(names) => names.iter().map(PathBuf::from).collect(),
            CacheMatchKind::DirectChildren => match read_dir_names_fd(root_fd.as_fd()) {
                Ok(names) => names
                    .into_iter()
                    .map(|n| PathBuf::from(OsStr::from_bytes(n.as_bytes())))
                    .collect(),
                Err(msg) => {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Caches,
                        canonical_root,
                        ExclusionReason::UnknownProbe,
                        msg,
                    );
                    continue;
                }
            },
            CacheMatchKind::BrowserCacheSubtrees => {
                match discover_browser_subtrees(root_fd.as_fd(), &canonical_root, &mut out) {
                    Some(rels) => rels,
                    None => continue,
                }
            }
            CacheMatchKind::PartitionCacheSubtrees { prefix, leaves } => {
                match discover_partition_subtrees(
                    root_fd.as_fd(),
                    &canonical_root,
                    prefix,
                    leaves,
                    &mut out,
                ) {
                    Some(rels) => rels,
                    None => continue,
                }
            }
        };

        for rel in relatives {
            inspect_candidate(
                ctx,
                spec,
                &canonical_root,
                root_fd.as_fd(),
                &root_stat,
                case_sensitive,
                &rel,
                &mut ledger,
                &mut seen_nodes,
                &mut next_idx,
                &mut out,
            );
        }
    }

    out
}

mod inspect;

use inspect::{discover_browser_subtrees, discover_partition_subtrees, inspect_candidate};
