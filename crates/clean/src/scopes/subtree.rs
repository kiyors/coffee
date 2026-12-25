use super::*;
use crate::accounting::{InodeLedger, SizeEstimate};
use crate::safety::path::{
    fstat_fd, fstatat_nofollow, open_dir_beneath_no_follow, open_root_no_follow, PathSafetyError,
};
use crate::safety::whitelist::Whitelist;
use std::ffi::CStr;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;

/// Validate a directory subtree without following symlinks for ownership, mount
/// crossing, dataless files, and whitelist matches, collecting a deduplicated
/// [`SizeEstimate`].
pub struct SubtreeCheck {
    pub estimate: SizeEstimate,
    pub checked_entries: u64,
}

pub enum SubtreeReject {
    Exclusion(ExclusionReason, String),
    Io(String),
}

#[allow(clippy::too_many_arguments)]
pub fn check_target_subtree(
    allowed_root: &Path,
    relative: &Path,
    target_stat: &EntryStat,
    root_dev: u64,
    expected_uid: u32,
    whitelist: &Whitelist,
    case_sensitive: Option<bool>,
    ledger: &mut InodeLedger,
) -> Result<SubtreeCheck, SubtreeReject> {
    check_target_subtree_at(
        None,
        allowed_root,
        relative,
        target_stat,
        root_dev,
        expected_uid,
        whitelist,
        case_sensitive,
        None,
        ledger,
    )
}

/// Like [`check_target_subtree`], reusing an already-pinned `root_fd` when supplied
/// and optionally rejecting any descendant modified after `max_mtime_ns`.
#[allow(clippy::too_many_arguments)]
pub fn check_target_subtree_at(
    pinned_root_fd: Option<std::os::fd::BorrowedFd<'_>>,
    allowed_root: &Path,
    relative: &Path,
    target_stat: &EntryStat,
    root_dev: u64,
    expected_uid: u32,
    whitelist: &Whitelist,
    case_sensitive: Option<bool>,
    max_mtime_ns: Option<i128>,
    ledger: &mut InodeLedger,
) -> Result<SubtreeCheck, SubtreeReject> {
    if target_stat.identity.dev != root_dev {
        return Err(SubtreeReject::Exclusion(
            ExclusionReason::MountPoint,
            "target is on a different filesystem from its allowed root".into(),
        ));
    }
    if target_stat.uid != expected_uid {
        return Err(SubtreeReject::Exclusion(
            ExclusionReason::NotOwned,
            format!("owned by uid {} (expected {expected_uid})", target_stat.uid),
        ));
    }
    if is_dataless(target_stat) {
        return Err(SubtreeReject::Exclusion(
            ExclusionReason::Dataless,
            "target is a cloud dataless placeholder".into(),
        ));
    }

    let full = allowed_root.join(relative);
    if let Some(reason) = sensitive_entry(&full) {
        return Err(SubtreeReject::Exclusion(
            reason,
            "repository or credential entry".into(),
        ));
    }
    if let Some((reason, detail)) = git_protection(&full) {
        return Err(SubtreeReject::Exclusion(reason, detail));
    }
    if let Some(hit) = whitelist.check(&full, case_sensitive) {
        return Err(SubtreeReject::Exclusion(
            ExclusionReason::Whitelisted,
            hit.to_string(),
        ));
    }

    let mut estimate = SizeEstimate::default();
    let mut checked_entries = 1u64;

    if !target_stat.is_dir() || target_stat.is_symlink() {
        ledger.record_entry(
            &mut estimate,
            target_stat.identity.dev,
            target_stat.identity.ino,
            target_stat.identity.size,
            target_stat.allocated_bytes(),
            target_stat.nlink,
        );
        return Ok(SubtreeCheck {
            estimate,
            checked_entries,
        });
    }

    let owned_root_fd = if pinned_root_fd.is_none() {
        Some(open_root_no_follow(allowed_root).map_err(map_path_err)?)
    } else {
        None
    };
    let root_fd = pinned_root_fd
        .or_else(|| owned_root_fd.as_ref().map(std::os::fd::AsFd::as_fd))
        .expect("root_fd available");
    let dir_fd =
        open_dir_beneath_no_follow(root_fd, allowed_root, relative).map_err(map_path_err)?;
    let opened_stat = fstat_fd(dir_fd.as_fd(), &full).map_err(map_path_err)?;
    if !target_stat.identity.matches_node(&opened_stat.identity) {
        return Err(SubtreeReject::Exclusion(
            ExclusionReason::UnknownProbe,
            "directory changed while opening for inspection".into(),
        ));
    }

    walk_subtree_fd(
        dir_fd.as_fd(),
        allowed_root,
        relative,
        target_stat.identity.dev,
        expected_uid,
        whitelist,
        case_sensitive,
        max_mtime_ns,
        ledger,
        &mut estimate,
        &mut checked_entries,
        0,
    )?;

    Ok(SubtreeCheck {
        estimate,
        checked_entries,
    })
}

fn map_path_err(err: PathSafetyError) -> SubtreeReject {
    use crate::safety::path::PathErrorKind;
    match err.kind {
        PathErrorKind::MountCrossing => {
            SubtreeReject::Exclusion(ExclusionReason::MountPoint, err.message)
        }
        PathErrorKind::OwnershipMismatch => {
            SubtreeReject::Exclusion(ExclusionReason::NotOwned, err.message)
        }
        PathErrorKind::SymlinkEncountered => {
            SubtreeReject::Exclusion(ExclusionReason::ProtectedPath, err.message)
        }
        PathErrorKind::Protected => {
            SubtreeReject::Exclusion(ExclusionReason::Whitelisted, err.message)
        }
        _ => SubtreeReject::Io(err.message),
    }
}

/// Maximum directory recursion depth during native subtree safety walks.
const MAX_SUBTREE_DEPTH: usize = 64;

#[allow(clippy::too_many_arguments)]
fn walk_subtree_fd(
    dir_fd: std::os::fd::BorrowedFd<'_>,
    allowed_root: &Path,
    rel: &Path,
    expected_dev: u64,
    expected_uid: u32,
    whitelist: &Whitelist,
    case_sensitive: Option<bool>,
    max_mtime_ns: Option<i128>,
    ledger: &mut InodeLedger,
    estimate: &mut SizeEstimate,
    checked_entries: &mut u64,
    depth: usize,
) -> Result<(), SubtreeReject> {
    if depth >= MAX_SUBTREE_DEPTH {
        return Err(SubtreeReject::Exclusion(
            ExclusionReason::TooDeep,
            format!(
                "subtree beneath `{}` exceeds maximum recursion depth ({MAX_SUBTREE_DEPTH})",
                allowed_root.join(rel).display()
            ),
        ));
    }
    let names = read_dir_names_fd(dir_fd).map_err(SubtreeReject::Io)?;
    let wl_empty = whitelist.is_empty();
    let dir_display = allowed_root.join(rel);
    for name in names {
        if crate::safety::proc_exec::received_signal().is_some() {
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::UnknownProbe,
                "interrupted by signal".into(),
            ));
        }
        let child_os = std::ffi::OsStr::from_bytes(name.as_bytes());
        if let Some(reason) = sensitive_entry_name(child_os) {
            return Err(SubtreeReject::Exclusion(
                reason,
                "contains a repository or credential entry".into(),
            ));
        }
        // Only allocate `child_full` eagerly when whitelist rules exist; for
        // regular files under an empty whitelist, we avoid per-entry PathBuf churn.
        let child_full_opt = if !wl_empty {
            let full = dir_display.join(child_os);
            if let Some(hit) = whitelist.check(&full, case_sensitive) {
                return Err(SubtreeReject::Exclusion(
                    ExclusionReason::Whitelisted,
                    hit.to_string(),
                ));
            }
            Some(full)
        } else {
            None
        };

        let child_full_lazy = || {
            child_full_opt
                .clone()
                .unwrap_or_else(|| dir_display.join(child_os))
        };
        let stat = fstatat_nofollow(
            dir_fd,
            &name,
            child_full_opt.as_deref().unwrap_or(dir_display.as_path()),
        )
        .map_err(|err| {
            let full = child_full_lazy();
            map_path_err(crate::safety::path::PathSafetyError { path: full, ..err })
        })?;
        *checked_entries = checked_entries.saturating_add(1);

        if stat.identity.dev != expected_dev {
            let child_full = child_full_opt.unwrap_or_else(|| dir_display.join(child_os));
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::MountPoint,
                format!(
                    "descendant `{}` crosses mount boundary",
                    child_full.display()
                ),
            ));
        }
        if stat.uid != expected_uid {
            let child_full = child_full_opt.unwrap_or_else(|| dir_display.join(child_os));
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::NotOwned,
                format!(
                    "descendant `{}` owned by uid {} (expected {expected_uid})",
                    child_full.display(),
                    stat.uid
                ),
            ));
        }
        if is_dataless(&stat) {
            let child_full = child_full_opt.unwrap_or_else(|| dir_display.join(child_os));
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::Dataless,
                format!("descendant `{}` is dataless", child_full.display()),
            ));
        }
        if let Some(cutoff) = max_mtime_ns {
            if stat.identity.mtime_ns > cutoff {
                let child_full = child_full_opt.unwrap_or_else(|| dir_display.join(child_os));
                return Err(SubtreeReject::Exclusion(
                    ExclusionReason::TooYoung,
                    format!(
                        "descendant `{}` is newer than the age guard",
                        child_full.display()
                    ),
                ));
            }
        }

        if stat.is_dir() && !stat.is_symlink() {
            let child_rel = rel.join(child_os);
            let child_full = child_full_opt.unwrap_or_else(|| dir_display.join(child_os));
            let sub_fd = open_dir_nofollow(dir_fd, &name, &child_full)?;
            let sub_stat = fstat_fd(sub_fd.as_fd(), &child_full).map_err(map_path_err)?;
            if !stat.identity.matches_node(&sub_stat.identity) {
                return Err(SubtreeReject::Exclusion(
                    ExclusionReason::UnknownProbe,
                    format!(
                        "descendant `{}` changed while opening",
                        child_full.display()
                    ),
                ));
            }
            walk_subtree_fd(
                sub_fd.as_fd(),
                allowed_root,
                &child_rel,
                expected_dev,
                expected_uid,
                whitelist,
                case_sensitive,
                max_mtime_ns,
                ledger,
                estimate,
                checked_entries,
                depth + 1,
            )?;
        } else {
            ledger.record_entry(
                estimate,
                stat.identity.dev,
                stat.identity.ino,
                stat.identity.size,
                stat.allocated_bytes(),
                stat.nlink,
            );
        }
    }
    Ok(())
}

/// Read sorted child entry names (excluding `.` and `..`) from a pinned directory fd.
pub fn read_dir_names_fd(
    dir_fd: std::os::fd::BorrowedFd<'_>,
) -> Result<Vec<std::ffi::CString>, String> {
    crate::safety::path::read_dir_entries(dir_fd, Path::new("")).map_err(|e| e.message)
}

fn open_dir_nofollow(
    parent_fd: std::os::fd::BorrowedFd<'_>,
    name: &CStr,
    display: &Path,
) -> Result<std::os::fd::OwnedFd, SubtreeReject> {
    crate::safety::path::open_dir_at_nofollow(parent_fd, name, display).map_err(map_path_err)
}
