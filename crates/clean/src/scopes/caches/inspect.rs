use super::*;

pub(super) fn discover_browser_subtrees(
    root_fd: std::os::fd::BorrowedFd<'_>,
    root_path: &Path,
    out: &mut DiscoveryOutput,
) -> Option<Vec<PathBuf>> {
    let entries = match read_dir_names_fd(root_fd) {
        Ok(names) => names,
        Err(msg) => {
            out.incomplete = true;
            exclude(
                out,
                Scope::Caches,
                root_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                msg,
            );
            return None;
        }
    };

    let mut found = Vec::new();
    for entry in entries {
        let name_os = OsStr::from_bytes(entry.as_bytes());
        let Some(name_str) = name_os.to_str() else {
            continue;
        };

        if BROWSER_CACHE_SUBTREES.contains(&name_str) {
            found.push(PathBuf::from(name_str));
            continue;
        }

        if is_browser_profile_dir(name_str) {
            let profile_rel = PathBuf::from(name_str);
            let profile_fd = match open_dir_beneath_no_follow(root_fd, root_path, &profile_rel) {
                Ok(fd) => fd,
                Err(err) if err.kind == PathErrorKind::SymlinkEncountered => {
                    exclude(
                        out,
                        Scope::Caches,
                        root_path.join(&profile_rel),
                        ExclusionReason::ProtectedPath,
                        "browser profile directory is a symlink",
                    );
                    continue;
                }
                Err(err) if err.kind == PathErrorKind::NotFound => continue,
                Err(err) => {
                    out.incomplete = true;
                    exclude(
                        out,
                        Scope::Caches,
                        root_path.join(&profile_rel),
                        ExclusionReason::UnknownProbe,
                        err.message,
                    );
                    continue;
                }
            };
            match read_dir_names_fd(profile_fd.as_fd()) {
                Ok(sub_entries) => {
                    for sub in sub_entries {
                        let sub_os = OsStr::from_bytes(sub.as_bytes());
                        if let Some(sub_str) = sub_os.to_str() {
                            if BROWSER_CACHE_SUBTREES.contains(&sub_str) {
                                found.push(profile_rel.join(sub_str));
                            }
                        }
                    }
                }
                Err(msg) => {
                    out.incomplete = true;
                    exclude(
                        out,
                        Scope::Caches,
                        root_path.join(&profile_rel),
                        ExclusionReason::UnknownProbe,
                        msg,
                    );
                }
            }
        }
    }
    found.sort();
    found.dedup();
    Some(found)
}

pub(super) fn discover_partition_subtrees(
    root_fd: std::os::fd::BorrowedFd<'_>,
    root_path: &Path,
    prefix: &str,
    leaves: &[&str],
    out: &mut DiscoveryOutput,
) -> Option<Vec<PathBuf>> {
    let entries = match read_dir_names_fd(root_fd) {
        Ok(names) => names,
        Err(msg) => {
            out.incomplete = true;
            exclude(
                out,
                Scope::Caches,
                root_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                msg,
            );
            return None;
        }
    };

    let mut found = Vec::new();
    for entry in entries {
        let name_os = OsStr::from_bytes(entry.as_bytes());
        let Some(name_str) = name_os.to_str() else {
            continue;
        };
        if !name_str.starts_with(prefix) || name_str.len() <= prefix.len() {
            continue;
        }
        let partition_rel = PathBuf::from(name_str);
        let partition_fd = match open_dir_beneath_no_follow(root_fd, root_path, &partition_rel) {
            Ok(fd) => fd,
            Err(err) if err.kind == PathErrorKind::SymlinkEncountered => {
                exclude(
                    out,
                    Scope::Caches,
                    root_path.join(&partition_rel),
                    ExclusionReason::ProtectedPath,
                    "partition directory is a symlink",
                );
                continue;
            }
            Err(err) if err.kind == PathErrorKind::NotFound => continue,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    out,
                    Scope::Caches,
                    root_path.join(&partition_rel),
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };
        match read_dir_names_fd(partition_fd.as_fd()) {
            Ok(sub_entries) => {
                for sub in sub_entries {
                    let sub_os = OsStr::from_bytes(sub.as_bytes());
                    if let Some(sub_str) = sub_os.to_str() {
                        if leaves.contains(&sub_str) {
                            found.push(partition_rel.join(sub_str));
                        }
                    }
                }
            }
            Err(msg) => {
                out.incomplete = true;
                exclude(
                    out,
                    Scope::Caches,
                    root_path.join(&partition_rel),
                    ExclusionReason::UnknownProbe,
                    msg,
                );
            }
        }
    }
    found.sort();
    found.dedup();
    Some(found)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn inspect_candidate(
    ctx: &CacheDiscoveryContext<'_>,
    spec: &'static CacheTargetSpec,
    canonical_root: &Path,
    root_fd: std::os::fd::BorrowedFd<'_>,
    root_stat: &crate::safety::path::EntryStat,
    case_sensitive: Option<bool>,
    rel: &Path,
    ledger: &mut InodeLedger,
    seen_nodes: &mut BTreeSet<(u64, u64)>,
    next_idx: &mut usize,
    out: &mut DiscoveryOutput,
) {
    let full = canonical_root.join(rel);
    let lexical = spec.allowed_root(ctx.home).join(rel);

    let target_ref_check = TargetRef {
        root: canonical_root.to_path_buf(),
        relative: rel.to_path_buf(),
        identity: root_stat.identity,
        kind: TargetKind::Directory,
    };
    if !target_ref_check.is_strictly_beneath_root() {
        exclude(
            out,
            Scope::Caches,
            full,
            ExclusionReason::ProtectedPath,
            "target is not strictly beneath its allowed root",
        );
        return;
    }

    let Ok(leaf_c) = CString::new(rel.as_os_str().as_bytes()) else {
        exclude(
            out,
            Scope::Caches,
            full,
            ExclusionReason::ProtectedPath,
            "target name contains interior NUL byte",
        );
        return;
    };

    // For multi-component browser subtrees (`Default/Cache`), open parent without following symlinks.
    let (stat, target_kind) = if rel.components().count() == 1 {
        let stat = match fstatat_nofollow(root_fd, &leaf_c, &full) {
            Ok(s) => s,
            Err(err) => {
                if err.kind == crate::safety::path::PathErrorKind::NotFound {
                    return;
                }
                out.incomplete = true;
                exclude(
                    out,
                    Scope::Caches,
                    full,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                return;
            }
        };
        (
            stat.clone(),
            if stat.is_dir() && !stat.is_symlink() {
                TargetKind::Directory
            } else if stat.is_symlink() {
                exclude(
                    out,
                    Scope::Caches,
                    full,
                    ExclusionReason::ProtectedPath,
                    "refused to follow or delete symlinked cache target",
                );
                return;
            } else {
                TargetKind::RegularFile
            },
        )
    } else {
        let Some(parent_rel) = rel.parent() else {
            return;
        };
        let Some(leaf_name) = rel.file_name() else {
            return;
        };
        let Ok(leaf_name_c) = CString::new(leaf_name.as_bytes()) else {
            return;
        };
        let parent_fd = match open_dir_beneath_no_follow(root_fd, canonical_root, parent_rel) {
            Ok(fd) => fd,
            Err(err) => {
                if err.kind != crate::safety::path::PathErrorKind::SymlinkEncountered {
                    out.incomplete = true;
                }
                exclude(
                    out,
                    Scope::Caches,
                    full,
                    ExclusionReason::ProtectedPath,
                    err.message,
                );
                return;
            }
        };
        let stat = match fstatat_nofollow(parent_fd.as_fd(), &leaf_name_c, &full) {
            Ok(s) => s,
            Err(err) => {
                if err.kind == crate::safety::path::PathErrorKind::NotFound {
                    return;
                }
                out.incomplete = true;
                exclude(
                    out,
                    Scope::Caches,
                    full,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                return;
            }
        };
        if stat.is_symlink() {
            exclude(
                out,
                Scope::Caches,
                full,
                ExclusionReason::ProtectedPath,
                "refused to follow or delete symlinked cache target",
            );
            return;
        }
        (
            stat.clone(),
            if stat.is_dir() {
                TargetKind::Directory
            } else {
                TargetKind::RegularFile
            },
        )
    };

    if (spec.id == "zsh-completions" && !stat.is_file())
        || !spec.allows_direct_child(rel.as_os_str(), stat.is_dir())
    {
        exclude(
            out,
            Scope::Caches,
            full,
            ExclusionReason::ProtectedPath,
            "unexpected cache name or file type",
        );
        return;
    }
    if !seen_nodes.insert((stat.identity.dev, stat.identity.ino)) {
        return;
    }

    // Denylist check (both lexical and physical paths).
    let deny_ctx = DenyContext {
        allow_cloud: false,
        ..DenyContext::default()
    };
    if let Some(hit) = ctx
        .denylist
        .check(&lexical, deny_ctx)
        .or_else(|| ctx.denylist.check(&full, deny_ctx))
    {
        let reason = if hit.label == "cloud-synced root" {
            ExclusionReason::Cloud
        } else {
            ExclusionReason::SystemPath
        };
        exclude(out, Scope::Caches, full, reason, hit.to_string());
        return;
    }

    // Whitelist check on lexical path before descending.
    if let Some(hit) = ctx.whitelist.check(&lexical, case_sensitive) {
        exclude(
            out,
            Scope::Caches,
            full,
            ExclusionReason::Whitelisted,
            hit.to_string(),
        );
        return;
    }

    // Process-holder check (per target; running browser blocks its cache subtree).
    let holders = ctx
        .processes
        .holders_for_target(&full, spec.blocking_exe_names);
    if !holders.is_empty() {
        let summary = holders
            .iter()
            .take(3)
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        exclude(
            out,
            Scope::Caches,
            full,
            ExclusionReason::ActiveProcess,
            format!("{} held by {summary}", spec.label),
        );
        return;
    }

    // Full fd-relative subtree verification (ownership, mount crossing, dataless, whitelist).
    let check = match crate::scopes::check_target_subtree_at(
        Some(root_fd),
        canonical_root,
        rel,
        &stat,
        root_stat.identity.dev,
        ctx.expected_uid,
        ctx.whitelist,
        case_sensitive,
        None,
        ledger,
    ) {
        Ok(c) => c,
        Err(SubtreeReject::Exclusion(reason, detail)) => {
            exclude(out, Scope::Caches, full, reason, detail);
            return;
        }
        Err(SubtreeReject::Io(msg)) => {
            out.incomplete = true;
            out.warnings.push(Warning {
                scope: Some(Scope::Caches),
                code: "cache-read-error".into(),
                message: msg.clone(),
            });
            exclude(out, Scope::Caches, full, ExclusionReason::UnknownProbe, msg);
            return;
        }
    };

    let temp_id = format!("caches-{next_idx}");
    *next_idx += 1;

    out.expected_roots
        .insert(temp_id.clone(), root_stat.identity);
    if !spec.blocking_exe_names.is_empty() {
        out.blocking_exe_names
            .insert(temp_id.clone(), spec.blocking_exe_names.to_vec());
    }

    out.actions.push(Action {
        id: ActionId(temp_id),
        scope: Scope::Caches,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: canonical_root.to_path_buf(),
            relative: rel.to_path_buf(),
            identity: stat.identity,
            kind: target_kind,
        },
        display: format!("{} ({})", spec.label, full.display()),
        estimate: check.estimate,
        proof: Proof::CachePath {
            target_id: spec.id.to_string(),
            canonical_path: full.clone(),
        },
        guards: vec![
            Guard::NotWhitelisted {
                config_fingerprint: ctx.config_fingerprint.to_string(),
            },
            Guard::OwnedByUser {
                uid: ctx.expected_uid,
            },
            Guard::NoProcessHolder {
                snapshot_id: ctx.processes.snapshot_id().to_string(),
            },
            Guard::NotCloud {
                root: canonical_root.to_path_buf(),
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
        timeout: ctx.timeout,
    });
}
