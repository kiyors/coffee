use super::*;
use crate::accounting::sample_plan_volumes;
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};

type RunError = (CleanExitCode, String);

pub(super) struct BatchSender {
    batches: SyncSender<BuiltPlan>,
    started: Receiver<()>,
}

impl BatchSender {
    pub(super) fn send(&self, batch: BuiltPlan) -> Result<(), PlanBuildError> {
        // Wait only for the executor to publish its label. Otherwise the
        // next scan can briefly appear ahead of the batch it just handed off.
        let stopped = || PlanBuildError::Refused("coffee: cleanup stopped during discovery".into());
        self.batches.send(batch).map_err(|_| stopped())?;
        self.started.recv().map_err(|_| stopped())
    }
}

/// One scanner can look ahead while a single executor rechecks and applies
/// the previous batch. A rendezvous keeps the scanner at most one batch ahead.
pub fn clean_as_discovered(
    input: &PlanBuildInput<'_>,
    scan_probe: &mut (dyn ProcessProbe + Send),
    exec_probe: &mut dyn ProcessProbe,
    opts: &ExecuteOptions<'_>,
    progress: &mut ProgressSink,
) -> Result<(Plan, ExecutionResult), RunError> {
    if input.dry_run {
        return Err((
            CleanExitCode::Refused,
            "coffee: cannot execute a dry run".into(),
        ));
    }
    opts.config
        .verify_unchanged(opts.home)
        .map_err(|err| (CleanExitCode::Refused, err.message))?;
    let mut scan_progress = progress.worker();
    let mut batches = Vec::new();
    let mut before = Vec::new();
    let mut offset = 0;
    let batch_opts = ExecuteOptions {
        sample_volumes: false,
        ..*opts
    };
    let run = std::thread::scope(|threads| {
        let (batches_tx, rx) = sync_channel(0);
        let (ready, started) = channel();
        let tx = BatchSender {
            batches: batches_tx,
            started,
        };
        let scanner = threads.spawn(move || {
            let last =
                discover::discover_batches(input, scan_probe, &mut scan_progress, Some(&tx))?;
            let _ = tx.send(last);
            Ok::<_, PlanBuildError>(())
        });
        for built in rx {
            if let Some(code) = SignalGuard::received() {
                return Err((code, "coffee: cleanup interrupted".into()));
            }
            // Keep the background scan out of view between individual actions.
            let task = (1u64 << 61) + offset;
            if let Some(action) = built.plan.actions.first() {
                progress.task_started(
                    task,
                    action.scope.display_label(),
                    0,
                    built.plan.actions.len() as u64,
                );
            }
            let _ = ready.send(());
            if opts.sample_volumes {
                // The summary uses only the earliest reading for each pool.
                before.extend(sample_plan_volumes(&built.plan));
            }
            let result = execute::execute_batch(
                &built,
                &batch_opts,
                exec_probe,
                &mut progress.worker(),
                offset,
            )?;
            if !built.plan.actions.is_empty() {
                progress.task_done(task, result.exit_code != CleanExitCode::Complete);
            }
            offset += built.plan.actions.len().max(1) as u64;
            let code = result.exit_code;
            batches.push((built.plan, result));
            if matches!(code, CleanExitCode::SigInt | CleanExitCode::SigTerm) {
                return Err((code, "coffee: cleanup interrupted".into()));
            }
        }
        scanner
            .join()
            .map_err(|_| {
                (
                    CleanExitCode::Partial,
                    "coffee: scan failed. Check the cleanup results and retry.".into(),
                )
            })?
            .map_err(|err| {
                let code = match err {
                    PlanBuildError::Refused(_) => CleanExitCode::Refused,
                    PlanBuildError::Failed(_) => CleanExitCode::UsageOrConfig,
                    PlanBuildError::OwnerPreview(_) => CleanExitCode::Partial,
                };
                (code, err.to_string())
            })
    });
    progress.finish();
    let error = SignalGuard::received()
        .map(|code| (code, "coffee: cleanup interrupted".into()))
        .or_else(|| run.err());
    if batches.is_empty() {
        return Err(error.unwrap_or_else(|| {
            (
                CleanExitCode::Partial,
                "coffee: discovery ended without a result".into(),
            )
        }));
    }

    // Canonical IDs are local to a batch. Join results in the same order as
    // Plan::seal, retaining dependency edges and one JSON document per run.
    let mut rows = Vec::new();
    let mut exclusions = Vec::new();
    let mut warnings = Vec::new();
    let mut exit_code = CleanExitCode::Complete;
    let policy = batches[0].0.policy.clone();
    for (index, (plan, mut result)) in batches.into_iter().enumerate() {
        exclusions.extend(plan.exclusions);
        warnings.extend(plan.warnings);
        if result.exit_code != CleanExitCode::Complete {
            exit_code = result.exit_code;
        }
        for mut action in plan.actions {
            let outcome = result.outcomes.remove(&action.id).expect("batch outcome");
            action.id.0 = format!("{index}-{}", action.id);
            for dep in &mut action.dependencies {
                dep.0 = format!("{index}-{dep}");
            }
            rows.push((action, outcome));
        }
    }
    if let Some((code, message)) = error {
        exit_code = match code {
            CleanExitCode::SigInt | CleanExitCode::SigTerm => code,
            _ => CleanExitCode::Partial,
        };
        warnings.push(Warning {
            scope: None,
            code: "stopped".into(),
            message,
        });
    }
    rows.sort_by(|(a, _), (b, _)| {
        crate::plan::action_sort_key(a)
            .cmp(&crate::plan::action_sort_key(b))
            .then_with(|| a.id.cmp(&b.id))
    });
    let (actions, results): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let plan = Plan::seal(
        CommandKind::Clean,
        input.scopes.to_vec(),
        policy,
        actions,
        exclusions,
        warnings,
        input.now,
    )
    .map_err(|err| (CleanExitCode::Partial, err.message))?;
    let outcomes = plan
        .actions
        .iter()
        .map(|a| a.id.clone())
        .zip(results)
        .collect();
    let after = if opts.sample_volumes {
        sample_plan_volumes(&plan)
    } else {
        Vec::new()
    };
    let accounting = accounting::summarize_run(&plan.actions, &outcomes, &before, &after);
    let status = match exit_code {
        CleanExitCode::Complete => RunStatusKind::Complete,
        CleanExitCode::SigInt | CleanExitCode::SigTerm
            if !outcomes.values().any(Outcome::succeeded) =>
        {
            RunStatusKind::Cancelled
        }
        _ => RunStatusKind::Partial,
    };
    Ok((
        plan,
        ExecutionResult {
            exit_code,
            status,
            outcomes,
            accounting,
        },
    ))
}
