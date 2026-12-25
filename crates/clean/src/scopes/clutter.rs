//! Native `clutter` scope discovery (plan section 9.6).
//!
//! Scans `[projects].roots` from coffee's own config (or compiled defaults under
//! `$HOME`; never reads `~/.config/mole/*`). Every effective root is validated
//! with `Denylist::validate_project_scan_root` before scanning. Cloud-synced
//! roots are skipped with an exclusion and warning because `clean` has no
//! `--allow-cloud` option.
//!
//! Removes only named loose regular files and `result`/`result-*` symlinks
//! pointing into `/nix/store/`. Never removes directories.

use crate::accounting::InodeLedger;
use crate::config::ResolvedProjectRoot;
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, Guard, Proof, Scope, Sink, TargetKind,
    TargetRef, Warning,
};
use crate::safety::deny::{DenyContext, Denylist, DENYLIST_VERSION};
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_root_no_follow, readlinkat_os, volume_case_sensitive,
    PathErrorKind,
};
use crate::safety::process::ProcessSnapshot;
use crate::safety::whitelist::Whitelist;
use crate::scopes::{exclude, is_dataless, read_dir_names_fd, DiscoveryOutput};
use std::collections::BTreeSet;
use std::ffi::{CStr, OsStr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Maximum directory depth relative to each project root (plan section 9.6).
pub const MAX_CLUTTER_DEPTH: usize = 64;

/// Default per-action timeout for clutter file/symlink removals.
pub const DEFAULT_CLUTTER_TIMEOUT: Duration = Duration::from_secs(15);

/// Directories skipped immediately without descending into their subtrees (plan section 9.6).
pub fn is_skippable_dir(name: &str) -> bool {
    name.starts_with("cmake-build-")
        || matches!(
            name,
            ".git"
                | ".hg"
                | ".svn"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | "out"
                | "venv"
                | ".venv"
                | ".next"
                | ".nuxt"
                | ".output"
                | ".turbo"
                | ".cargo"
                | ".cache"
                | ".gradle"
                | "DerivedData"
                | "Pods"
                | ".cxx"
                | ".expo"
                | ".build"
                | "_build"
                | ".zig-cache"
                | "zig-out"
        )
}

/// Whether `name` represents a disposable loose clutter regular file.
pub fn is_clutter_file(name: &str) -> bool {
    if name == ".DS_Store" {
        return true;
    }
    let path = Path::new(name);
    if path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("tsbuildinfo")
            || ext.eq_ignore_ascii_case("pyc")
            || ext.eq_ignore_ascii_case("pyo")
    }) {
        return true;
    }
    let is_known_log = name.starts_with("npm-debug.log")
        || name.starts_with("yarn-error.log")
        || name.starts_with("yarn-debug.log")
        || name.starts_with("pnpm-debug.log")
        || name.starts_with("vite.log");
    is_known_log
        && (path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
            || name.contains(".log."))
}

/// Whether `name` is a candidate Nix build result symlink name (`result` or `result-*`).
pub fn is_result_symlink_name(name: &str) -> bool {
    name == "result" || name.starts_with("result-")
}

/// Whether a symlink target points strictly into `/nix/store/` without traversal segments.
pub fn points_into_nix_store(target: &Path) -> bool {
    if !target.is_absolute()
        || target
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    target.to_string_lossy().starts_with("/nix/store/")
}

/// Inputs for `clutter` discovery (injectable for isolated tests).
pub struct ClutterDiscoveryContext<'a> {
    pub roots: &'a [ResolvedProjectRoot],
    pub max_depth: usize,
    pub expected_uid: u32,
    pub config_fingerprint: &'a str,
    pub denylist: &'a Denylist,
    pub whitelist: &'a Whitelist,
    pub processes: &'a ProcessSnapshot,
    pub timeout: Duration,
}

/// Discover loose project clutter files and Nix `result`/`result-*` symlinks.
pub fn discover(
    roots: &[ResolvedProjectRoot],
    expected_uid: u32,
    config_fingerprint: &str,
    denylist: &Denylist,
    whitelist: &Whitelist,
    processes: &ProcessSnapshot,
) -> DiscoveryOutput {
    let ctx = ClutterDiscoveryContext {
        roots,
        max_depth: MAX_CLUTTER_DEPTH,
        expected_uid,
        config_fingerprint,
        denylist,
        whitelist,
        processes,
        timeout: DEFAULT_CLUTTER_TIMEOUT,
    };
    discover_with(&ctx)
}

/// Discover loose clutter using explicit roots and depth.
pub fn discover_with(ctx: &ClutterDiscoveryContext<'_>) -> DiscoveryOutput {
    let mut out = DiscoveryOutput::default();
    let mut ledger = InodeLedger::new();
    let mut seen_entries: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut seen_roots: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut next_idx = 1usize;

    for root_spec in ctx.roots {
        // Missing configured/default roots are skipped cleanly.
        let meta = match std::fs::symlink_metadata(&root_spec.path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Clutter,
                    root_spec.path.clone(),
                    ExclusionReason::UnknownProbe,
                    format!("failed to inspect project root: {err}"),
                );
                continue;
            }
        };

        // Security review: validate every effective root (even hand-edited config entries).
        let validated_root = match ctx.denylist.validate_project_scan_root(&root_spec.path) {
            Ok(p) => p,
            Err(msg) => {
                out.warnings.push(Warning {
                    scope: Some(Scope::Clutter),
                    code: "invalid-project-root".into(),
                    message: msg.clone(),
                });
                exclude(
                    &mut out,
                    Scope::Clutter,
                    root_spec.path.clone(),
                    ExclusionReason::SystemPath,
                    msg,
                );
                continue;
            }
        };

        // Security review: `clean` has no `--allow-cloud`, so skip cloud-marked roots.
        if root_spec.is_cloud || ctx.denylist.is_cloud_path(&validated_root) {
            let msg = format!(
                "coffee: skipping cloud-synced project root `{}` (clean does not allow cloud roots)",
                validated_root.display()
            );
            out.warnings.push(Warning {
                scope: Some(Scope::Clutter),
                code: "cloud-project-root-skipped".into(),
                message: msg.clone(),
            });
            exclude(
                &mut out,
                Scope::Clutter,
                validated_root,
                ExclusionReason::Cloud,
                msg,
            );
            continue;
        }

        if meta.file_type().is_symlink() || !meta.is_dir() {
            exclude(
                &mut out,
                Scope::Clutter,
                validated_root,
                ExclusionReason::ProtectedPath,
                "project root is a symlink or not a directory",
            );
            continue;
        }

        let root_fd = match open_root_no_follow(&validated_root) {
            Ok(fd) => fd,
            Err(err) => {
                if err.kind == PathErrorKind::SymlinkEncountered {
                    exclude(
                        &mut out,
                        Scope::Clutter,
                        validated_root,
                        ExclusionReason::ProtectedPath,
                        err.message,
                    );
                } else {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Clutter,
                        validated_root,
                        ExclusionReason::UnknownProbe,
                        err.message,
                    );
                }
                continue;
            }
        };

        let root_stat = match fstat_fd(root_fd.as_fd(), &validated_root) {
            Ok(s) => s,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Clutter,
                    validated_root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        if !seen_roots.insert((root_stat.identity.dev, root_stat.identity.ino)) {
            continue;
        }

        let case_sensitive = volume_case_sensitive(root_fd.as_fd());
        let mut state = WalkState {
            ctx,
            root_path: &validated_root,
            root_stat: &root_stat,
            case_sensitive,
            ledger: &mut ledger,
            seen_entries: &mut seen_entries,
            next_idx: &mut next_idx,
            out: &mut out,
        };
        walk_dir(root_fd.as_fd(), Path::new(""), 0, &mut state);
    }

    out
}

mod walk;

use walk::{walk_dir, WalkState};
