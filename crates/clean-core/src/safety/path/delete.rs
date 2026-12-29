use super::inspect::{delete_dir_contents, preflight_dir, require_local, unlink_at};
use super::open::open_parent_and_leaf;
/// Delete a verified target strictly beneath `allowed_root` using fd-relative,
/// no-follow primitives.
///
/// - Never follows symlinks in `allowed_root`, intermediate components, `relative`,
///   or inside the deleted subtree. A symlink target is unlinked as a link.
/// - Checks planned identities, same-filesystem (`dev`), ownership (`uid`), and
///   any optional guard predicate across the entire subtree before the first unlink.
/// - Re-checks invariants during post-order removal and sets `partial: true` if an
///   error happens after the first `unlinkat` succeeded.
use super::*;

pub fn delete_verified_beneath(
    allowed_root: &Path,
    relative: &Path,
    options: &DeleteOptions<'_>,
) -> Result<DeleteReport, PathSafetyError> {
    let root_fd = open_root_no_follow(allowed_root)?;
    let root_stat = fstat_fd(root_fd.as_fd(), allowed_root)?;
    if let Some(ref expected_root) = options.expected_root {
        if !expected_root.matches_node(&root_stat.identity) {
            return Err(PathSafetyError::new(
                PathErrorKind::IdentityMismatch,
                allowed_root,
                format!(
                    "coffee: allowed root `{}` changed since planning; aborting deletion — rerun discovery",
                    allowed_root.display()
                ),
            ));
        }
    }

    let (parent_owned, leaf, target_display) =
        open_parent_and_leaf(root_fd.as_fd(), allowed_root, relative)?;
    let parent_fd = parent_owned
        .as_ref()
        .map(OwnedFd::as_fd)
        .unwrap_or(root_fd.as_fd());

    let target_stat = fstatat_nofollow(parent_fd, &leaf, &target_display)?;
    require_local(&target_stat, &target_display, false)?;
    verify_identity(&options.expected_target, &target_stat, &target_display)?;

    if target_stat.identity.dev != root_stat.identity.dev {
        return Err(PathSafetyError::new(
            PathErrorKind::MountCrossing,
            &target_display,
            format!(
                "coffee: `{}` is on a different filesystem from root `{}`; refusing deletion",
                target_display.display(),
                allowed_root.display()
            ),
        ));
    }
    if target_stat.uid != options.expected_uid {
        return Err(PathSafetyError::new(
            PathErrorKind::OwnershipMismatch,
            &target_display,
            format!(
                "coffee: `{}` is owned by uid {} (expected {}); refusing deletion",
                target_display.display(),
                target_stat.uid,
                options.expected_uid
            ),
        ));
    }

    if let Some(check) = options.guard {
        if let Some(reason) = check(relative, target_stat.is_symlink()) {
            return Err(PathSafetyError::new(
                PathErrorKind::Protected,
                &target_display,
                format!(
                    "coffee: refused to delete protected target `{}`: {reason}",
                    target_display.display()
                ),
            ));
        }
    }

    let mut ledger = InodeLedger::new();
    let mut estimate = SizeEstimate::default();

    if !target_stat.is_dir() || target_stat.is_symlink() {
        let was_symlink = target_stat.is_symlink();
        ledger.record_entry(
            &mut estimate,
            target_stat.identity.dev,
            target_stat.identity.ino,
            target_stat.identity.size,
            target_stat.allocated_bytes(),
            target_stat.nlink,
        );
        unlink_at(
            parent_fd,
            &leaf,
            &options.expected_target,
            &target_display,
            false,
        )?;
        return Ok(DeleteReport {
            estimate,
            unlinked_dirs: 0,
            unlinked_symlinks: u64::from(was_symlink),
        });
    }

    // Real directory: pin its fd and verify it matches the `fstatat` node before walking.
    let target_fd = open_dir_at_nofollow(parent_fd, &leaf, &target_display)?;
    let opened_stat = fstat_fd(target_fd.as_fd(), &target_display)?;
    if !target_stat.identity.matches_node(&opened_stat.identity) {
        return Err(PathSafetyError::new(
            PathErrorKind::IdentityMismatch,
            &target_display,
            format!(
                "coffee: `{}` changed while opening directory; refusing deletion",
                target_display.display()
            ),
        ));
    }

    // Phase 1: read-only preflight over the entire subtree.
    preflight_dir(
        target_fd.as_fd(),
        relative,
        &target_display,
        target_stat.identity.dev,
        options.expected_uid,
        options.guard,
        &mut ledger,
        &mut estimate,
    )?;

    // A new entry during preflight invalidates the approved directory.
    let fresh = fstatat_nofollow(parent_fd, &leaf, &target_display)?;
    verify_identity(&options.expected_target, &fresh, &target_display)?;

    // Phase 2: post-order fd-relative deletion.
    let mut report = DeleteReport {
        estimate,
        unlinked_dirs: 0,
        unlinked_symlinks: 0,
    };
    let mut any_unlinked = false;
    let mut seen_dirs = BTreeSet::new();
    seen_dirs.insert((opened_stat.identity.dev, opened_stat.identity.ino));

    delete_dir_contents(
        target_fd.as_fd(),
        relative,
        &target_display,
        target_stat.identity.dev,
        options.expected_uid,
        options.guard,
        &mut report,
        &mut any_unlinked,
        &mut seen_dirs,
    )?;
    drop(target_fd);
    unlink_at(
        parent_fd,
        &leaf,
        &options.expected_target,
        &target_display,
        any_unlinked,
    )?;
    report.unlinked_dirs += 1;
    Ok(report)
}

/// Unlink a single symlink strictly beneath `allowed_root` without following it.
pub fn unlink_symlink_beneath(
    allowed_root: &Path,
    relative: &Path,
    expected_target: &FileIdentity,
    expected_link: &Path,
    expected_uid: u32,
) -> Result<PathBuf, PathSafetyError> {
    let root_fd = open_root_no_follow(allowed_root)?;
    let root_stat = fstat_fd(root_fd.as_fd(), allowed_root)?;
    let (parent_owned, leaf, target_display) =
        open_parent_and_leaf(root_fd.as_fd(), allowed_root, relative)?;
    let parent_fd = parent_owned
        .as_ref()
        .map(OwnedFd::as_fd)
        .unwrap_or(root_fd.as_fd());

    let stat = fstatat_nofollow(parent_fd, &leaf, &target_display)?;
    if !stat.is_symlink() {
        return Err(PathSafetyError::new(
            PathErrorKind::IdentityMismatch,
            &target_display,
            format!(
                "coffee: expected symlink at `{}`, found non-symlink; refusing unlink",
                target_display.display()
            ),
        ));
    }
    verify_identity(expected_target, &stat, &target_display)?;
    if stat.identity.dev != root_stat.identity.dev {
        return Err(PathSafetyError::new(
            PathErrorKind::MountCrossing,
            &target_display,
            format!(
                "coffee: symlink `{}` is on a different filesystem from root",
                target_display.display()
            ),
        ));
    }
    if stat.uid != expected_uid {
        return Err(PathSafetyError::new(
            PathErrorKind::OwnershipMismatch,
            &target_display,
            format!(
                "coffee: symlink `{}` is owned by uid {} (expected {expected_uid})",
                target_display.display(),
                stat.uid
            ),
        ));
    }

    let link_target = readlinkat_os(parent_fd, &leaf, &target_display)?;
    if link_target.as_os_str() != expected_link.as_os_str() {
        return Err(PathSafetyError::new(
            PathErrorKind::IdentityMismatch,
            &target_display,
            "coffee: symlink destination changed since planning. Run discovery again.",
        ));
    }
    unlink_at(parent_fd, &leaf, expected_target, &target_display, false)?;
    Ok(link_target)
}
