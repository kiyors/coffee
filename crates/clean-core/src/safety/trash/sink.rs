use super::fs::{
    can_write_dir, ensure_and_open_trash_dir, measure_target_best_effort, open_parent_and_leaf,
    rename_collision_safe, write_trashinfo,
};
use super::*;

/// Move a verified entry strictly beneath `allowed_root` into `trash_dir` using
/// a collision-safe, same-volume rename.
///
/// Refuses cross-volume moves, symlinked Trash directories, identity mismatches,
/// ownership mismatches, and rename errors. Never falls back to direct deletion.
pub fn move_to_trash_beneath(
    allowed_root: &Path,
    relative: &Path,
    trash_dir: &Path,
    opts: &TrashOptions,
) -> Result<TrashReceipt, TrashError> {
    let root_fd = open_root_no_follow(allowed_root).map_err(TrashError::from_path_err)?;
    let root_stat = fstat_fd(root_fd.as_fd(), allowed_root).map_err(TrashError::from_path_err)?;
    if let Some(ref expected_root) = opts.expected_root {
        if !expected_root.matches_node(&root_stat.identity) {
            return Err(TrashError::new(
                TrashErrorKind::IdentityMismatch,
                allowed_root,
                format!(
                    "coffee: allowed root `{}` changed since planning; refusing Trash move",
                    allowed_root.display()
                ),
            ));
        }
    }

    let (parent_owned, leaf, target_display) =
        open_parent_and_leaf(root_fd.as_fd(), allowed_root, relative)
            .map_err(TrashError::from_path_err)?;
    let parent_fd = parent_owned
        .as_ref()
        .map(OwnedFd::as_fd)
        .unwrap_or(root_fd.as_fd());

    let target_stat =
        fstatat_nofollow(parent_fd, &leaf, &target_display).map_err(TrashError::from_path_err)?;
    if opts.reject_symlink_target && target_stat.is_symlink() {
        return Err(TrashError::new(
            TrashErrorKind::SymlinkEncountered,
            &target_display,
            format!(
                "coffee: refused to move symlink `{}` to Trash; inspect it manually",
                target_display.display()
            ),
        ));
    }

    verify_identity(&opts.expected_target, &target_stat, &target_display)
        .map_err(TrashError::from_path_err)?;

    if target_stat.identity.dev != root_stat.identity.dev {
        return Err(TrashError::new(
            TrashErrorKind::CrossVolume,
            &target_display,
            format!(
                "coffee: `{}` is on a different filesystem from root `{}`; refusing Trash move",
                target_display.display(),
                allowed_root.display()
            ),
        ));
    }

    if target_stat.uid != opts.expected_uid {
        return Err(TrashError::new(
            TrashErrorKind::OwnershipMismatch,
            &target_display,
            format!(
                "coffee: `{}` is owned by uid {} (expected {}); use the app's installer or an administrator — coffee never runs sudo for uninstall",
                target_display.display(),
                target_stat.uid,
                opts.expected_uid
            ),
        ));
    }

    // Check write permission on parent before attempting rename so /Applications
    // permission errors give actionable guidance.
    if !can_write_dir(parent_fd) {
        return Err(TrashError::new(
            TrashErrorKind::PermissionDenied,
            &target_display,
            format!(
                "coffee: no write permission on parent directory of `{}`; use the app's installer or an administrator — coffee never runs sudo for uninstall",
                target_display.display()
            ),
        ));
    }

    // Open Trash directory no-follow (creating it with 0700 only if it does not exist).
    let trash_fd = ensure_and_open_trash_dir(trash_dir)?;
    let trash_stat = fstat_fd(trash_fd.as_fd(), trash_dir).map_err(TrashError::from_path_err)?;

    if trash_stat.uid != opts.expected_uid || trash_stat.is_dataless() {
        return Err(TrashError::new(
            TrashErrorKind::OwnershipMismatch,
            trash_dir,
            "coffee: cannot verify the user's Trash; check ownership and availability",
        ));
    }
    if trash_stat.identity.dev != target_stat.identity.dev {
        return Err(TrashError::new(
            TrashErrorKind::CrossVolume,
            &target_display,
            format!(
                "coffee: cannot move `{}` to Trash `{}` across volumes (source dev {}, Trash dev {}); refusing without deleting directly",
                target_display.display(),
                trash_dir.display(),
                target_stat.identity.dev,
                trash_stat.identity.dev
            ),
        ));
    }

    // Measure size before moving (or mark unknown when FDA is unavailable).
    let estimate = if opts.measure_size {
        measure_target_best_effort(parent_fd, &leaf, relative, &target_display, &target_stat)
    } else {
        SizeEstimate {
            unknown: true,
            ..SizeEstimate::default()
        }
    };

    // Measuring an app may take seconds. Do not move a replacement installed meanwhile.
    let fresh =
        fstatat_nofollow(parent_fd, &leaf, &target_display).map_err(TrashError::from_path_err)?;
    verify_identity(&target_stat.identity, &fresh, &target_display)
        .map_err(TrashError::from_path_err)?;
    let original_name = OsStr::from_bytes(leaf.as_bytes());
    let dest_name = rename_collision_safe(
        parent_fd,
        &leaf,
        trash_fd.as_fd(),
        trash_dir,
        original_name,
        opts.now,
        &target_display,
    )?;

    let trashed_path = trash_dir.join(&dest_name);

    // Best-effort freedesktop `.trashinfo` sidecar when using `.../Trash/files`.
    if let Some(info_dir) = freedesktop_info_dir(trash_dir) {
        let _ = write_trashinfo(&info_dir, &dest_name, &target_display, opts.now);
    }

    Ok(TrashReceipt {
        original: target_display,
        trashed_path,
        estimate,
    })
}
