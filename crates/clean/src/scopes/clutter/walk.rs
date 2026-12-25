use super::*;

pub(super) struct WalkState<'a, 'c> {
    pub(super) ctx: &'a ClutterDiscoveryContext<'c>,
    pub(super) root_path: &'a Path,
    pub(super) root_stat: &'a crate::safety::path::EntryStat,
    pub(super) case_sensitive: Option<bool>,
    pub(super) ledger: &'a mut InodeLedger,
    pub(super) seen_entries: &'a mut BTreeSet<(u64, u64)>,
    pub(super) next_idx: &'a mut usize,
    pub(super) out: &'a mut DiscoveryOutput,
}

pub(super) fn walk_dir(
    dir_fd: BorrowedFd<'_>,
    rel_dir: &Path,
    depth: usize,
    state: &mut WalkState<'_, '_>,
) {
    if depth >= state.ctx.max_depth {
        return;
    }

    let names = match read_dir_names_fd(dir_fd) {
        Ok(n) => n,
        Err(msg) => {
            state.out.incomplete = true;
            exclude(
                state.out,
                Scope::Clutter,
                if rel_dir.as_os_str().is_empty() {
                    state.root_path.to_path_buf()
                } else {
                    state.root_path.join(rel_dir)
                },
                ExclusionReason::UnknownProbe,
                msg,
            );
            return;
        }
    };

    for name_c in names {
        let name_os = OsStr::from_bytes(name_c.as_bytes());
        let name_lossy = name_os.to_string_lossy();
        let child_rel = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(name_os)
        } else {
            rel_dir.join(name_os)
        };
        let full = state.root_path.join(&child_rel);

        let stat = match fstatat_nofollow(dir_fd, &name_c, &full) {
            Ok(s) => s,
            Err(err) => {
                exclude(
                    state.out,
                    Scope::Clutter,
                    full,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        // Never cross filesystem mount boundaries during traversal.
        if stat.identity.dev != state.root_stat.identity.dev {
            continue;
        }

        if stat.is_symlink() {
            if is_result_symlink_name(&name_lossy) {
                let link_target = match readlinkat_os(dir_fd, &name_c, &full) {
                    Ok(t) => t,
                    Err(err) => {
                        exclude(
                            state.out,
                            Scope::Clutter,
                            full,
                            ExclusionReason::UnknownProbe,
                            err.message,
                        );
                        continue;
                    }
                };
                if points_into_nix_store(&link_target) {
                    consider_candidate(
                        state,
                        child_rel,
                        full,
                        stat,
                        depth + 1,
                        TargetKind::Symlink { link_target },
                        ActionKind::Unlink,
                        Proof::DanglingLink {
                            link_target: PathBuf::from("/nix/store/..."),
                        },
                    );
                } else {
                    // Plan section 9.10: report non-/nix/store result symlinks without removing them.
                    exclude(
                        state.out,
                        Scope::Clutter,
                        full,
                        ExclusionReason::ProtectedPath,
                        format!(
                            "result symlink points outside /nix/store/ ({})",
                            link_target.display()
                        ),
                    );
                }
            }
            // Never follow directory symlinks.
            continue;
        }

        if stat.is_dir() {
            if is_skippable_dir(&name_lossy) {
                continue;
            }
            if state.ctx.denylist.is_cloud_path_physical(&full) {
                exclude(
                    state.out,
                    Scope::Clutter,
                    full,
                    ExclusionReason::Cloud,
                    "cloud-synced subdirectory skipped",
                );
                continue;
            }
            // Do not descend past directories that match a whitelist prefix only if exact/descendant protected.
            // (We still check every candidate file with full ancestor/descendant whitelist rules.)
            match open_dir_nofollow(dir_fd, &name_c) {
                Ok(sub_fd) => match fstat_fd(sub_fd.as_fd(), &full) {
                    Ok(sub_stat) => {
                        if stat.identity.matches_node(&sub_stat.identity) {
                            walk_dir(sub_fd.as_fd(), &child_rel, depth + 1, state);
                        }
                    }
                    Err(err) => {
                        state.out.incomplete = true;
                        exclude(
                            state.out,
                            Scope::Clutter,
                            full,
                            ExclusionReason::UnknownProbe,
                            err.message,
                        );
                    }
                },
                Err(err) => {
                    state.out.incomplete = true;
                    exclude(
                        state.out,
                        Scope::Clutter,
                        full,
                        ExclusionReason::UnknownProbe,
                        err.to_string(),
                    );
                }
            }
            continue;
        }

        if stat.is_file() && is_clutter_file(&name_lossy) {
            consider_candidate(
                state,
                child_rel,
                full,
                stat,
                depth + 1,
                TargetKind::RegularFile,
                ActionKind::Remove,
                Proof::CachePath {
                    target_id: "project-clutter-file".into(),
                    canonical_path: state.root_path.to_path_buf(),
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn consider_candidate(
    state: &mut WalkState<'_, '_>,
    child_rel: PathBuf,
    full: PathBuf,
    stat: crate::safety::path::EntryStat,
    observed_depth: usize,
    target_kind: TargetKind,
    action_kind: ActionKind,
    proof: Proof,
) {
    if !state
        .seen_entries
        .insert((stat.identity.dev, stat.identity.ino))
    {
        return;
    }

    if stat.uid != state.ctx.expected_uid {
        exclude(
            state.out,
            Scope::Clutter,
            full,
            ExclusionReason::NotOwned,
            format!(
                "owned by uid {} (expected {})",
                stat.uid, state.ctx.expected_uid
            ),
        );
        return;
    }

    if is_dataless(&stat) {
        exclude(
            state.out,
            Scope::Clutter,
            full,
            ExclusionReason::Dataless,
            "file is a cloud dataless placeholder",
        );
        return;
    }

    let deny_ctx = DenyContext {
        allow_cloud: false,
        ..DenyContext::default()
    };
    let denied = if matches!(target_kind, TargetKind::Symlink { .. }) {
        state.ctx.denylist.check_link_entry(&full)
    } else {
        state.ctx.denylist.check(&full, deny_ctx)
    };
    if let Some(hit) = denied {
        let reason = if hit.label == "cloud-synced root" {
            ExclusionReason::Cloud
        } else {
            ExclusionReason::SystemPath
        };
        exclude(state.out, Scope::Clutter, full, reason, hit.to_string());
        return;
    }

    if let Some(hit) = state.ctx.whitelist.check(&full, state.case_sensitive) {
        exclude(
            state.out,
            Scope::Clutter,
            full,
            ExclusionReason::Whitelisted,
            hit.to_string(),
        );
        return;
    }

    if let Some((reason, detail)) = crate::scopes::git_protection(&full) {
        exclude(state.out, Scope::Clutter, full, reason, detail);
        return;
    }
    let holders = state.ctx.processes.holders_for_path(&full);
    if !holders.is_empty() {
        let summary = holders
            .iter()
            .take(3)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        exclude(
            state.out,
            Scope::Clutter,
            full,
            ExclusionReason::ActiveProcess,
            format!("held by {summary}"),
        );
        return;
    }

    let mut estimate = crate::accounting::SizeEstimate::default();
    state.ledger.record_entry(
        &mut estimate,
        stat.identity.dev,
        stat.identity.ino,
        stat.identity.size,
        stat.allocated_bytes(),
        stat.nlink,
    );

    let temp_id = format!("clutter-{}", *state.next_idx);
    *state.next_idx += 1;
    state
        .out
        .expected_roots
        .insert(temp_id.clone(), state.root_stat.identity);

    let resolved_proof = match proof {
        Proof::DanglingLink { .. } => {
            if let TargetKind::Symlink { ref link_target } = target_kind {
                Proof::DanglingLink {
                    link_target: link_target.clone(),
                }
            } else {
                proof
            }
        }
        other => match other {
            Proof::CachePath { target_id, .. } => Proof::CachePath {
                target_id,
                canonical_path: full.clone(),
            },
            x => x,
        },
    };

    state.out.actions.push(Action {
        id: ActionId(temp_id),
        scope: Scope::Clutter,
        kind: action_kind,
        target: TargetRef {
            root: state.root_path.to_path_buf(),
            relative: child_rel,
            identity: stat.identity,
            kind: target_kind,
        },
        display: full.display().to_string(),
        estimate,
        proof: resolved_proof,
        guards: vec![
            Guard::NotWhitelisted {
                config_fingerprint: state.ctx.config_fingerprint.to_string(),
            },
            Guard::OwnedByUser {
                uid: state.ctx.expected_uid,
            },
            Guard::NoProcessHolder {
                snapshot_id: state.ctx.processes.snapshot_id().to_string(),
            },
            Guard::NotCloud {
                root: state.root_path.to_path_buf(),
            },
            Guard::NotDataless { checked_entries: 1 },
            Guard::SameFilesystem {
                dev: state.root_stat.identity.dev,
            },
            Guard::Depth {
                max_depth: state.ctx.max_depth,
                observed_depth,
            },
            Guard::NotSystemPath {
                lexical_path: full.clone(),
                physical_path: full,
                denylist_version: DENYLIST_VERSION,
            },
        ],
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: Vec::new(),
        timeout: state.ctx.timeout,
    });
}

fn open_dir_nofollow(parent_fd: BorrowedFd<'_>, name: &CStr) -> Result<OwnedFd, std::io::Error> {
    crate::safety::path::open_dir_nofollow_raw(parent_fd, name)
}
