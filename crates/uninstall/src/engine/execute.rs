use super::*;

/// Execution context for running a sealed uninstall plan.
pub struct UninstallExecuteInput<'a> {
    pub home: &'a Path,
    pub expected_uid: u32,
    pub config: &'a ConfigSnapshot,
    pub denylist: &'a Denylist,
    pub inventory_provider: &'a dyn AppInventoryProvider,
    pub cask_runner: &'a dyn CaskRunner,
    pub trash_dir: &'a Path,
    pub now: SystemTime,
}

/// Execute a sealed uninstall plan sequentially in deterministic dependency order.
pub fn execute_uninstall_plan(
    built: &BuiltUninstallPlan,
    input: &UninstallExecuteInput<'_>,
    process_probe: &mut dyn ProcessProbe,
    cancel: Option<&AtomicBool>,
) -> Result<BTreeMap<ActionId, Outcome>, PlanError> {
    execute_with_progress(
        &mut clean::engine::ProgressSink::disabled(),
        built,
        input,
        process_probe,
        cancel,
    )
}

pub(crate) fn execute_with_progress(
    progress: &mut clean::engine::ProgressSink,
    built: &BuiltUninstallPlan,
    input: &UninstallExecuteInput<'_>,
    process_probe: &mut dyn ProcessProbe,
    cancel: Option<&AtomicBool>,
) -> Result<BTreeMap<ActionId, Outcome>, PlanError> {
    built.plan.validate()?;
    let order = built.plan.execution_order()?;
    let mut outcomes = BTreeMap::new();

    if built.plan.policy.dry_run {
        return Err(PlanError {
            message: "coffee: cannot execute a dry-run uninstall plan; rerun to confirm".into(),
        });
    }
    let total = order.len() as u64;
    for (step, idx) in order.into_iter().enumerate() {
        let action = &built.plan.actions[idx];
        let task_id = step as u64 + 1;
        let record_early = |progress: &mut clean::engine::ProgressSink,
                            outcomes: &mut BTreeMap<ActionId, Outcome>,
                            outcome: Outcome| {
            progress.task_started(task_id, &action.display, task_id, total);
            progress.task_finished(task_id, &outcome);
            outcomes.insert(action.id.clone(), outcome);
        };

        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || SignalGuard::received().is_some()
        {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Cancelled { partial: false },
            );
            continue;
        }

        // Dependencies must succeed first (e.g. app bundle before data / LaunchAgents).
        if let Some(reason) = built.plan.blocked_by_dependency(action, &outcomes) {
            record_early(progress, &mut outcomes, Outcome::Skipped { reason });
            continue;
        }

        // Config fingerprint drift check before every action.
        if let Err(err) = input.config.verify_unchanged(input.home) {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Skipped {
                    reason: err.message,
                },
            );
            continue;
        }

        let Some(meta) = built.meta.get(&action.id) else {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Failed {
                    error: format!(
                        "coffee: internal error: missing sidecar metadata for `{}`",
                        action.id
                    ),
                    partial: false,
                },
            );
            continue;
        };

        // Revalidate process state before every action.
        let proc_snap = match process_probe.snapshot(true) {
            Ok(snap) => snap,
            Err(err) => {
                record_early(
                    progress,
                    &mut outcomes,
                    Outcome::Skipped {
                        reason: err.message,
                    },
                );
                continue;
            }
        };
        if !proc_snap.unreadable_pids().is_empty() {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Skipped {
                    reason: "process probe incomplete during execution revalidation".to_string(),
                },
            );
            continue;
        }

        let target_app = match meta {
            UninstallActionMeta::AppBundle { app, .. }
            | UninstallActionMeta::AppData { app, .. } => app,
        };
        let running = running_holders_for_app(target_app, &proc_snap);
        if !running.is_empty() {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Skipped {
                    reason: format!("app is running: {}", running.join("; ")),
                },
            );
            continue;
        }

        let full_path = action.target.full_path();
        if !proc_snap.holders_for_path(&full_path).is_empty() {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Skipped {
                    reason: "target is in use".into(),
                },
            );
            continue;
        }
        if let UninstallActionMeta::AppBundle {
            app,
            root_identity,
            cask_token,
        } = meta
        {
            let fresh =
                probe_installed_casks(input.cask_runner, DEFAULT_BREW_PROBE_TIMEOUT, cancel);
            let ambiguous = match &fresh {
                CaskInventory::Available(items) => {
                    items
                        .iter()
                        .filter(|c| {
                            c.app_bundles.iter().any(|name| {
                                app.path
                                    .file_name()
                                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
                            })
                        })
                        .count()
                        != usize::from(cask_token.is_some())
                }
                _ => false,
            };
            let changed = ambiguous
                || matches!(fresh, CaskInventory::ProbeFailed { .. })
                || fresh
                    .find_cask_for_app(app)
                    .is_some_and(|c| c.app_bundles.len() != 1)
                || fresh.find_cask_for_app(app).map(|c| &c.token) != cask_token.as_ref()
                || !capture_identity(&app.root)
                    .is_ok_and(|st| root_identity.matches_node(&st.identity))
                || !capture_identity(&app.path)
                    .is_ok_and(|st| app.identity.matches_exact(&st.identity));
            if changed {
                record_early(
                    progress,
                    &mut outcomes,
                    Outcome::Skipped {
                        reason: "app identity or Homebrew ownership changed; rerun discovery"
                            .into(),
                    },
                );
                continue;
            }
        }
        let deny_ctx = DenyContext {
            allow_app_bundle: matches!(meta, UninstallActionMeta::AppBundle { .. }),
            ..DenyContext::default()
        };
        if let Some(hit) = input.denylist.check(&full_path, deny_ctx) {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Skipped {
                    reason: hit.to_string(),
                },
            );
            continue;
        }
        let case_sensitive = path_case_sensitive(&action.target.root);
        if let Some(hit) = input.config.whitelist.check(&full_path, case_sensitive) {
            record_early(
                progress,
                &mut outcomes,
                Outcome::Skipped {
                    reason: hit.to_string(),
                },
            );
            continue;
        }

        // Revalidate LaunchAgent drift and family/sibling/replacement/incomplete-inventory guard
        // right before ANY data or LaunchAgent action.
        if let UninstallActionMeta::AppData {
            app,
            launchd_snapshot,
            explicit_holdback,
            ..
        } = meta
        {
            if let Some(ref snap) = launchd_snapshot {
                if let Err(reason) = snap.verify_unchanged() {
                    record_early(progress, &mut outcomes, Outcome::Skipped { reason });
                    continue;
                }
            }

            if launchd_snapshot.is_none()
                && !discover_app_data(input.home, app, DataMode::WithData)
                    .rows
                    .iter()
                    .any(|row| {
                        (row.selected || (*explicit_holdback && row.class == DataClass::Holdback))
                            && row.path == full_path
                            && row.identity == action.target.identity
                    })
            {
                record_early(
                    progress,
                    &mut outcomes,
                    Outcome::Skipped {
                        reason: "owned data or its metadata changed since discovery".into(),
                    },
                );
                continue;
            }
            // A sibling still present is a surviving owner even if it was selected.
            let fresh_inv = input.inventory_provider.scan();
            if let FamilyGuardVerdict::Hold { detail, .. } = evaluate_family_guard(
                app,
                &fresh_inv,
                false, // app bundle already ran; reappearance is a hold!
                &[],
            ) {
                record_early(progress, &mut outcomes, Outcome::Skipped { reason: detail });
                continue;
            }
        }

        progress.task_started(task_id, &action.display, task_id, total);
        let outcome = match (&action.sink, meta) {
            (
                Sink::OwnerCommand { .. },
                UninstallActionMeta::AppBundle {
                    cask_token: Some(token),
                    ..
                },
            ) => match execute_cask_uninstall(
                input.cask_runner,
                token,
                action.timeout,
                DEFAULT_BREW_PROBE_TIMEOUT,
                cancel,
            ) {
                Ok(detail) => Outcome::OwnerCompleted {
                    reported_bytes: None,
                    detail,
                },
                Err(msg) if msg == "cancelled" => Outcome::Cancelled { partial: false },
                Err(error) => Outcome::Failed {
                    error,
                    partial: false,
                },
            },
            (Sink::Trash, meta) => {
                let root_id = match meta {
                    UninstallActionMeta::AppBundle { root_identity, .. }
                    | UninstallActionMeta::AppData { root_identity, .. } => Some(*root_identity),
                };
                match move_to_trash_beneath(
                    &action.target.root,
                    &action.target.relative,
                    input.trash_dir,
                    &TrashOptions {
                        expected_root: root_id,
                        expected_target: action.target.identity,
                        expected_uid: input.expected_uid,
                        reject_symlink_target: true,
                        measure_size: !action.estimate.unknown,
                        now: input.now,
                    },
                ) {
                    Ok(receipt) => receipt.into_outcome(),
                    Err(err) => {
                        if err.is_skip() {
                            Outcome::Skipped {
                                reason: err.message,
                            }
                        } else {
                            Outcome::Failed {
                                error: err.message,
                                partial: err.partial,
                            }
                        }
                    }
                }
            }
            (Sink::DirectDelete, meta) => {
                let root_id = match meta {
                    UninstallActionMeta::AppBundle { root_identity, .. }
                    | UninstallActionMeta::AppData { root_identity, .. } => Some(*root_identity),
                };
                let deny_ref = input.denylist;
                let wl_ref = &input.config.whitelist;
                let root_ref = &action.target.root;
                let deadline = std::time::Instant::now().checked_add(action.timeout);
                let guard = |rel: &Path, is_symlink: bool| -> Option<String> {
                    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
                        || SignalGuard::received().is_some()
                    {
                        return Some("uninstall cancelled".to_string());
                    }
                    if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                        return Some("uninstall action timed out".into());
                    }
                    let full = root_ref.join(rel);
                    let denied = if is_symlink {
                        deny_ref.check_link_entry_with_ctx(&full, deny_ctx)
                    } else {
                        deny_ref.check(&full, deny_ctx)
                    };
                    if let Some(hit) = denied {
                        // A pinned, approved app is removed as a unit. The exception
                        // never permits traversing siblings in /Applications.
                        if !(deny_ctx.allow_app_bundle
                            && hit.label == "applications directory"
                            && rel.starts_with(&action.target.relative))
                        {
                            return Some(hit.to_string());
                        }
                    }
                    if let Some(hit) = wl_ref.check(&full, case_sensitive) {
                        return Some(hit.to_string());
                    }
                    None
                };
                match delete_verified_beneath(
                    &action.target.root,
                    &action.target.relative,
                    &DeleteOptions {
                        expected_root: root_id,
                        expected_target: action.target.identity,
                        expected_uid: input.expected_uid,
                        guard: Some(&guard),
                    },
                ) {
                    Ok(report) => Outcome::Removed {
                        logical: report.estimate.logical,
                        allocated: report.estimate.allocated,
                        files: report.estimate.files,
                        shared_links: report.estimate.shared_links,
                    },
                    Err(err) => {
                        if matches!(
                            err.kind,
                            PathErrorKind::IdentityMismatch
                                | PathErrorKind::SymlinkEncountered
                                | PathErrorKind::MountCrossing
                                | PathErrorKind::OwnershipMismatch
                                | PathErrorKind::Protected
                        ) && !err.partial
                        {
                            Outcome::Skipped {
                                reason: err.message,
                            }
                        } else {
                            Outcome::Failed {
                                error: err.message,
                                partial: err.partial,
                            }
                        }
                    }
                }
            }
            _ => Outcome::Failed {
                error: format!(
                    "coffee: unsupported sink for uninstall action `{}`",
                    action.id
                ),
                partial: false,
            },
        };

        progress.task_finished(task_id, &outcome);
        outcomes.insert(action.id.clone(), outcome);
    }

    clean::accounting::reconcile_outcomes(&built.plan.actions, &mut outcomes);
    Ok(outcomes)
}
