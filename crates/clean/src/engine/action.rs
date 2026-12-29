use super::*;

pub(super) fn execute_single_action(
    action: &Action,
    expected_root: Option<FileIdentity>,
    blocking_exes: &[&str],
    opts: &ExecuteOptions<'_>,
    probe: &mut dyn ProcessProbe,
    orphan_inventory: &mut Option<crate::apps::inventory::AppInventory>,
) -> Outcome {
    if let Err(err) = opts.config.verify_unchanged(opts.home) {
        return Outcome::Skipped {
            reason: err.message,
        };
    }
    // Owner commands and Nix symlink unlinks have their own strict safety
    // contracts; dispatch them before generic containment/process checks
    // (owner commands legitimately use an empty relative path at their root).
    if action.scope == Scope::Tools {
        return scopes::tools::execute(action, opts, probe);
    }
    if matches!(action.sink, Sink::OwnerCommand { .. }) {
        let runner = crate::nix::runner::SystemCommandRunner;
        return execute_nix_owner_command(action, &runner, None);
    }
    if matches!(action.sink, Sink::NixUnlink) {
        if let Some(expected_root_id) = expected_root {
            match open_root_no_follow(&action.target.root)
                .and_then(|fd| fstat_fd(fd.as_fd(), &action.target.root))
            {
                Ok(root_stat) if expected_root_id.matches_node(&root_stat.identity) => {}
                Ok(_) => {
                    return Outcome::Skipped {
                        reason: "allowed Nix root changed since planning".into(),
                    };
                }
                Err(err) => {
                    return Outcome::Skipped {
                        reason: err.message,
                    };
                }
            }
        }
        return execute_nix_unlink(
            action,
            opts.expected_uid,
            &opts.config.whitelist,
            opts.denylist,
        );
    }

    if !action.target.is_strictly_beneath_root() {
        return Outcome::Skipped {
            reason: "target is not strictly beneath its allowed root".into(),
        };
    }

    let full = action.target.full_path();

    // Run cheap in-memory and single-fd checks before capturing a full OS process snapshot.
    let deny_ctx = DenyContext {
        allow_trash_contents: action.scope == Scope::Trash,
        allow_media_contents: action.scope == Scope::Media,
        ..DenyContext::default()
    };
    let denied = if action.target.identity.is_symlink() {
        opts.denylist.check_link_entry_with_ctx(&full, deny_ctx)
    } else {
        opts.denylist.check(&full, deny_ctx)
    };
    if let Some(hit) = denied {
        return Outcome::Skipped {
            reason: hit.to_string(),
        };
    }

    // Re-check planned allowed-root identity and reuse the opened fd for case sensitivity.
    let case_sensitive = if let Some(expected_root_id) = expected_root {
        match open_root_no_follow(&action.target.root) {
            Ok(fd) => {
                match fstat_fd(fd.as_fd(), &action.target.root) {
                    Ok(root_stat) if expected_root_id.matches_node(&root_stat.identity) => {}
                    Ok(_) => {
                        return Outcome::Skipped {
                            reason: "allowed root changed since planning".into(),
                        };
                    }
                    Err(err) => {
                        return Outcome::Skipped {
                            reason: err.message,
                        };
                    }
                }
                path::volume_case_sensitive(fd.as_fd())
            }
            Err(err) => {
                return Outcome::Skipped {
                    reason: err.message,
                };
            }
        }
    } else {
        path::path_case_sensitive(&action.target.root)
    };
    if let Some(hit) = opts.config.whitelist.check(&full, case_sensitive) {
        return Outcome::Skipped {
            reason: hit.to_string(),
        };
    }

    if matches!(
        action.scope,
        Scope::Tmp | Scope::Clutter | Scope::Caches | Scope::Orphans | Scope::Trash | Scope::Media
    ) {
        if let Some((_, reason)) = scopes::git_protection(&full) {
            return Outcome::Skipped { reason };
        }
    }

    // Revalidate active process holders (fail closed on probe error/timeout).
    let snap: ProcessSnapshot = match probe.snapshot(true) {
        Ok(s) => s,
        Err(err) => {
            return Outcome::Skipped {
                reason: format!("process recheck failed closed: {err}"),
            };
        }
    };

    if !snap.unreadable_pids().is_empty() {
        return Outcome::Skipped {
            reason: "process inventory incomplete; retry when all holders can be checked".into(),
        };
    }
    let holders = snap.holders_for_target(&full, blocking_exes);
    if !holders.is_empty() {
        let summary = holders
            .iter()
            .take(3)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Outcome::Skipped {
            reason: format!("held by active process: {summary}"),
        };
    }

    if action.scope == Scope::External {
        if let Err(reason) = scopes::external::revalidate(action) {
            return Outcome::Skipped { reason };
        }
    }
    if action.scope == Scope::Orphans {
        if let Err(reason) =
            scopes::orphans::revalidate_with_inventory(action, opts.home, &snap, orphan_inventory)
        {
            return Outcome::Skipped { reason };
        }
    }
    if action.sink == Sink::Trash {
        use crate::safety::trash::{move_to_trash_beneath, resolve_user_trash_dir, TrashOptions};
        return match move_to_trash_beneath(
            &action.target.root,
            &action.target.relative,
            &resolve_user_trash_dir(opts.home),
            &TrashOptions {
                expected_root,
                expected_target: action.target.identity,
                expected_uid: opts.expected_uid,
                reject_symlink_target: true,
                measure_size: true,
                now: SystemTime::now(),
            },
        ) {
            Ok(receipt) => receipt.into_outcome(),
            Err(err) if err.is_skip() => Outcome::Skipped {
                reason: err.message,
            },
            Err(err) => Outcome::Failed {
                error: err.message,
                partial: err.partial,
            },
        };
    }
    if action.sink != Sink::DirectDelete || expected_root.is_none() {
        return Outcome::Skipped {
            reason: "missing direct deletion authority or root identity".into(),
        };
    }
    // Handle symlinks strictly via `unlink_symlink_beneath` (exact identity, never followed).
    if let TargetKind::Symlink { ref link_target } = action.target.kind {
        return match unlink_symlink_beneath(
            &action.target.root,
            &action.target.relative,
            &action.target.identity,
            link_target,
            opts.expected_uid,
        ) {
            Ok(_) => Outcome::Unlinked,
            Err(err) if is_skip_error(err.kind) => Outcome::Skipped {
                reason: err.message,
            },
            Err(err) => Outcome::Failed {
                error: err.message,
                partial: err.partial,
            },
        };
    }

    let deadline = Instant::now().checked_add(action.timeout);
    let timed_out = std::cell::Cell::new(false);
    let cancelled = std::cell::Cell::new(false);

    let root_ref = &action.target.root;
    let wl = &opts.config.whitelist;
    let deny = opts.denylist;
    let path_buf = std::cell::RefCell::new(PathBuf::with_capacity(root_ref.as_os_str().len() + 64));
    let guard = |rel: &Path, is_symlink: bool| -> Option<String> {
        if SignalGuard::received().is_some() {
            cancelled.set(true);
            return Some("cancelled by signal".into());
        }
        if deadline.is_some_and(|dl| Instant::now() >= dl) {
            timed_out.set(true);
            return Some("action timeout exceeded".into());
        }
        let mut child_full = path_buf.borrow_mut();
        child_full.clear();
        child_full.push(root_ref);
        child_full.push(rel);
        if crate::scopes::sensitive_entry(&child_full).is_some() {
            return Some("repository or credential entry".into());
        }
        let denied = if is_symlink {
            deny.check_link_entry_with_ctx(&child_full, deny_ctx)
        } else {
            deny.check(&child_full, deny_ctx)
        };
        if let Some(hit) = denied {
            return Some(hit.to_string());
        }
        if let Some(hit) = wl.check(&child_full, case_sensitive) {
            return Some(hit.to_string());
        }

        None
    };

    let del_opts = DeleteOptions {
        expected_root,
        expected_target: action.target.identity,
        expected_uid: opts.expected_uid,
        guard: Some(&guard),
    };

    match delete_verified_beneath(&action.target.root, &action.target.relative, &del_opts) {
        Ok(report) => Outcome::Removed {
            logical: report.estimate.logical,
            allocated: report.estimate.allocated,
            files: report.estimate.files,
            shared_links: report.estimate.shared_links,
        },
        Err(err) if cancelled.get() => Outcome::Cancelled {
            partial: err.partial,
        },
        Err(err) if timed_out.get() => Outcome::TimedOut {
            partial: err.partial,
        },
        Err(err) if is_skip_error(err.kind) && !err.partial => Outcome::Skipped {
            reason: err.message,
        },
        Err(err) => Outcome::Failed {
            error: err.message,
            partial: err.partial,
        },
    }
}

const fn is_skip_error(kind: PathErrorKind) -> bool {
    matches!(
        kind,
        PathErrorKind::IdentityMismatch
            | PathErrorKind::SymlinkEncountered
            | PathErrorKind::MountCrossing
            | PathErrorKind::OwnershipMismatch
            | PathErrorKind::Protected
    )
}
