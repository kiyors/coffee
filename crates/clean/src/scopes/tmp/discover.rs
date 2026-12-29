use super::*;

pub fn discover_with(ctx: &TmpDiscoveryContext<'_>) -> DiscoveryOutput {
    let mut out = DiscoveryOutput::default();
    let mut ledger = InodeLedger::new();
    let mut seen_root_nodes: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut seen_root_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut next_idx = 1usize;

    // Always process SharedSystemTmp (`/tmp`) before UserTmpDir (`$TMPDIR`) so if both
    // resolve to the same physical directory, the stricter junk-only rule wins.
    let mut ordered_roots = ctx.roots.clone();
    ordered_roots.sort_by_key(|r| match r.kind {
        TmpRootKind::SharedSystemTmp => 0u8,
        TmpRootKind::UserTmpDir => 1u8,
    });

    for root in &ordered_roots {
        let canonical_root = match std::fs::canonicalize(&root.path) {
            Ok(p) => p,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Tmp,
                    root.path.clone(),
                    ExclusionReason::UnknownProbe,
                    format!("failed to resolve temp root: {err}"),
                );
                continue;
            }
        };

        if !seen_root_paths.insert(canonical_root.clone()) {
            continue;
        }

        let root_fd = match open_root_no_follow(&canonical_root) {
            Ok(fd) => fd,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Tmp,
                    canonical_root,
                    if err.kind == PathErrorKind::SymlinkEncountered {
                        ExclusionReason::ProtectedPath
                    } else {
                        ExclusionReason::UnknownProbe
                    },
                    err.message,
                );
                continue;
            }
        };

        let root_stat = match fstat_fd(root_fd.as_fd(), &canonical_root) {
            Ok(s) => s,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Tmp,
                    canonical_root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };

        // TMPDIR is inherited from the calling shell. A stale or mistaken
        // export must never turn HOME, a source tree or a system root into a
        // temporary directory with permission to remove arbitrary children.
        if root.kind == TmpRootKind::UserTmpDir
            && (root_stat.uid != ctx.expected_uid
                || ctx
                    .denylist
                    .check(&canonical_root, DenyContext::default())
                    .is_some()
                || crate::scopes::git_protection(&canonical_root).is_some())
        {
            exclude(
                &mut out,
                Scope::Tmp,
                canonical_root,
                ExclusionReason::ProtectedPath,
                "unsafe TMPDIR; choose a private temporary directory",
            );
            continue;
        }

        // Deduplicate physical `/tmp` and `/private/tmp` (or identical `$TMPDIR`).
        if !seen_root_nodes.insert((root_stat.identity.dev, root_stat.identity.ino)) {
            continue;
        }

        let case_sensitive = volume_case_sensitive(root_fd.as_fd());
        let names = match read_dir_names_fd(root_fd.as_fd()) {
            Ok(n) => n,
            Err(msg) => {
                out.incomplete = true;
                out.warnings.push(Warning {
                    scope: Some(Scope::Tmp),
                    code: "tmp-read-error".into(),
                    message: msg.clone(),
                });
                exclude(
                    &mut out,
                    Scope::Tmp,
                    canonical_root,
                    ExclusionReason::UnknownProbe,
                    msg,
                );
                continue;
            }
        };

        let cutoff_ns = ctx
            .now
            .checked_sub(ctx.min_age)
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX));

        for name_c in names {
            let name_os = OsStr::from_bytes(name_c.as_bytes());
            let name_lossy = name_os.to_string_lossy();
            let rel = PathBuf::from(name_os);
            let full = canonical_root.join(&rel);
            let lexical = root.path.join(&rel);

            // Classification rules.
            if is_protected(&name_lossy) {
                continue;
            }
            match root.kind {
                TmpRootKind::SharedSystemTmp => {
                    if !is_junk(&name_lossy) {
                        continue;
                    }
                }
                TmpRootKind::UserTmpDir => {
                    if is_lock_name(&name_lossy) {
                        exclude(
                            &mut out,
                            Scope::Tmp,
                            full,
                            ExclusionReason::ProtectedPath,
                            "lock file name in TMPDIR",
                        );
                        continue;
                    }
                }
            }

            let stat = match fstatat_nofollow(root_fd.as_fd(), &name_c, &full) {
                Ok(s) => s,
                Err(err) => {
                    exclude(
                        &mut out,
                        Scope::Tmp,
                        full,
                        ExclusionReason::UnknownProbe,
                        err.message,
                    );
                    continue;
                }
            };

            if stat.is_unlink_protected() {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::ProtectedPath,
                    "protected by OS file flags (sunlnk/immutable)",
                );
                continue;
            }

            if is_socket(&stat) {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::ProtectedPath,
                    "unix socket",
                );
                continue;
            }

            if !stat.is_file() && !stat.is_dir() && !stat.is_symlink() {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::ProtectedPath,
                    "special filesystem entry (FIFO or device)",
                );
                continue;
            }

            if stat.uid != ctx.expected_uid {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::NotOwned,
                    format!("owned by uid {} (expected {})", stat.uid, ctx.expected_uid),
                );
                continue;
            }

            if stat.identity.dev != root_stat.identity.dev {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::MountPoint,
                    "entry is on a different filesystem from temp root",
                );
                continue;
            }

            // Age guard (fail closed if cutoff underflows).
            let Some(cutoff) = cutoff_ns else {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::TooYoung,
                    "min-age exceeds clock epoch",
                );
                continue;
            };
            if stat.identity.mtime_ns > cutoff {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::TooYoung,
                    format!("newer than {}s age guard", ctx.min_age.as_secs()),
                );
                continue;
            }

            let now_ns = ctx
                .now
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX))
                .unwrap_or(0);
            let observed_age_secs =
                u64::try_from((now_ns.saturating_sub(stat.identity.mtime_ns)) / 1_000_000_000)
                    .unwrap_or(0);

            // Denylist check.
            let deny_ctx = DenyContext {
                allow_cloud: false,
                ..DenyContext::default()
            };
            if let Some(hit) = ctx
                .denylist
                .check(&lexical, deny_ctx)
                .or_else(|| ctx.denylist.check(&full, deny_ctx))
            {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::SystemPath,
                    hit.to_string(),
                );
                continue;
            }

            // Whitelist check on lexical and physical paths.
            if let Some(hit) = ctx
                .whitelist
                .check(&lexical, case_sensitive)
                .or_else(|| ctx.whitelist.check(&full, case_sensitive))
            {
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::Whitelisted,
                    hit.to_string(),
                );
                continue;
            }

            // Process-holder check (check both lexical and canonical path in one pass).
            let holders = if lexical != full {
                ctx.processes.holders_for_paths(&[&full, &lexical])
            } else {
                ctx.processes.holders_for_path(&full)
            };
            if !holders.is_empty() {
                let summary = holders
                    .iter()
                    .take(3)
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                exclude(
                    &mut out,
                    Scope::Tmp,
                    full,
                    ExclusionReason::ActiveProcess,
                    format!("held by {summary}"),
                );
                continue;
            }

            let target_kind = if stat.is_symlink() {
                match readlinkat_os(root_fd.as_fd(), &name_c, &full) {
                    Ok(link_target) => TargetKind::Symlink { link_target },
                    Err(err) => {
                        exclude(
                            &mut out,
                            Scope::Tmp,
                            full,
                            ExclusionReason::UnknownProbe,
                            err.message,
                        );
                        continue;
                    }
                }
            } else if stat.is_dir() {
                TargetKind::Directory
            } else {
                TargetKind::RegularFile
            };

            let check = match crate::scopes::check_target_subtree_at(
                Some(root_fd.as_fd()),
                &canonical_root,
                &rel,
                &stat,
                root_stat.identity.dev,
                ctx.expected_uid,
                ctx.whitelist,
                case_sensitive,
                Some(cutoff),
                &mut ledger,
            ) {
                Ok(c) => c,
                Err(SubtreeReject::Exclusion(reason, detail)) => {
                    exclude(&mut out, Scope::Tmp, full, reason, detail);
                    continue;
                }
                Err(SubtreeReject::Io(msg)) => {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Tmp,
                        full,
                        ExclusionReason::UnknownProbe,
                        msg,
                    );
                    continue;
                }
            };

            let temp_id = format!("tmp-{next_idx}");
            next_idx += 1;
            out.expected_roots
                .insert(temp_id.clone(), root_stat.identity);

            let proof = match root.kind {
                TmpRootKind::SharedSystemTmp => Proof::CachePath {
                    target_id: "tmp-known-junk".into(),
                    canonical_path: full.clone(),
                },
                TmpRootKind::UserTmpDir => Proof::CachePath {
                    target_id: "tmpdir-stale-entry".into(),
                    canonical_path: full.clone(),
                },
            };

            let action_kind = if stat.is_symlink() {
                ActionKind::Unlink
            } else {
                ActionKind::Remove
            };

            out.actions.push(Action {
                id: ActionId(temp_id),
                scope: Scope::Tmp,
                kind: action_kind,
                target: TargetRef {
                    root: canonical_root.clone(),
                    relative: rel,
                    identity: stat.identity,
                    kind: target_kind,
                },
                display: full.display().to_string(),
                estimate: check.estimate,
                proof,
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
                    Guard::NotDataless {
                        checked_entries: check.checked_entries,
                    },
                    Guard::SameFilesystem {
                        dev: root_stat.identity.dev,
                    },
                    Guard::Age {
                        min_age_secs: ctx.min_age.as_secs(),
                        observed_age_secs,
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
    }

    out
}
