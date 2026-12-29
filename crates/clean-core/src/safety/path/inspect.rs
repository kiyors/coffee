use super::open::open_parent_and_leaf;
use super::*;

/// Ensure `observed_dev` matches `expected_dev` so deletion never crosses a mount point.
pub fn verify_same_filesystem(
    expected_dev: u64,
    observed_dev: u64,
    display_path: &Path,
    partial: bool,
) -> Result<(), PathSafetyError> {
    if observed_dev != expected_dev {
        return Err(PathSafetyError::new(
            PathErrorKind::MountCrossing,
            display_path,
            format!(
                "coffee: `{}` crosses a filesystem mount boundary (expected dev {expected_dev}, found {observed_dev}); refusing deletion",
                display_path.display()
            ),
        )
        .with_partial(partial));
    }
    Ok(())
}

// Use the same no-follow stat as the ownership and mount guards. A second
// path lookup can race a rename or silently miss a dataless descendant.
pub(super) fn require_local(
    stat: &EntryStat,
    path: &Path,
    partial: bool,
) -> Result<(), PathSafetyError> {
    if stat.is_dataless() {
        return Err(PathSafetyError::new(
            PathErrorKind::Protected,
            path,
            "coffee: cloud placeholder encountered; keep this entry",
        )
        .with_partial(partial));
    }
    Ok(())
}

/// Inspect a subtree rooted at `dir_fd` without following symlinks, verifying
/// same-filesystem (`dev`), ownership (`uid`), and any caller guard callback.
/// Also collects a deduplicated [`SizeEstimate`].
#[allow(clippy::too_many_arguments)]
pub(super) fn preflight_dir(
    dir_fd: BorrowedFd<'_>,
    rel_path: &Path,
    display_path: &Path,
    expected_dev: u64,
    expected_uid: u32,
    guard: Option<&PathGuard<'_>>,
    ledger: &mut InodeLedger,
    estimate: &mut SizeEstimate,
) -> Result<(), PathSafetyError> {
    let mut seen_dirs = BTreeSet::new();
    if let Ok(root_stat) = fstat_fd(dir_fd, display_path) {
        seen_dirs.insert((root_stat.identity.dev, root_stat.identity.ino));
    }
    preflight_dir_inner(
        dir_fd,
        rel_path,
        display_path,
        expected_dev,
        expected_uid,
        guard,
        ledger,
        estimate,
        &mut seen_dirs,
    )
}

#[allow(clippy::too_many_arguments)]
fn preflight_dir_inner(
    dir_fd: BorrowedFd<'_>,
    rel_path: &Path,
    display_path: &Path,
    expected_dev: u64,
    expected_uid: u32,
    guard: Option<&PathGuard<'_>>,
    ledger: &mut InodeLedger,
    estimate: &mut SizeEstimate,
    seen_dirs: &mut BTreeSet<(u64, u64)>,
) -> Result<(), PathSafetyError> {
    if let Some(check) = guard {
        if let Some(reason) = check(rel_path, false) {
            return Err(PathSafetyError::new(
                PathErrorKind::Protected,
                display_path,
                format!(
                    "coffee: refused to delete protected path `{}`: {reason}",
                    display_path.display()
                ),
            ));
        }
    }

    let names = read_dir_entries(dir_fd, display_path)?;
    for name in names {
        let child_os = OsStr::from_bytes(name.as_bytes());
        let child_rel = rel_path.join(child_os);
        let child_display = display_path.join(child_os);

        let stat = fstatat_nofollow(dir_fd, &name, &child_display)?;
        if let Some(check) = guard {
            if let Some(reason) = check(&child_rel, stat.is_symlink()) {
                return Err(PathSafetyError::new(
                    PathErrorKind::Protected,
                    &child_display,
                    format!(
                        "coffee: refused to delete `{}` because descendant is protected: {reason}",
                        child_display.display()
                    ),
                ));
            }
        }
        require_local(&stat, &child_display, false)?;
        verify_same_filesystem(expected_dev, stat.identity.dev, &child_display, false)?;
        if stat.uid != expected_uid {
            return Err(PathSafetyError::new(
                PathErrorKind::OwnershipMismatch,
                &child_display,
                format!(
                    "coffee: `{}` is owned by uid {} (expected {expected_uid}); refusing deletion",
                    child_display.display(),
                    stat.uid
                ),
            ));
        }

        if stat.is_dir() && !stat.is_symlink() {
            let key = (stat.identity.dev, stat.identity.ino);
            if !seen_dirs.insert(key) {
                return Err(PathSafetyError::new(
                    PathErrorKind::InvalidPath,
                    &child_display,
                    format!(
                        "coffee: detected repeated directory inode at `{}`",
                        child_display.display()
                    ),
                ));
            }
            let sub_fd = open_dir_at_nofollow(dir_fd, &name, &child_display)?;
            let sub_stat = fstat_fd(sub_fd.as_fd(), &child_display)?;
            if !stat.identity.matches_node(&sub_stat.identity) {
                return Err(PathSafetyError::new(
                    PathErrorKind::IdentityMismatch,
                    &child_display,
                    format!(
                        "coffee: `{}` changed while opening during preflight; refusing deletion",
                        child_display.display()
                    ),
                ));
            }
            preflight_dir_inner(
                sub_fd.as_fd(),
                &child_rel,
                &child_display,
                expected_dev,
                expected_uid,
                guard,
                ledger,
                estimate,
                seen_dirs,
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

pub(super) fn unlink_at(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    expected: &FileIdentity,
    display_path: &Path,
    partial: bool,
) -> Result<(), PathSafetyError> {
    // The parent entry might have been replaced while walking a pinned
    // directory. Removing children changes timestamps, so compare the node.
    let fresh =
        fstatat_nofollow(dir_fd, name, display_path).map_err(|e| e.with_partial(partial))?;
    if !expected.matches_node(&fresh.identity) {
        return Err(PathSafetyError::new(
            PathErrorKind::IdentityMismatch,
            display_path,
            "coffee: entry changed during removal. Review the path and run discovery again.",
        )
        .with_partial(partial));
    }
    let remove_dir = expected.is_dir();
    let flags = if remove_dir { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: `dir_fd` is valid and `name` is NUL-terminated.
    let rc = unsafe { libc::unlinkat(dir_fd.as_raw_fd(), name.as_ptr(), flags) };
    if rc < 0 {
        let err = PathSafetyError::io(
            display_path,
            io::Error::last_os_error(),
            if remove_dir {
                "remove directory"
            } else {
                "unlink entry"
            },
        );
        return Err(err.with_partial(partial));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn delete_dir_contents(
    dir_fd: BorrowedFd<'_>,
    rel_path: &Path,
    display_path: &Path,
    expected_dev: u64,
    expected_uid: u32,
    guard: Option<&PathGuard<'_>>,
    report: &mut DeleteReport,
    any_unlinked: &mut bool,
    seen_dirs: &mut BTreeSet<(u64, u64)>,
) -> Result<(), PathSafetyError> {
    let names =
        read_dir_entries(dir_fd, display_path).map_err(|e| e.with_partial(*any_unlinked))?;

    for name in names {
        let child_os = OsStr::from_bytes(name.as_bytes());
        let child_rel = rel_path.join(child_os);
        let child_display = display_path.join(child_os);

        let stat = fstatat_nofollow(dir_fd, &name, &child_display)
            .map_err(|e| e.with_partial(*any_unlinked))?;
        if let Some(check) = guard {
            if let Some(reason) = check(&child_rel, stat.is_symlink()) {
                return Err(PathSafetyError::new(
                    PathErrorKind::Protected,
                    &child_display,
                    format!(
                        "coffee: `{}` became protected during deletion: {reason}",
                        child_display.display()
                    ),
                )
                .with_partial(*any_unlinked));
            }
        }
        require_local(&stat, &child_display, *any_unlinked)?;
        verify_same_filesystem(
            expected_dev,
            stat.identity.dev,
            &child_display,
            *any_unlinked,
        )?;
        if stat.uid != expected_uid {
            return Err(PathSafetyError::new(
                PathErrorKind::OwnershipMismatch,
                &child_display,
                format!(
                    "coffee: `{}` is owned by uid {} (expected {expected_uid})",
                    child_display.display(),
                    stat.uid
                ),
            )
            .with_partial(*any_unlinked));
        }

        if stat.is_dir() && !stat.is_symlink() {
            let key = (stat.identity.dev, stat.identity.ino);
            if !seen_dirs.insert(key) {
                return Err(PathSafetyError::new(
                    PathErrorKind::InvalidPath,
                    &child_display,
                    format!(
                        "coffee: detected repeated directory inode at `{}`",
                        child_display.display()
                    ),
                )
                .with_partial(*any_unlinked));
            }
            let sub_fd = open_dir_at_nofollow(dir_fd, &name, &child_display)
                .map_err(|e| e.with_partial(*any_unlinked))?;
            let sub_stat = fstat_fd(sub_fd.as_fd(), &child_display)
                .map_err(|e| e.with_partial(*any_unlinked))?;
            if !stat.identity.matches_node(&sub_stat.identity) {
                return Err(PathSafetyError::new(
                    PathErrorKind::IdentityMismatch,
                    &child_display,
                    format!(
                        "coffee: `{}` changed while opening for deletion",
                        child_display.display()
                    ),
                )
                .with_partial(*any_unlinked));
            }
            delete_dir_contents(
                sub_fd.as_fd(),
                &child_rel,
                &child_display,
                expected_dev,
                expected_uid,
                guard,
                report,
                any_unlinked,
                seen_dirs,
            )?;
            drop(sub_fd);
            unlink_at(dir_fd, &name, &stat.identity, &child_display, *any_unlinked)?;
            *any_unlinked = true;
            report.unlinked_dirs += 1;
        } else {
            let was_symlink = stat.is_symlink();
            unlink_at(dir_fd, &name, &stat.identity, &child_display, *any_unlinked)?;
            *any_unlinked = true;
            if was_symlink {
                report.unlinked_symlinks += 1;
            }
        }
    }
    Ok(())
}

/// Inspect a target strictly beneath `allowed_root` without following any symlink
/// components, returning its root stat, target stat, and subtree [`SizeEstimate`].
pub fn inspect_beneath(
    allowed_root: &Path,
    relative: &Path,
) -> Result<(EntryStat, EntryStat, SizeEstimate), PathSafetyError> {
    inspect_with_ledger(allowed_root, relative, &mut InodeLedger::new())
}

pub(crate) fn inspect_entry_at(
    parent_fd: BorrowedFd<'_>,
    leaf: &CString,
    relative: &Path,
    display_path: &Path,
    target_stat: &EntryStat,
    ledger: &mut InodeLedger,
) -> Result<SizeEstimate, PathSafetyError> {
    let mut estimate = SizeEstimate::default();
    if target_stat.is_dir() && !target_stat.is_symlink() {
        let dir_fd = open_dir_at_nofollow(parent_fd, leaf, display_path)?;
        let opened_stat = fstat_fd(dir_fd.as_fd(), display_path)?;
        if !target_stat.identity.matches_node(&opened_stat.identity) {
            return Err(PathSafetyError::new(
                PathErrorKind::IdentityMismatch,
                display_path,
                format!(
                    "coffee: `{}` changed while opening for inspection",
                    display_path.display()
                ),
            ));
        }
        preflight_dir(
            dir_fd.as_fd(),
            relative,
            display_path,
            target_stat.identity.dev,
            target_stat.uid,
            None,
            ledger,
            &mut estimate,
        )?;
    } else {
        ledger.record_entry(
            &mut estimate,
            target_stat.identity.dev,
            target_stat.identity.ino,
            target_stat.identity.size,
            target_stat.allocated_bytes(),
            target_stat.nlink,
        );
    }
    Ok(estimate)
}

pub fn inspect_with_ledger(
    allowed_root: &Path,
    relative: &Path,
    ledger: &mut InodeLedger,
) -> Result<(EntryStat, EntryStat, SizeEstimate), PathSafetyError> {
    let root_fd = open_root_no_follow(allowed_root)?;
    let root_stat = fstat_fd(root_fd.as_fd(), allowed_root)?;
    let (parent_owned, leaf, target_display) =
        open_parent_and_leaf(root_fd.as_fd(), allowed_root, relative)?;
    let parent_fd = parent_owned
        .as_ref()
        .map(OwnedFd::as_fd)
        .unwrap_or(root_fd.as_fd());
    let target_stat = fstatat_nofollow(parent_fd, &leaf, &target_display)?;
    let estimate = inspect_entry_at(
        parent_fd,
        &leaf,
        relative,
        &target_display,
        &target_stat,
        ledger,
    )?;
    Ok((root_stat, target_stat, estimate))
}
