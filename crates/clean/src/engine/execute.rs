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
    pub human_report: String,
    pub json_report: CleanJsonDocument,
}

/// Options governing execution of an already-sealed [`BuiltPlan`].
pub struct ExecuteOptions<'a> {
    pub home: &'a Path,
    pub expected_uid: u32,
    pub config: &'a ConfigSnapshot,
    pub denylist: &'a Denylist,
    pub verbose: bool,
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
    let mut deferred_helper: Vec<(u64, usize)> = Vec::new();

    for (step, action_idx) in order.into_iter().enumerate() {
        let action = &built.plan.actions[action_idx];
        let task_num = (step + 1) as u64;

        if helper_targets.contains(&action.id) {
            deferred_helper.push((task_num, action_idx));
            continue;
        }

        if let Some(sig) = SignalGuard::received() {
            interrupted = Some(sig);
            outcomes.insert(action.id.clone(), Outcome::Cancelled { partial: false });
            continue;
        }

        if interrupted.is_some() {
            outcomes.insert(action.id.clone(), Outcome::Cancelled { partial: false });
            continue;
        }

        // Skip dependents whose dependencies failed/skipped.
        if let Some(failed_dep) = built.plan.blocked_by_dependency(action, &outcomes) {
            outcomes.insert(
                action.id.clone(),
                Outcome::Skipped {
                    reason: format!("dependency `{failed_dep}` did not succeed"),
                },
            );
            continue;
        }

        progress.task_started(task_num, &action.display, task_num, total);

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

        match &outcome {
            Outcome::Failed { .. } | Outcome::TimedOut { .. } | Outcome::Cancelled { .. } => {
                has_error = true;
            }
            _ => {}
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
        if interrupted.is_some() {
            for (_, action_idx) in &deferred_helper {
                outcomes.insert(
                    built.plan.actions[*action_idx].id.clone(),
                    Outcome::Cancelled { partial: false },
                );
            }
        } else {
            let meta = built
                .helper_meta
                .as_ref()
                .expect("deferred helper actions only exist when helper metadata is present");
            for (task_num, action_idx) in &deferred_helper {
                let action = &built.plan.actions[*action_idx];
                progress.task_started(*task_num, &action.display, *task_num, total);
            }
            match execute_helper_batch(built, meta, opts, &outcomes) {
                Ok(batch) => {
                    if batch.status == HelperStatus::Partial {
                        has_error = true;
                    }
                    for (task_num, action_idx) in &deferred_helper {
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
                        match &outcome {
                            Outcome::Failed { .. }
                            | Outcome::TimedOut { .. }
                            | Outcome::Cancelled { .. } => has_error = true,
                            _ => {}
                        }
                        progress.task_finished(*task_num, &outcome);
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
                        progress.finish();
                        return Err((code, msg));
                    }
                    has_error = true;
                    if matches!(code, CleanExitCode::SigInt | CleanExitCode::SigTerm) {
                        interrupted = Some(code);
                    }
                    for (task_num, action_idx) in &deferred_helper {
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
                        progress.task_finished(*task_num, &outcome);
                        outcomes.insert(action.id.clone(), outcome);
                    }
                }
            }
        }
    }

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

    let (human_report, json_report) = report::render_both(
        &built.plan,
        &outcomes,
        &accounting,
        status,
        false,
        opts.verbose,
    );

    Ok(ExecutionResult {
        exit_code,
        status,
        outcomes,
        accounting,
        human_report,
        json_report,
    })
}
