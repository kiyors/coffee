//! Explicit, confirmation-gated cleanup for WhatsApp media and user-designated
//! Downloads cleanup folders (`~/Downloads/WhatsApp`, `~/Downloads/WhatsApp/Delete`,
//! `~/Downloads/Delete`).
//!
//! Only direct children inside these fixed roots are ever targeted; the roots
//! themselves are preserved. Requires typed `yes` confirmation on a TTY whenever
//! any eligible entry is present (or `--yes` non-interactively).

use super::{exclude, read_dir_names_fd, DiscoveryOutput, SubtreeReject};
use crate::accounting::InodeLedger;
use crate::engine::PlanBuildInput;
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, Guard, Proof, Scope, Sink, TargetKind,
    TargetRef, Warning,
};
use crate::safety::deny::{DenyContext, Denylist, DENYLIST_VERSION};
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_root_no_follow, volume_case_sensitive, PathErrorKind,
};
use crate::safety::process::ProcessSnapshot;
use crate::safety::whitelist::Whitelist;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_MEDIA_TIMEOUT: Duration = Duration::from_secs(120);
const WHATSAPP_EXES: &[&str] = &["WhatsApp", "WhatsApp Helper"];

struct MediaRootSpec {
    id: &'static str,
    label: &'static str,
    rel: &'static str,
    macos_only: bool,
    blocking_exe_names: &'static [&'static str],
}

const MEDIA_ROOTS: &[MediaRootSpec] = &[
    MediaRootSpec {
        id: "whatsapp-media",
        label: "WhatsApp media",
        rel: "Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media",
        macos_only: true,
        blocking_exe_names: WHATSAPP_EXES,
    },
    MediaRootSpec {
        id: "downloads-whatsapp",
        label: "Downloads/WhatsApp",
        rel: "Downloads/WhatsApp",
        macos_only: false,
        blocking_exe_names: &[],
    },
    MediaRootSpec {
        id: "downloads-whatsapp-delete",
        label: "Downloads/WhatsApp/Delete",
        rel: "Downloads/WhatsApp/Delete",
        macos_only: false,
        blocking_exe_names: &[],
    },
    MediaRootSpec {
        id: "downloads-delete",
        label: "Downloads/Delete",
        rel: "Downloads/Delete",
        macos_only: false,
        blocking_exe_names: &[],
    },
];

fn active_roots() -> Vec<&'static MediaRootSpec> {
    MEDIA_ROOTS
        .iter()
        .filter(|spec| !spec.macos_only || cfg!(target_os = "macos"))
        .collect()
}

/// Fast preflight returning `true` when at least one readable media root has entries.
/// Returns `false` when all roots are missing, empty, or denied by macOS TCC.
pub(crate) fn has_entries(home: &Path, uid: u32) -> bool {
    for spec in active_roots() {
        let root = home.join(spec.rel);
        let Ok(fd) = open_root_no_follow(&root) else {
            continue;
        };
        let Ok(stat) = fstat_fd(fd.as_fd(), &root) else {
            continue;
        };
        if stat.uid != uid {
            continue;
        }
        if let Ok(names) = read_dir_names_fd(fd.as_fd()) {
            let has_removable = names.iter().any(|n| {
                !(spec.id == "downloads-whatsapp"
                    && n.to_str().is_ok_and(|s| s.eq_ignore_ascii_case("Delete")))
            });
            if has_removable {
                return true;
            }
        }
    }
    false
}

/// Discover removable direct children inside fixed media cleanup roots.
pub fn discover(
    input: &PlanBuildInput<'_>,
    processes: &ProcessSnapshot,
) -> Result<DiscoveryOutput, String> {
    discover_with(
        input.home,
        input.expected_uid,
        &input.config.fingerprint,
        input.denylist,
        &input.config.whitelist,
        processes,
        input.scopes.len() == 1,
    )
}

fn discover_with(
    home: &Path,
    expected_uid: u32,
    config_fingerprint: &str,
    denylist: &Denylist,
    whitelist: &Whitelist,
    processes: &ProcessSnapshot,
    explicit_only: bool,
) -> Result<DiscoveryOutput, String> {
    let mut out = DiscoveryOutput::default();
    let mut ledger = InodeLedger::new();
    let mut seen_nodes: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut protected_count = 0usize;
    let mut protected_msg = None::<String>;
    let mut next_idx = 1usize;

    for spec in active_roots() {
        let raw_root = home.join(spec.rel);
        let meta = match std::fs::symlink_metadata(&raw_root) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                protected_count += 1;
                let msg = format!(
                    "Skipped {} (macOS denied access; grant Full Disk Access to clean it).",
                    spec.label
                );
                protected_msg.get_or_insert_with(|| msg.clone());
                out.warnings.push(Warning {
                    scope: Some(Scope::Media),
                    code: "media-protected".into(),
                    message: msg,
                });
                exclude(
                    &mut out,
                    Scope::Media,
                    raw_root,
                    ExclusionReason::ProtectedPath,
                    "macOS denied access (grant Full Disk Access)",
                );
                continue;
            }
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Media,
                    raw_root,
                    ExclusionReason::UnknownProbe,
                    format!("failed to inspect media root: {err}"),
                );
                continue;
            }
        };

        if meta.file_type().is_symlink() || !meta.is_dir() {
            exclude(
                &mut out,
                Scope::Media,
                raw_root,
                ExclusionReason::ProtectedPath,
                "media root is a symlink or not a directory",
            );
            continue;
        }

        let canonical_root = match std::fs::canonicalize(&raw_root) {
            Ok(p) => p,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Media,
                    raw_root,
                    ExclusionReason::UnknownProbe,
                    format!("failed to resolve media root: {err}"),
                );
                continue;
            }
        };

        if !std::fs::canonicalize(home).is_ok_and(|h| h.join(spec.rel) == canonical_root) {
            exclude(
                &mut out,
                Scope::Media,
                raw_root,
                ExclusionReason::ProtectedPath,
                "symlink in media parent path",
            );
            continue;
        }

        let root_fd = match open_root_no_follow(&canonical_root) {
            Ok(fd) => fd,
            Err(err) if err.is_permission_denied() => {
                protected_count += 1;
                let msg = format!(
                    "Skipped {} (macOS denied access; grant Full Disk Access to clean it).",
                    spec.label
                );
                protected_msg.get_or_insert_with(|| msg.clone());
                out.warnings.push(Warning {
                    scope: Some(Scope::Media),
                    code: "media-protected".into(),
                    message: msg,
                });
                exclude(
                    &mut out,
                    Scope::Media,
                    raw_root,
                    ExclusionReason::ProtectedPath,
                    "macOS denied access (grant Full Disk Access)",
                );
                continue;
            }
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Media,
                    raw_root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        let root_stat = match fstat_fd(root_fd.as_fd(), &canonical_root) {
            Ok(s) => s,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Media,
                    canonical_root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        let case_sensitive = volume_case_sensitive(root_fd.as_fd());
        let names = match read_dir_names_fd(root_fd.as_fd()) {
            Ok(n) => n,
            Err(msg)
                if msg.contains("Permission denied") || msg.contains("Operation not permitted") =>
            {
                protected_count += 1;
                let warn = format!(
                    "Skipped {} (macOS denied access; grant Full Disk Access to clean it).",
                    spec.label
                );
                protected_msg.get_or_insert_with(|| warn.clone());
                out.warnings.push(Warning {
                    scope: Some(Scope::Media),
                    code: "media-protected".into(),
                    message: warn,
                });
                exclude(
                    &mut out,
                    Scope::Media,
                    canonical_root,
                    ExclusionReason::ProtectedPath,
                    "macOS denied access (grant Full Disk Access)",
                );
                continue;
            }
            Err(msg) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Media,
                    canonical_root,
                    ExclusionReason::UnknownProbe,
                    msg,
                );
                continue;
            }
        };

        let deny_ctx = DenyContext {
            allow_media_contents: true,
            ..DenyContext::default()
        };

        for name in names {
            let rel = PathBuf::from(OsStr::from_bytes(name.as_bytes()));
            // Preserve the nested `Downloads/WhatsApp/Delete` root; its own entry cleans its children.
            if spec.id == "downloads-whatsapp"
                && rel
                    .to_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("Delete"))
                && std::fs::symlink_metadata(canonical_root.join(&rel))
                    .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            {
                continue;
            }
            let full = canonical_root.join(&rel);
            let lexical = raw_root.join(&rel);
            let stat = match fstatat_nofollow(root_fd.as_fd(), &name, &full) {
                Ok(s) => s,
                Err(err) if err.kind == PathErrorKind::NotFound => continue,
                Err(err) => {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Media,
                        full,
                        ExclusionReason::UnknownProbe,
                        err.message,
                    );
                    continue;
                }
            };
            if stat.is_symlink() {
                exclude(
                    &mut out,
                    Scope::Media,
                    full,
                    ExclusionReason::ProtectedPath,
                    "refused to follow or delete symlink in media root",
                );
                continue;
            }
            if !seen_nodes.insert((stat.identity.dev, stat.identity.ino)) {
                continue;
            }
            if let Some(hit) = denylist
                .check(&lexical, deny_ctx)
                .or_else(|| denylist.check(&full, deny_ctx))
            {
                exclude(
                    &mut out,
                    Scope::Media,
                    full,
                    ExclusionReason::SystemPath,
                    hit.to_string(),
                );
                continue;
            }
            if let Some(hit) = whitelist
                .check(&lexical, case_sensitive)
                .or_else(|| whitelist.check(&full, case_sensitive))
            {
                exclude(
                    &mut out,
                    Scope::Media,
                    full,
                    ExclusionReason::Whitelisted,
                    hit.to_string(),
                );
                continue;
            }
            let holders = processes.holders_for_target(&full, spec.blocking_exe_names);
            if !holders.is_empty() {
                let summary = holders
                    .iter()
                    .take(3)
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                exclude(
                    &mut out,
                    Scope::Media,
                    full,
                    ExclusionReason::ActiveProcess,
                    format!("{} held by {summary}", spec.label),
                );
                continue;
            }
            let check = match crate::scopes::check_target_subtree_at(
                Some(root_fd.as_fd()),
                &canonical_root,
                &rel,
                &stat,
                root_stat.identity.dev,
                expected_uid,
                whitelist,
                case_sensitive,
                None,
                &mut ledger,
            ) {
                Ok(c) => c,
                Err(SubtreeReject::Exclusion(reason, detail)) => {
                    exclude(&mut out, Scope::Media, full, reason, detail);
                    continue;
                }
                Err(SubtreeReject::Io(msg)) => {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Media,
                        full,
                        ExclusionReason::UnknownProbe,
                        msg,
                    );
                    continue;
                }
            };

            let temp_id = format!("media-{next_idx}");
            next_idx += 1;
            out.expected_roots
                .insert(temp_id.clone(), root_stat.identity);
            if !spec.blocking_exe_names.is_empty() {
                out.blocking_exe_names
                    .insert(temp_id.clone(), spec.blocking_exe_names.to_vec());
            }
            out.actions.push(Action {
                id: ActionId(temp_id),
                scope: Scope::Media,
                kind: ActionKind::Remove,
                target: TargetRef {
                    root: canonical_root.clone(),
                    relative: rel,
                    identity: stat.identity,
                    kind: if stat.is_dir() {
                        TargetKind::Directory
                    } else {
                        TargetKind::RegularFile
                    },
                },
                display: format!("{} ({})", spec.label, full.display()),
                estimate: check.estimate,
                proof: Proof::CachePath {
                    target_id: spec.id.to_string(),
                    canonical_path: full.clone(),
                },
                guards: vec![
                    Guard::NotWhitelisted {
                        config_fingerprint: config_fingerprint.to_string(),
                    },
                    Guard::OwnedByUser { uid: expected_uid },
                    Guard::NoProcessHolder {
                        snapshot_id: processes.snapshot_id().to_string(),
                    },
                    Guard::NotDataless {
                        checked_entries: check.checked_entries,
                    },
                    Guard::SameFilesystem {
                        dev: root_stat.identity.dev,
                    },
                    Guard::NotSystemPath {
                        lexical_path: lexical,
                        physical_path: full,
                        denylist_version: DENYLIST_VERSION,
                    },
                ],
                sink: Sink::DirectDelete,
                owner: None,
                dependencies: Vec::new(),
                timeout: DEFAULT_MEDIA_TIMEOUT,
            });
        }
    }

    if explicit_only && out.actions.is_empty() && protected_count > 0 {
        return Err(protected_msg.unwrap_or_else(|| {
            "coffee: macOS denied access to media cleanup folders; grant Full Disk Access and retry".into()
        }));
    }

    Ok(out)
}

#[cfg(test)]
mod tests;
