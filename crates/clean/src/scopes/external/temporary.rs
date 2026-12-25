use super::*;

#[cfg(any(target_os = "macos", test))]
pub(super) fn push_action(
    state: &mut WalkState<'_, '_, '_>,
    child_rel: PathBuf,
    full: PathBuf,
    stat: EntryStat,
    estimate: SizeEstimate,
    checked_entries: u64,
    observed_depth: usize,
) {
    let temp_id = format!("external-{}", state.next_idx);
    state.next_idx += 1;
    state
        .out
        .expected_roots
        .insert(temp_id.clone(), state.ctx.root_stat.identity);

    state.out.actions.push(Action {
        id: ActionId(temp_id),
        scope: Scope::External,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: state.ctx.root_path.to_path_buf(),
            relative: child_rel,
            identity: stat.identity,
            kind: TargetKind::ExternalMetadata,
        },
        display: full.display().to_string(),
        estimate,
        proof: Proof::CachePath {
            target_id: "external-metadata".into(),
            canonical_path: full.clone(),
        },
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
            Guard::NotDataless { checked_entries },
            Guard::SameFilesystem {
                dev: state.ctx.root_stat.identity.dev,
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
            Guard::TargetSpecific {
                name: VOLUME_GUARD_NAME.into(),
                evidence: state.evidence_json.clone(),
            },
        ],
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: Vec::new(),
        timeout: state.ctx.timeout,
    });
}

#[cfg(any(target_os = "macos", test))]
#[allow(clippy::too_many_arguments)]
pub(super) fn check_temporary_items_subtree(
    root_fd: BorrowedFd<'_>,
    root_path: &Path,
    rel: &Path,
    target_stat: &EntryStat,
    root_dev: u64,
    expected_uid: u32,
    depth: usize,
    max_depth: usize,
    denylist: &Denylist,
    whitelist: &Whitelist,
    case_sensitive: Option<bool>,
    ledger: &mut InodeLedger,
) -> Result<(SizeEstimate, u64), (ExclusionReason, String)> {
    let full = root_path.join(rel);
    if target_stat.identity.dev != root_dev {
        return Err((
            ExclusionReason::MountPoint,
            "`.TemporaryItems` is on a different filesystem from its volume root".into(),
        ));
    }
    if target_stat.is_symlink() {
        return Err((
            ExclusionReason::ProtectedPath,
            "`.TemporaryItems` is a symlink".into(),
        ));
    }
    if target_stat.uid != expected_uid {
        return Err((
            ExclusionReason::NotOwned,
            format!("owned by uid {} (expected {expected_uid})", target_stat.uid),
        ));
    }
    if is_dataless(target_stat) {
        return Err((
            ExclusionReason::Dataless,
            "`.TemporaryItems` is a cloud dataless placeholder".into(),
        ));
    }
    if let Some(hit) = denylist.check(&full, DenyContext::default()) {
        let reason = if hit.label == "cloud-synced root" {
            ExclusionReason::Cloud
        } else {
            ExclusionReason::SystemPath
        };
        return Err((reason, hit.to_string()));
    }
    if let Some(hit) = whitelist.check(&full, case_sensitive) {
        return Err((ExclusionReason::Whitelisted, hit.to_string()));
    }

    let mut estimate = SizeEstimate::default();
    let mut checked_entries = 1u64;

    if target_stat.is_file() {
        ledger.record_entry(
            &mut estimate,
            target_stat.identity.dev,
            target_stat.identity.ino,
            target_stat.identity.size,
            target_stat.allocated_bytes(),
            target_stat.nlink,
        );
        return Ok((estimate, checked_entries));
    }
    if !target_stat.is_dir() {
        return Err((
            ExclusionReason::ProtectedPath,
            "`.TemporaryItems` is not a regular file or directory".into(),
        ));
    }

    let dir_fd = open_dir_beneath_no_follow(root_fd, root_path, rel)
        .map_err(|err| (ExclusionReason::UnknownProbe, err.message))?;
    let opened_stat = fstat_fd(dir_fd.as_fd(), &full)
        .map_err(|err| (ExclusionReason::UnknownProbe, err.message))?;
    if !target_stat.identity.matches_node(&opened_stat.identity) {
        return Err((
            ExclusionReason::UnknownProbe,
            "`.TemporaryItems` changed while opening for inspection".into(),
        ));
    }

    walk_temp_items_fd(
        dir_fd.as_fd(),
        root_path,
        rel,
        root_dev,
        expected_uid,
        depth,
        max_depth,
        denylist,
        whitelist,
        case_sensitive,
        ledger,
        &mut estimate,
        &mut checked_entries,
    )?;

    Ok((estimate, checked_entries))
}

#[cfg(any(target_os = "macos", test))]
#[allow(clippy::too_many_arguments)]
pub(super) fn walk_temp_items_fd(
    dir_fd: BorrowedFd<'_>,
    root_path: &Path,
    rel: &Path,
    root_dev: u64,
    expected_uid: u32,
    depth: usize,
    max_depth: usize,
    denylist: &Denylist,
    whitelist: &Whitelist,
    case_sensitive: Option<bool>,
    ledger: &mut InodeLedger,
    estimate: &mut SizeEstimate,
    checked_entries: &mut u64,
) -> Result<(), (ExclusionReason, String)> {
    if depth >= max_depth {
        return Err((
            ExclusionReason::TooDeep,
            format!("`.TemporaryItems` exceeds maximum depth {max_depth}"),
        ));
    }

    let names = read_dir_names_fd(dir_fd).map_err(|msg| (ExclusionReason::UnknownProbe, msg))?;
    for name_c in names {
        let name_os = OsStr::from_bytes(name_c.as_bytes());
        let name_lossy = name_os.to_string_lossy();
        let child_rel = rel.join(name_os);
        let child_full = root_path.join(&child_rel);

        if is_pruned_dir_name(&name_lossy) || is_protected_apple_double(&name_lossy) {
            return Err((
                ExclusionReason::ProtectedPath,
                format!(
                    "descendant `{}` is a protected name inside `.TemporaryItems`",
                    child_full.display()
                ),
            ));
        }
        let stat = fstatat_nofollow(dir_fd, &name_c, &child_full)
            .map_err(|err| (ExclusionReason::UnknownProbe, err.message))?;
        *checked_entries = checked_entries.saturating_add(1);

        if stat.identity.dev != root_dev {
            return Err((
                ExclusionReason::MountPoint,
                format!(
                    "descendant `{}` crosses mount boundary",
                    child_full.display()
                ),
            ));
        }
        if stat.is_symlink() {
            return Err((
                ExclusionReason::ProtectedPath,
                format!(
                    "descendant `{}` is a symlink inside `.TemporaryItems`",
                    child_full.display()
                ),
            ));
        }
        if let Some(hit) = denylist.check(&child_full, DenyContext::default()) {
            let reason = if hit.label == "cloud-synced root" {
                ExclusionReason::Cloud
            } else {
                ExclusionReason::SystemPath
            };
            return Err((reason, hit.to_string()));
        }
        if let Some(hit) = whitelist.check(&child_full, case_sensitive) {
            return Err((ExclusionReason::Whitelisted, hit.to_string()));
        }

        if stat.uid != expected_uid {
            return Err((
                ExclusionReason::NotOwned,
                format!(
                    "descendant `{}` owned by uid {} (expected {expected_uid})",
                    child_full.display(),
                    stat.uid
                ),
            ));
        }
        if is_dataless(&stat) {
            return Err((
                ExclusionReason::Dataless,
                format!("descendant `{}` is dataless", child_full.display()),
            ));
        }

        if stat.is_dir() {
            let sub_fd = open_dir_nofollow_at(dir_fd, &name_c, &child_full)?;
            let sub_stat = fstat_fd(sub_fd.as_fd(), &child_full)
                .map_err(|err| (ExclusionReason::UnknownProbe, err.message))?;
            if !stat.identity.matches_node(&sub_stat.identity) {
                return Err((
                    ExclusionReason::UnknownProbe,
                    format!(
                        "descendant `{}` changed while opening",
                        child_full.display()
                    ),
                ));
            }
            walk_temp_items_fd(
                sub_fd.as_fd(),
                root_path,
                &child_rel,
                root_dev,
                expected_uid,
                depth + 1,
                max_depth,
                denylist,
                whitelist,
                case_sensitive,
                ledger,
                estimate,
                checked_entries,
            )?;
        } else if stat.is_file() {
            ledger.record_entry(
                estimate,
                stat.identity.dev,
                stat.identity.ino,
                stat.identity.size,
                stat.allocated_bytes(),
                stat.nlink,
            );
        } else {
            return Err((
                ExclusionReason::ProtectedPath,
                format!(
                    "descendant `{}` is a special file inside `.TemporaryItems`",
                    child_full.display()
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn open_dir_nofollow_at(
    parent_fd: BorrowedFd<'_>,
    name: &CStr,
    display: &Path,
) -> Result<OwnedFd, (ExclusionReason, String)> {
    crate::safety::path::open_dir_at_nofollow(parent_fd, name, display).map_err(|err| {
        if err.kind == PathErrorKind::SymlinkEncountered {
            (ExclusionReason::ProtectedPath, err.message)
        } else {
            (ExclusionReason::UnknownProbe, err.message)
        }
    })
}
