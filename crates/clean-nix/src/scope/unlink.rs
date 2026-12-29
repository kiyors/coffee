use super::*;

/// Revalidate and unlink a single planned Nix generation or GC-root symlink
/// using M0's fd-relative no-follow primitives.
///
/// Rechecks root identity, symlink identity, link target, ownership, whitelist,
/// denylist, and (for generations) profile identity and active selected generation.
pub fn execute_nix_unlink(
    action: &Action,
    expected_uid: u32,
    whitelist: &Whitelist,
    denylist: &Denylist,
) -> Outcome {
    let root = &action.target.root;
    let relative = &action.target.relative;
    let full = action.target.full_path();

    if !action.target.is_strictly_beneath_root() {
        return Outcome::Skipped {
            reason: "target is not strictly beneath its allowed Nix root".into(),
        };
    }

    let root_fd = match open_root_no_follow(root) {
        Ok(fd) => fd,
        Err(err) => {
            return Outcome::Skipped {
                reason: format!("cannot open allowed root without following symlinks: {err}"),
            };
        }
    };
    let root_stat = match fstat_fd(root_fd.as_fd(), root) {
        Ok(s) => s,
        Err(err) => {
            return Outcome::Skipped {
                reason: format!("cannot stat allowed root: {err}"),
            };
        }
    };

    let case_sensitive = volume_case_sensitive(root_fd.as_fd());
    if let Some(hit) = whitelist.check(&full, case_sensitive) {
        return Outcome::Skipped {
            reason: format!("whitelisted before unlink: {hit}"),
        };
    }
    if let Some(hit) = denylist.check_link_entry(&full) {
        return Outcome::Skipped {
            reason: format!("blocked by hard denylist: {hit}"),
        };
    }

    let expected_link_target = match &action.target.kind {
        TargetKind::NixGeneration {
            profile_identity,
            link_target,
            generation,
            selected_generation,
        } => {
            let profile_name = match &action.proof {
                Proof::NixGeneration { profile, .. } => {
                    match profile.file_name().and_then(|n| n.to_str()) {
                        Some(name) => name,
                        None => {
                            return Outcome::Skipped {
                                reason: "planned profile symlink name is missing or non-UTF-8"
                                    .into(),
                            };
                        }
                    }
                }
                _ => {
                    return Outcome::Skipped {
                        reason: "generation action is missing NixGeneration proof".into(),
                    };
                }
            };

            let c_profile = match CString::new(profile_name.as_bytes()) {
                Ok(c) => c,
                Err(_) => {
                    return Outcome::Skipped {
                        reason: "profile symlink name contains interior NUL".into(),
                    };
                }
            };
            let profile_path = root.join(profile_name);
            let current_profile_stat =
                match fstatat_nofollow(root_fd.as_fd(), &c_profile, &profile_path) {
                    Ok(s) => s,
                    Err(err) => {
                        return Outcome::Skipped {
                            reason: format!("profile symlink disappeared or unreadable: {err}"),
                        };
                    }
                };
            if !current_profile_stat.is_symlink() {
                return Outcome::Skipped {
                    reason: "profile entry is no longer a symlink".into(),
                };
            }
            if !current_profile_stat
                .identity
                .matches_exact(profile_identity)
            {
                return Outcome::Skipped {
                    reason: "profile symlink identity changed since planning (stale selected generation)"
                        .into(),
                };
            }
            if current_profile_stat.uid != expected_uid {
                return Outcome::Skipped {
                    reason: format!(
                        "profile symlink owner changed (uid {}, expected {expected_uid})",
                        current_profile_stat.uid
                    ),
                };
            }

            let current_target = match readlinkat_os(root_fd.as_fd(), &c_profile, &profile_path) {
                Ok(t) => t,
                Err(err) => {
                    return Outcome::Skipped {
                        reason: format!("cannot read current profile symlink target: {err}"),
                    };
                }
            };
            let current_selected = parse_selected_generation(profile_name, &current_target);
            if current_selected != Some(*selected_generation) {
                return Outcome::Skipped {
                    reason: format!(
                        "selected generation changed since planning (planned {selected_generation}, found {current_selected:?})"
                    ),
                };
            }
            if current_selected == Some(*generation) {
                return Outcome::Skipped {
                    reason: format!("refused to remove selected generation {generation}"),
                };
            }
            link_target.clone()
        }
        TargetKind::NixGcRoot { link_target, .. } => link_target.clone(),
        _ => {
            return Outcome::Skipped {
                reason: "action target is not a Nix generation or GC-root symlink".into(),
            };
        }
    };

    // Recheck the candidate symlink target and metadata before invoking unlink.
    let parent_owned =
        if let Some(parent_rel) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
            match path::open_dir_beneath_no_follow(root_fd.as_fd(), root, parent_rel) {
                Ok(fd) => Some(fd),
                Err(err) => {
                    return Outcome::Skipped {
                        reason: format!("cannot open parent directory beneath root: {err}"),
                    };
                }
            }
        } else {
            None
        };
    let leaf_c = match relative
        .file_name()
        .and_then(|n| CString::new(n.as_bytes()).ok())
    {
        Some(c) => c,
        None => {
            return Outcome::Skipped {
                reason: "candidate has invalid leaf name".into(),
            };
        }
    };
    let parent_fd = parent_owned
        .as_ref()
        .map(|fd| fd.as_fd())
        .unwrap_or_else(|| root_fd.as_fd());

    let observed_stat = match fstatat_nofollow(parent_fd, &leaf_c, &full) {
        Ok(s) => s,
        Err(err) => {
            return Outcome::Skipped {
                reason: format!("candidate symlink changed or disappeared: {err}"),
            };
        }
    };
    if !observed_stat.is_symlink() {
        return Outcome::Skipped {
            reason: "candidate is no longer a symlink".into(),
        };
    }
    if !observed_stat
        .identity
        .matches_exact(&action.target.identity)
    {
        return Outcome::Skipped {
            reason: "candidate symlink identity changed since planning".into(),
        };
    }
    if observed_stat.uid != expected_uid {
        return Outcome::Skipped {
            reason: format!(
                "candidate owner changed (uid {}, expected {expected_uid})",
                observed_stat.uid
            ),
        };
    }
    if observed_stat.identity.dev != root_stat.identity.dev {
        return Outcome::Skipped {
            reason: "candidate moved to a different filesystem".into(),
        };
    }
    let observed_target = match readlinkat_os(parent_fd, &leaf_c, &full) {
        Ok(t) => t,
        Err(err) => {
            return Outcome::Skipped {
                reason: format!("cannot read candidate symlink target: {err}"),
            };
        }
    };
    if observed_target != expected_link_target {
        return Outcome::Skipped {
            reason: "candidate symlink target changed since planning".into(),
        };
    }

    // Revalidate GC-root liveness/proof before unlinking: a target recreated since
    // planning must keep its symlink, and a live direnv root must still satisfy its
    // planned age guard.
    if let TargetKind::NixGcRoot { dangling, .. } = &action.target.kind {
        let link_parent = full.parent().unwrap_or(root);
        match inspect_gcroot_target(link_parent, &observed_target) {
            TargetLiveness::Dead { .. } if *dangling => {}
            TargetLiveness::Dead { .. } => {
                return Outcome::Skipped {
                    reason: "planned live GC root target disappeared; rerun discovery".into(),
                };
            }
            TargetLiveness::Live { lstat } if !*dangling => {
                if matches!(&action.proof, Proof::CachePath { target_id, canonical_path } if target_id == "nix-build-result-gcroot" && !super::gcroots::is_build_result(&full, canonical_path))
                {
                    return Outcome::Skipped {
                        reason: "build link changed since planning".into(),
                    };
                }
                if let Some(Guard::Age { min_age_secs, .. }) = action
                    .guards
                    .iter()
                    .find(|guard| matches!(guard, Guard::Age { .. }))
                {
                    let now = SystemTime::now();
                    let age = match observed_age_secs(now, lstat.identity.mtime_ns) {
                        Ok(secs) => secs,
                        Err(reason) => {
                            return Outcome::Skipped {
                                reason: format!("cannot revalidate direnv root age: {reason}"),
                            };
                        }
                    };
                    if *min_age_secs > 0 && age <= *min_age_secs {
                        return Outcome::Skipped {
                            reason: format!(
                                "direnv root is younger than the planned age guard ({age}s <= {min_age_secs}s)"
                            ),
                        };
                    }
                }
            }
            TargetLiveness::Live { .. } => {
                return Outcome::Skipped {
                    reason: "GC root target is live again since planning; refusing to unlink"
                        .into(),
                };
            }
            TargetLiveness::Uninspectable { reason } => {
                return Outcome::Skipped {
                    reason: format!("cannot revalidate GC root target before unlink: {reason}"),
                };
            }
        }
    }

    match unlink_symlink_beneath(
        root,
        relative,
        &action.target.identity,
        &expected_link_target,
        expected_uid,
    ) {
        Ok(_) => Outcome::Unlinked,
        Err(err) => match err.kind {
            PathErrorKind::IdentityMismatch
            | PathErrorKind::OwnershipMismatch
            | PathErrorKind::MountCrossing
            | PathErrorKind::Protected
            | PathErrorKind::SymlinkEncountered
            | PathErrorKind::NotFound => Outcome::Skipped {
                reason: err.message,
            },
            PathErrorKind::InvalidPath | PathErrorKind::Io => Outcome::Failed {
                error: err.message,
                partial: err.partial,
            },
        },
    }
}
