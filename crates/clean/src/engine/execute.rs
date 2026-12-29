use super::action::execute_single_action;
use super::helper::execute_helper_batch;
use super::*;
use crate::accounting::sample_plan_volumes;

/// Complete result returned by [`execute_plan`].
#[derive(Debug)]
pub struct ExecutionResult {
    pub exit_code: CleanExitCode,
    pub status: RunStatusKind,
    pub outcomes: BTreeMap<ActionId, Outcome>,
    pub accounting: AccountingSummary,
}

/// Options governing execution of an already-sealed [`BuiltPlan`].
pub struct ExecuteOptions<'a> {
    pub home: &'a Path,
    pub expected_uid: u32,
    pub config: &'a ConfigSnapshot,
    pub denylist: &'a Denylist,
    pub sample_volumes: bool,
    pub helper_client: Option<&'a dyn NixHelperClient>,
}

pub(super) struct HelperBatchResult {
    pub(super) outcomes: BTreeMap<ActionId, Outcome>,
    pub(super) status: HelperStatus,
}

/// Execute a sealed [`BuiltPlan`] sequentially in deterministic dependency order.
///
/// Revalidates the config fingerprint before starting, and revalidates process
/// holders, whitelist, denylist, dataless flag, root identity, and target
/// identity before every action.
pub fn execute_plan(
    built: &BuiltPlan,
    opts: &ExecuteOptions<'_>,
    probe: &mut dyn ProcessProbe,
    progress: &mut ProgressSink,
) -> Result<ExecutionResult, (CleanExitCode, String)> {
    execute_batch(built, opts, probe, progress, 0)
}

pub(super) fn execute_batch(
    built: &BuiltPlan,
    opts: &ExecuteOptions<'_>,
    probe: &mut dyn ProcessProbe,
    progress: &mut ProgressSink,
    offset: u64,
) -> Result<ExecutionResult, (CleanExitCode, String)> {
    if built.plan.policy.dry_run {
        return Err((
            CleanExitCode::Refused,
            "coffee: cannot execute a dry-run plan; rerun without --dry-run to confirm".into(),
        ));
    }
    let order = built
        .plan
        .validate_and_order()
        .map_err(|err| (CleanExitCode::Refused, err.message))?;
    // Refuse execution immediately if config or whitelist drifted since planning.
    if let Err(err) = opts.config.verify_unchanged(opts.home) {
        return Err((CleanExitCode::Refused, err.message));
    }

    let before_samples = if opts.sample_volumes {
        sample_plan_volumes(&built.plan)
    } else {
        Vec::new()
    };

    let mut outcomes: BTreeMap<ActionId, Outcome> = BTreeMap::new();
    let mut orphan_inventory: Option<crate::apps::inventory::AppInventory> = None;
    let mut has_error = built.discovery_incomplete;
    let mut interrupted: Option<CleanExitCode> = None;
    let total = order.len() as u64;

    let helper_targets: BTreeSet<ActionId> = built
        .helper_meta
        .as_ref()
        .map(|meta| super::helper::helper_target_ids(meta).into_iter().collect())
        .unwrap_or_default();
    let mut deferred_helper = Vec::new();
    let mut system_task: Option<u64> = None;
    let action_base = 1000 + offset;

    // Removing caches or clutter first could turn a live registration into
    // a dead root and invalidate the helper's sealed identity set.
    let split = order.partition_point(|&idx| built.plan.actions[idx].scope == Scope::Nix);
    for phase in [0..split, split..order.len()] {
        for step in phase {
            let action_idx = order[step];
            let action = &built.plan.actions[action_idx];
            let task_num = action_base + step as u64;

            if helper_targets.contains(&action.id) {
                deferred_helper.push(action_idx);
                continue;
            }

            if action.scope == Scope::System {
                if system_task.is_none() {
                    progress.scope_child_started(
                        Scope::System,
                        task_num,
                        "Cleaning macOS system files",
                        1,
                        1,
                    );
                    if interrupted.is_none() {
                        if let Some(sig) = SignalGuard::received() {
                            interrupted = Some(sig);
                        }
                    }
                    if interrupted.is_some() {
                        progress.task_finished(task_num, &Outcome::Cancelled { partial: false });
                    } else {
                        #[cfg(target_os = "macos")]
                        {
                            let results = scopes::system::execute(&built.plan, opts);
                            let failed = results.values().any(|outcome| !outcome.succeeded());
                            has_error |= failed;
                            outcomes.extend(results);
                            progress.task_done_with_detail(task_num, failed, None);
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            progress.task_done_with_detail(task_num, false, None);
                        }
                    }
                    system_task = Some(task_num);
                }
                if !outcomes.contains_key(&action.id) {
                    outcomes.insert(action.id.clone(), Outcome::Cancelled { partial: false });
                }
                continue;
            }

            let name = if action.scope == Scope::Caches {
                action
                    .display
                    .rsplit_once(" (/")
                    .map_or(action.display.as_str(), |(name, _)| name)
            } else {
                &action.display
            };
            progress.scope_child_started(action.scope, task_num, name, step as u64 + 1, total);

            if let Some(sig) = SignalGuard::received() {
                interrupted = Some(sig);
            }
            if interrupted.is_some() {
                let outcome = Outcome::Cancelled { partial: false };
                progress.task_finished(task_num, &outcome);
                outcomes.insert(action.id.clone(), outcome);
                continue;
            }

            // Skip dependents whose dependencies failed/skipped.
            if let Some(failed_dep) = built.plan.blocked_by_dependency(action, &outcomes) {
                let outcome = Outcome::Skipped {
                    reason: format!("dependency `{failed_dep}` did not succeed"),
                };
                progress.task_finished(task_num, &outcome);
                outcomes.insert(action.id.clone(), outcome);
                continue;
            }

            let expected_root = built.expected_roots.get(&action.id).copied();
            let blocking_exes = built
                .blocking_exe_names
                .get(&action.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            let outcome = execute_single_action(
                action,
                expected_root,
                blocking_exes,
                opts,
                probe,
                &mut orphan_inventory,
            );

            let action_err = matches!(
                &outcome,
                Outcome::Failed { .. } | Outcome::TimedOut { .. } | Outcome::Cancelled { .. }
            );
            if action_err {
                has_error = true;
            }

            progress.task_finished(task_num, &outcome);
            outcomes.insert(action.id.clone(), outcome);
        }

        if !deferred_helper.is_empty() {
            if interrupted.is_none() {
                if let Some(sig) = SignalGuard::received() {
                    interrupted = Some(sig);
                }
            }
            let task = (1u64 << 60) + offset;
            progress.scope_child_started(Scope::Nix, task, "Cleaning Nix", 1, 1);
            if interrupted.is_some() {
                for action_idx in &deferred_helper {
                    let action = &built.plan.actions[*action_idx];
                    outcomes.insert(action.id.clone(), Outcome::Cancelled { partial: false });
                }
                progress.task_finished(task, &Outcome::Cancelled { partial: false });
            } else {
                let meta = built
                    .helper_meta
                    .as_ref()
                    .expect("deferred helper actions only exist when helper metadata is present");
                // The helper reports results only after the entire transaction.
                let batch = execute_helper_batch(built, meta, opts, &outcomes);
                let helper_failed = !batch
                    .as_ref()
                    .is_ok_and(|b| b.status != HelperStatus::Partial);
                progress.task_done_with_detail(task, helper_failed, None);
                match batch {
                    Ok(batch) => {
                        if batch.status == HelperStatus::Partial {
                            has_error = true;
                        }
                        for action_idx in &deferred_helper {
                            let action = &built.plan.actions[*action_idx];
                            let outcome =
                            batch.outcomes.get(&action.id).cloned().unwrap_or_else(|| {
                                Outcome::Failed {
                                    error: format!(
                                        "coffee: `__nix-helper` omitted an outcome for planned action `{}`; treating as failed",
                                        action.display
                                    ),
                                    partial: false,
                                }
                            });
                            let action_err = matches!(
                                &outcome,
                                Outcome::Failed { .. }
                                    | Outcome::TimedOut { .. }
                                    | Outcome::Cancelled { .. }
                            );
                            if action_err {
                                has_error = true;
                            }
                            outcomes.insert(action.id.clone(), outcome);
                        }
                    }
                    Err((code, msg)) => {
                        let has_prior_mutation = outcomes.values().any(|o| {
                            matches!(
                                o,
                                Outcome::Removed { .. }
                                    | Outcome::Trashed { .. }
                                    | Outcome::Unlinked
                                    | Outcome::OwnerCompleted { .. }
                                    | Outcome::Failed { partial: true, .. }
                                    | Outcome::TimedOut { partial: true, .. }
                                    | Outcome::Cancelled { partial: true }
                            )
                        });
                        if !has_prior_mutation {
                            progress.finish_fallback_scopes();
                            progress.finish();
                            return Err((code, msg));
                        }
                        has_error = true;
                        if matches!(code, CleanExitCode::SigInt | CleanExitCode::SigTerm) {
                            interrupted = Some(code);
                        }
                        for action_idx in &deferred_helper {
                            let action = &built.plan.actions[*action_idx];
                            let outcome =
                                if matches!(code, CleanExitCode::SigInt | CleanExitCode::SigTerm) {
                                    Outcome::Cancelled { partial: false }
                                } else {
                                    Outcome::Failed {
                                        error: msg.clone(),
                                        partial: false,
                                    }
                                };
                            outcomes.insert(action.id.clone(), outcome);
                        }
                    }
                }
            }
            deferred_helper.clear();
        }
    }

    progress.finish_fallback_scopes();
    progress.finish();

    let after_samples = if opts.sample_volumes {
        sample_plan_volumes(&built.plan)
    } else {
        Vec::new()
    };

    accounting::reconcile_outcomes(&built.plan.actions, &mut outcomes);
    let accounting = accounting::summarize_run(
        &built.plan.actions,
        &outcomes,
        &before_samples,
        &after_samples,
    );

    let (exit_code, status) = if let Some(sig) = interrupted.or_else(SignalGuard::received) {
        let any_mutated = outcomes.values().any(|o| {
            matches!(
                o,
                Outcome::Removed { .. }
                    | Outcome::Trashed { .. }
                    | Outcome::Unlinked
                    | Outcome::OwnerCompleted { .. }
                    | Outcome::Failed { partial: true, .. }
                    | Outcome::TimedOut { partial: true, .. }
                    | Outcome::Cancelled { partial: true }
            )
        });
        (
            sig,
            if any_mutated {
                RunStatusKind::Partial
            } else {
                RunStatusKind::Cancelled
            },
        )
    } else if has_error {
        (CleanExitCode::Partial, RunStatusKind::Partial)
    } else {
        (CleanExitCode::Complete, RunStatusKind::Complete)
    };

    Ok(ExecutionResult {
        exit_code,
        status,
        outcomes,
        accounting,
    })
}
