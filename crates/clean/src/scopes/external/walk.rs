use super::temporary::push_action;
use super::*;

#[cfg(any(target_os = "macos", test))]
pub(super) struct WalkContext<'a> {
    pub(super) root_path: &'a Path,
    pub(super) root_stat: &'a EntryStat,
    pub(super) evidence: &'a VolumeIdentityEvidence,
    pub(super) expected_uid: u32,
    pub(super) config_fingerprint: &'a str,
    pub(super) denylist: &'a Denylist,
    pub(super) whitelist: &'a Whitelist,
    pub(super) processes: &'a ProcessSnapshot,
    pub(super) max_depth: usize,
    pub(super) timeout: Duration,
}

#[cfg(any(target_os = "macos", test))]
pub(super) struct WalkState<'a, 'c, 'r> {
    pub(super) ctx: &'a WalkContext<'c>,
    pub(super) root_fd: BorrowedFd<'r>,
    pub(super) evidence_json: String,
    pub(super) case_sensitive: Option<bool>,
    pub(super) ledger: InodeLedger,
    pub(super) seen_entries: BTreeSet<(u64, u64)>,
    pub(super) next_idx: usize,
    pub(super) out: DiscoveryOutput,
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn walk_volume_metadata(
    root_fd: BorrowedFd<'_>,
    ctx: &WalkContext<'_>,
) -> DiscoveryOutput {
    let evidence_json = match serde_json::to_string(ctx.evidence) {
        Ok(s) => s,
        Err(err) => {
            let mut out = DiscoveryOutput {
                incomplete: true,
                ..Default::default()
            };
            exclude(
                &mut out,
                Scope::External,
                ctx.root_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                format!("failed to encode volume guard evidence: {err}"),
            );
            return out;
        }
    };

    let mut state = WalkState {
        ctx,
        root_fd,
        evidence_json,
        case_sensitive: volume_case_sensitive(root_fd),
        ledger: InodeLedger::new(),
        seen_entries: BTreeSet::new(),
        next_idx: 1,
        out: DiscoveryOutput::default(),
    };

    walk_dir_fd(root_fd, Path::new(""), 0, &mut state);
    state.out
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn walk_dir_fd(
    dir_fd: BorrowedFd<'_>,
    rel_dir: &Path,
    depth: usize,
    state: &mut WalkState<'_, '_, '_>,
) {
    if depth >= state.ctx.max_depth {
        state.out.incomplete = true;
        let display = if rel_dir.as_os_str().is_empty() {
            state.ctx.root_path.to_path_buf()
        } else {
            state.ctx.root_path.join(rel_dir)
        };
        exclude(
            &mut state.out,
            Scope::External,
            display,
            ExclusionReason::TooDeep,
            format!(
                "directory exceeds external scan max depth ({})",
                state.ctx.max_depth
            ),
        );
        return;
    }

    let names = match read_dir_names_fd(dir_fd) {
        Ok(n) => n,
        Err(msg) => {
            state.out.incomplete = true;
            let display = if rel_dir.as_os_str().is_empty() {
                state.ctx.root_path.to_path_buf()
            } else {
                state.ctx.root_path.join(rel_dir)
            };
            exclude(
                &mut state.out,
                Scope::External,
                display,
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
        let full = state.ctx.root_path.join(&child_rel);

        let stat = match fstatat_nofollow(dir_fd, &name_c, &full) {
            Ok(s) => s,
            Err(err) => {
                state.out.incomplete = true;
                exclude(
                    &mut state.out,
                    Scope::External,
                    full,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        // Never cross filesystem mount boundaries during traversal.
        if stat.identity.dev != state.ctx.root_stat.identity.dev {
            exclude(
                &mut state.out,
                Scope::External,
                full,
                ExclusionReason::MountPoint,
                "entry is on a different filesystem from the validated volume root",
            );
            continue;
        }

        // Always prune system and recoverable-data directories (e.g. `.Trashes`).
        if is_pruned_dir_name(&name_lossy) {
            exclude(
                &mut state.out,
                Scope::External,
                full,
                ExclusionReason::ProtectedPath,
                "pruned protected volume directory or trash root",
            );
            continue;
        }

        // Never follow or remove symlinks.
        if stat.is_symlink() {
            if is_removable_metadata_name(&name_lossy) {
                exclude(
                    &mut state.out,
                    Scope::External,
                    full,
                    ExclusionReason::ProtectedPath,
                    "refused to follow or remove symlink with metadata name",
                );
            }
            continue;
        }

        // `.TemporaryItems` may be a directory or regular file; validate the whole subtree.
        if name_lossy == ".TemporaryItems" {
            if stat.is_dir() || stat.is_file() {
                consider_temporary_items(state, child_rel, full, stat, depth + 1);
            } else {
                exclude(
                    &mut state.out,
                    Scope::External,
                    full,
                    ExclusionReason::ProtectedPath,
                    "refused special file named `.TemporaryItems`",
                );
            }
            continue;
        }

        if is_protected_apple_double(&name_lossy) {
            exclude(
                &mut state.out,
                Scope::External,
                full,
                ExclusionReason::ProtectedPath,
                "refused AppleDouble sidecar for a protected system/trash entry",
            );
            continue;
        }

        if stat.is_dir() {
            // Never descend into `.DS_Store` or `._*` directories (files only).
            if is_removable_metadata_file_name(&name_lossy) {
                exclude(
                    &mut state.out,
                    Scope::External,
                    full,
                    ExclusionReason::ProtectedPath,
                    "refused directory with metadata file name (expected regular file)",
                );
                continue;
            }
            if let Some(hit) = state.ctx.denylist.check(&full, DenyContext::default()) {
                let reason = if hit.label == "cloud-synced root" {
                    ExclusionReason::Cloud
                } else {
                    ExclusionReason::SystemPath
                };
                exclude(
                    &mut state.out,
                    Scope::External,
                    full,
                    reason,
                    hit.to_string(),
                );
                continue;
            }
            // Skip descending only on Exact / DescendantOfProtected whitelist matches;
            // AncestorOfProtected must still descend so unprotected siblings can be found.
            if let Some(hit) = state.ctx.whitelist.check(&full, state.case_sensitive) {
                if matches!(
                    hit.kind,
                    WhitelistHitKind::Exact | WhitelistHitKind::DescendantOfProtected
                ) {
                    exclude(
                        &mut state.out,
                        Scope::External,
                        full,
                        ExclusionReason::Whitelisted,
                        hit.to_string(),
                    );
                    continue;
                }
            }
            match open_dir_nofollow_at(dir_fd, &name_c, &full) {
                Ok(sub_fd) => match fstat_fd(sub_fd.as_fd(), &full) {
                    Ok(sub_stat) if stat.identity.matches_node(&sub_stat.identity) => {
                        walk_dir_fd(sub_fd.as_fd(), &child_rel, depth + 1, state);
                    }
                    Ok(_) => {
                        state.out.incomplete = true;
                        exclude(
                            &mut state.out,
                            Scope::External,
                            full,
                            ExclusionReason::UnknownProbe,
                            "directory changed while opening for inspection",
                        );
                    }
                    Err(err) => {
                        state.out.incomplete = true;
                        exclude(
                            &mut state.out,
                            Scope::External,
                            full,
                            ExclusionReason::UnknownProbe,
                            err.message,
                        );
                    }
                },
                Err((reason, msg)) => {
                    if reason == ExclusionReason::UnknownProbe {
                        state.out.incomplete = true;
                    }
                    exclude(&mut state.out, Scope::External, full, reason, msg);
                }
            }
            continue;
        }

        if stat.is_file() && is_removable_metadata_file_name(&name_lossy) {
            consider_metadata_file(state, child_rel, full, stat, depth + 1);
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn consider_metadata_file(
    state: &mut WalkState<'_, '_, '_>,
    child_rel: PathBuf,
    full: PathBuf,
    stat: EntryStat,
    observed_depth: usize,
) {
    if stat.uid != state.ctx.expected_uid {
        exclude(
            &mut state.out,
            Scope::External,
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
            &mut state.out,
            Scope::External,
            full,
            ExclusionReason::Dataless,
            "file is a cloud dataless placeholder",
        );
        return;
    }

    if let Some(hit) = state.ctx.denylist.check(&full, DenyContext::default()) {
        let reason = if hit.label == "cloud-synced root" {
            ExclusionReason::Cloud
        } else {
            ExclusionReason::SystemPath
        };
        exclude(
            &mut state.out,
            Scope::External,
            full,
            reason,
            hit.to_string(),
        );
        return;
    }

    if let Some(hit) = state.ctx.whitelist.check(&full, state.case_sensitive) {
        exclude(
            &mut state.out,
            Scope::External,
            full,
            ExclusionReason::Whitelisted,
            hit.to_string(),
        );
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
            &mut state.out,
            Scope::External,
            full,
            ExclusionReason::ActiveProcess,
            format!("held by {summary}"),
        );
        return;
    }

    if !state
        .seen_entries
        .insert((stat.identity.dev, stat.identity.ino))
    {
        return;
    }

    let mut estimate = SizeEstimate::default();
    state.ledger.record_entry(
        &mut estimate,
        stat.identity.dev,
        stat.identity.ino,
        stat.identity.size,
        stat.allocated_bytes(),
        stat.nlink,
    );

    push_action(state, child_rel, full, stat, estimate, 1, observed_depth);
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn consider_temporary_items(
    state: &mut WalkState<'_, '_, '_>,
    child_rel: PathBuf,
    full: PathBuf,
    stat: EntryStat,
    observed_depth: usize,
) {
    if !state
        .seen_entries
        .insert((stat.identity.dev, stat.identity.ino))
    {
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
            &mut state.out,
            Scope::External,
            full,
            ExclusionReason::ActiveProcess,
            format!("held by {summary}"),
        );
        return;
    }

    let mut temp_ledger = InodeLedger::new();
    match check_temporary_items_subtree(
        state.root_fd,
        state.ctx.root_path,
        &child_rel,
        &stat,
        state.ctx.root_stat.identity.dev,
        state.ctx.expected_uid,
        observed_depth,
        state.ctx.max_depth,
        state.ctx.denylist,
        state.ctx.whitelist,
        state.case_sensitive,
        &mut temp_ledger,
    ) {
        Ok((estimate, checked_entries)) => {
            push_action(
                state,
                child_rel,
                full,
                stat,
                estimate,
                checked_entries,
                observed_depth,
            );
        }
        Err((reason, msg)) => {
            if reason == ExclusionReason::UnknownProbe {
                state.out.incomplete = true;
            }
            exclude(&mut state.out, Scope::External, full, reason, msg);
        }
    }
}
