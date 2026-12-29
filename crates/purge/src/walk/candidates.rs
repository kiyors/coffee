use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_candidate(
    root: &EffectiveRoot,
    entry: &'static PurgeTargetEntry,
    child_rel: &Path,
    child_abs: &Path,
    observed_depth: usize,
    uid: u32,
    case_sensitive: Option<bool>,
    deny: &Denylist,
    ctx: &DiscoveryContext<'_>,
    next_id: &mut usize,
    result: &mut DiscoveryResult,
) {
    let push_excl = |result: &mut DiscoveryResult, reason: ExclusionReason, detail: String| {
        result.exclusions.push(Exclusion {
            scope: Scope::Purge,
            path: child_abs.to_path_buf(),
            reason,
            detail: Some(detail),
        });
    };

    // Guard 1: strict containment & depth.
    if observed_depth == 0 || child_rel.as_os_str().is_empty() {
        push_excl(
            result,
            ExclusionReason::ProtectedPath,
            "target equals scan root".into(),
        );
        return;
    }
    if observed_depth > ctx.max_depth {
        push_excl(
            result,
            ExclusionReason::TooDeep,
            format!("depth {observed_depth} exceeds max_depth {}", ctx.max_depth),
        );
        return;
    }

    // Guard 2: whitelist on candidate itself (descendants checked in subtree audit).
    if let Some(hit) = ctx.whitelist.check(child_abs, case_sensitive) {
        push_excl(result, ExclusionReason::Whitelisted, hit.to_string());
        return;
    }

    // Guard 3: manifest/context proof (including node_modules workspace + lockfile + record).
    let manifest_proof = match prove_target(entry, child_abs, &root.physical) {
        Ok(p) => p,
        Err(fail) => {
            push_excl(result, fail.reason, fail.detail);
            return;
        }
    };

    // Guard 4: single-pass fd-relative no-follow subtree audit.
    let deadline = Instant::now().checked_add(ctx.audit_timeout);
    let audit = match audit_candidate_subtree(
        &root.physical,
        child_rel,
        &AuditOptions {
            expected_uid: uid,
            whitelist: ctx.whitelist,
            case_sensitive,
            node_modules_record_mtime_ns: manifest_proof.install_record_mtime_ns,
            pnpm: manifest_proof.manager == "pnpm",
            deadline,
            cancel: ctx.cancel,
        },
    ) {
        Ok(a) => a,
        Err(violation) => {
            let (reason, detail) = map_audit_violation(violation);
            push_excl(result, reason, detail);
            return;
        }
    };

    // Guard 5: empty directories skipped unless --include-empty.
    if audit.estimate.files == 0 && audit.estimate.logical == 0 && !ctx.include_empty {
        push_excl(
            result,
            ExclusionReason::Other {
                message: "empty directory".to_string(),
            },
            "zero-size directory skipped (pass --include-empty to include)".into(),
        );
        return;
    }

    // Guard 6: age check (target root mtime; for node_modules also install record mtime).
    let observed_age_secs = match check_age_ns(audit.target_mtime_ns, ctx.now, ctx.min_age) {
        Ok(secs) => secs,
        Err(msg) => {
            push_excl(result, ExclusionReason::TooYoung, msg);
            return;
        }
    };
    if let Some(rec_ns) = manifest_proof.install_record_mtime_ns {
        if let Err(msg) = check_age_ns(rec_ns, ctx.now, ctx.min_age) {
            push_excl(
                result,
                ExclusionReason::TooYoung,
                format!("node_modules install record {msg}"),
            );
            return;
        }
    }

    // Guard 7: read-only Git guard (no hooks, no prompts, literal pathspec).
    let git_verdict = check_candidate_git(ctx.git_runner, child_abs, ctx.git_timeout, ctx.cancel);
    let (git_repo_root, git_rel, git_ignored) = match git_verdict {
        GitVerdict::OutsideRepo => (None, None, false),
        GitVerdict::Clean {
            repo_root,
            relative_path,
            ignored,
        } => (Some(repo_root), Some(relative_path), ignored),
        GitVerdict::Tracked { repo_root, sample } => {
            push_excl(
                result,
                ExclusionReason::Tracked,
                format!(
                    "tracked file `{sample}` inside repo `{}`",
                    repo_root.display()
                ),
            );
            return;
        }
        GitVerdict::Unknown { reason } => {
            push_excl(result, ExclusionReason::UnknownProbe, reason);
            return;
        }
    };

    // Guard 8: process holder guard (for node_modules, check owning workspace/project too).
    let project_for_probe = manifest_proof
        .workspace_root
        .as_deref()
        .or_else(|| child_abs.parent());
    let proc_snapshot_id = match ctx
        .process_probe
        .holds(child_abs, project_for_probe, entry.name)
    {
        Ok(ProcessVerdict::Clear { snapshot_id }) => snapshot_id,
        Ok(ProcessVerdict::Held(detail)) => {
            push_excl(result, ExclusionReason::ActiveProcess, detail);
            return;
        }
        Ok(ProcessVerdict::Unknown(reason)) => {
            push_excl(result, ExclusionReason::UnknownProbe, reason);
            return;
        }
        Err(reason) => {
            push_excl(result, ExclusionReason::UnknownProbe, reason);
            return;
        }
    };

    // Guard 9: macOS LaunchAgent snapshot guard.
    let launchd_evidence = match ctx.launchd.check_paths(child_abs, project_for_probe) {
        LaunchdVerdict::Clear {
            snapshot_hash,
            checked_plists,
        } => format!("clear ({checked_plists} plists, {snapshot_hash})"),
        LaunchdVerdict::Referenced { plist_path } => {
            push_excl(
                result,
                ExclusionReason::ProtectedPath,
                format!("referenced by LaunchAgent `{}`", plist_path.display()),
            );
            return;
        }
        LaunchdVerdict::Unknown { reason } => {
            push_excl(result, ExclusionReason::UnknownProbe, reason);
            return;
        }
    };

    // Guard 10: record Proof & Guards evidence.
    let proof = if entry.name == "node_modules" {
        Proof::ManifestRecord {
            manager: manifest_proof.manager.clone(),
            manifest: manifest_proof.manifest.clone(),
            lockfile: manifest_proof.lockfile.clone(),
            record: manifest_proof.record.clone(),
        }
    } else if git_ignored {
        Proof::GitIgnored {
            repo_root: git_repo_root.clone().expect("ignored implies repo_root"),
            relative_path: git_rel.expect("ignored implies relative_path"),
        }
    } else {
        Proof::ManifestRecord {
            manager: manifest_proof.manager.clone(),
            manifest: manifest_proof.manifest.clone(),
            lockfile: manifest_proof.lockfile.clone(),
            record: manifest_proof.record.clone(),
        }
    };

    let mut guards = vec![
        Guard::NotWhitelisted {
            config_fingerprint: ctx.config_fingerprint.to_string(),
        },
        Guard::OwnedByUser { uid },
        Guard::NoProcessHolder {
            snapshot_id: proc_snapshot_id,
        },
        Guard::NoNestedRepo {
            scanned_entries: audit.scanned_entries,
        },
        Guard::NoKeyMaterial {
            scanned_entries: audit.scanned_entries,
        },
        Guard::NotDataless {
            checked_entries: audit.scanned_entries,
        },
        Guard::SameFilesystem {
            dev: audit.target_dev,
        },
        Guard::Age {
            min_age_secs: ctx.min_age.as_secs(),
            observed_age_secs,
        },
        Guard::Depth {
            max_depth: ctx.max_depth,
            observed_depth,
        },
        Guard::NotSystemPath {
            lexical_path: root.lexical.join(child_rel),
            physical_path: child_abs.to_path_buf(),
            denylist_version: DENYLIST_VERSION,
        },
        Guard::TargetSpecific {
            name: "launchd".to_string(),
            evidence: launchd_evidence,
        },
        Guard::TargetSpecific {
            name: "manifest".to_string(),
            evidence: format!(
                "{}: {}",
                manifest_proof.manager,
                manifest_proof.manifest.display()
            ),
        },
    ];

    if let Some(repo_root) = git_repo_root {
        guards.push(Guard::NoTrackedContent { repo_root });
    }
    if !root.is_cloud && !deny.is_cloud_path(child_abs) {
        guards.push(Guard::NotCloud {
            root: root.physical.clone(),
        });
    } else {
        guards.push(Guard::TargetSpecific {
            name: "allow-cloud".to_string(),
            evidence: "explicit --allow-cloud enabled for cloud root".to_string(),
        });
    }
    if let Some(ws) = manifest_proof.workspace_root {
        guards.push(Guard::TargetSpecific {
            name: "workspace-root".to_string(),
            evidence: ws.display().to_string(),
        });
    }
    if let Some(note) = manifest_proof.note {
        guards.push(Guard::TargetSpecific {
            name: "context".to_string(),
            evidence: note,
        });
    }

    let id = ActionId(format!("p{}", *next_id));
    *next_id += 1;

    result.actions.push(Action {
        id,
        scope: Scope::Purge,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: root.physical.clone(),
            relative: child_rel.to_path_buf(),
            identity: audit.target_identity,
            kind: TargetKind::Directory,
        },
        display: child_abs.display().to_string(),
        estimate: audit.estimate,
        proof,
        guards,
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: Vec::new(),
        timeout: ctx.action_timeout,
    });
}

fn map_audit_violation(v: AuditViolation) -> (ExclusionReason, String) {
    match v {
        AuditViolation::NotOwned { path, uid } => (
            ExclusionReason::NotOwned,
            format!("`{}` owned by uid {uid}", path.display()),
        ),
        AuditViolation::MountCrossing { path, dev } => (
            ExclusionReason::MountPoint,
            format!("`{}` crosses mount boundary (dev {dev})", path.display()),
        ),
        AuditViolation::NestedRepo { path } => (
            ExclusionReason::NestedRepo,
            format!("nested Git metadata at `{}`", path.display()),
        ),
        AuditViolation::KeyMaterial { path } => (
            ExclusionReason::KeyMaterial,
            format!("key/credential filename at `{}`", path.display()),
        ),
        AuditViolation::AuthoredManifest { path } => (
            ExclusionReason::ProtectedPath,
            format!("authored manifest `{}` inside candidate", path.display()),
        ),
        AuditViolation::Dataless { path } => (
            ExclusionReason::Dataless,
            format!("dataless cloud placeholder at `{}`", path.display()),
        ),
        AuditViolation::Whitelisted { path, detail } => (
            ExclusionReason::Whitelisted,
            format!("`{}`: {detail}", path.display()),
        ),
        AuditViolation::NewerThanInstallRecord { path } => (
            ExclusionReason::TooYoung,
            format!(
                "non-cache file `{}` is newer than node_modules install record",
                path.display()
            ),
        ),
        AuditViolation::SymlinkTarget { path } => (
            ExclusionReason::Other {
                message: "symlink target".to_string(),
            },
            format!("`{}` is a symlink, not a directory", path.display()),
        ),
        AuditViolation::IdentityDrift { path } => (
            ExclusionReason::UnknownProbe,
            format!("`{}` changed during inspection", path.display()),
        ),
        AuditViolation::Timeout => (
            ExclusionReason::UnknownProbe,
            "candidate inspection timed out".to_string(),
        ),
        AuditViolation::Cancelled => (
            ExclusionReason::UnknownProbe,
            "candidate inspection cancelled".to_string(),
        ),
        AuditViolation::Io(msg) => (ExclusionReason::UnknownProbe, msg),
    }
}
