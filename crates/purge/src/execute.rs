//! Purge plan sealing and verified fd-relative execution.
//!
//! Uses M0 `safety::path::delete_verified_beneath` exclusively (never `std::fs::remove_dir_all`),
//! supports cancellation flags and per-artifact timeouts, honors dependencies, and returns
//! deterministic `BTreeMap<ActionId, Outcome>`.

use clean::plan::{
    Action, ActionId, CommandKind, Exclusion, Outcome, Plan, PlanError, PolicySnapshot, Scope,
    Sink, Warning,
};
use clean::safety::path::{current_uid, delete_verified_beneath, DeleteOptions, DeleteReport};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// Error produced by a [`DeleteSink`] execution attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteError {
    Failed { error: String, partial: bool },
    TimedOut { partial: bool },
    Cancelled { partial: bool },
    Skipped { reason: String },
}

/// Sink abstraction enabling deterministic unit tests for timeout, cancel, and partial outcomes.
pub trait DeleteSink {
    fn delete(
        &self,
        action: &Action,
        expected_uid: u32,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<DeleteReport, DeleteError>;
}

/// Production direct-delete sink backed solely by M0's fd-relative `delete_verified_beneath`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectDeleteSink;

impl DeleteSink for DirectDeleteSink {
    fn delete(
        &self,
        action: &Action,
        expected_uid: u32,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<DeleteReport, DeleteError> {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(DeleteError::Cancelled { partial: false });
        }
        if !matches!(action.sink, Sink::DirectDelete) {
            return Err(DeleteError::Failed {
                error: format!(
                    "coffee: purge executor only supports DirectDelete sink for `{}`",
                    action.id
                ),
                partial: false,
            });
        }

        let start = Instant::now();
        let deadline = start.checked_add(timeout);
        let signal_hit = std::cell::Cell::new(false);
        // Cooperative guard consulted by both preflight and deletion walks: stops
        // between entries on timeout/cancellation and reports partial if deletion
        // had already begun.
        let guard = |_relative: &std::path::Path| -> Option<String> {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Some("cleanup cancelled".to_string());
            }
            if clean::engine::SignalGuard::received().is_some() {
                signal_hit.set(true);
                return Some("cleanup cancelled by signal".to_string());
            }
            if deadline.is_some_and(|limit| Instant::now() >= limit) {
                return Some("cleanup action timed out".to_string());
            }
            None
        };
        let report = delete_verified_beneath(
            &action.target.root,
            &action.target.relative,
            &DeleteOptions {
                expected_root: None,
                expected_target: action.target.identity,
                expected_uid,
                guard: Some(&guard),
            },
        );

        match report {
            Ok(ok) => Ok(ok),
            Err(err) => {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) || signal_hit.get() {
                    Err(DeleteError::Cancelled {
                        partial: err.partial,
                    })
                } else if start.elapsed() >= timeout {
                    Err(DeleteError::TimedOut {
                        partial: err.partial,
                    })
                } else if is_skip_path_error(err.kind) && !err.partial {
                    Err(DeleteError::Skipped {
                        reason: err.message,
                    })
                } else {
                    Err(DeleteError::Failed {
                        error: err.message,
                        partial: err.partial,
                    })
                }
            }
        }
    }
}

/// Optional pre-action revalidation hook (used to recheck config, LaunchAgents, process, Git).
pub type RevalidateFn<'a> = dyn Fn(&Action) -> Result<(), String> + 'a;

/// Build and seal a deterministic purge [`Plan`] via M0 [`Plan::seal`].
pub fn build_purge_plan(
    policy: PolicySnapshot,
    mut actions: Vec<Action>,
    exclusions: Vec<Exclusion>,
    warnings: Vec<Warning>,
    created_at: SystemTime,
) -> Result<Plan, PlanError> {
    clean::accounting::reconcile_links(&mut actions);
    Plan::seal(
        CommandKind::Purge,
        vec![Scope::Purge],
        policy,
        actions,
        exclusions,
        warnings,
        created_at,
    )
}

/// Execute a sealed purge plan sequentially in deterministic dependency order.
///
/// - Never expands the plan or executes actions outside `plan.actions`.
/// - Honors `cancel`: stops scheduling remaining actions immediately.
/// - One artifact's timeout or failure never stops unrelated actions.
/// - Reports `partial: true` whenever deletion had begun before failure/timeout/cancellation.
pub fn execute_purge_plan(
    plan: &Plan,
    sink: &dyn DeleteSink,
    revalidate: Option<&RevalidateFn<'_>>,
    cancel: Option<&AtomicBool>,
) -> Result<BTreeMap<ActionId, Outcome>, PlanError> {
    execute_with_progress(
        &mut clean::engine::ProgressSink::disabled(),
        plan,
        sink,
        revalidate,
        cancel,
    )
}

pub(super) fn execute_with_progress(
    progress: &mut clean::engine::ProgressSink,
    plan: &Plan,
    sink: &dyn DeleteSink,
    revalidate: Option<&RevalidateFn<'_>>,
    cancel: Option<&AtomicBool>,
) -> Result<BTreeMap<ActionId, Outcome>, PlanError> {
    plan.validate()?;
    let order = plan.execution_order()?;
    let uid = current_uid();
    let mut outcomes: BTreeMap<ActionId, Outcome> = BTreeMap::new();

    let total = order.len() as u64;
    for (step, idx) in order.into_iter().enumerate() {
        let action = &plan.actions[idx];
        let task_id = step as u64 + 1;

        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
            || clean::engine::SignalGuard::received().is_some()
        {
            progress.task_started(task_id, &action.display, step as u64 + 1, total);
            let outcome = Outcome::Cancelled { partial: false };
            progress.task_finished(task_id, &outcome);
            outcomes.insert(action.id.clone(), outcome);
            continue;
        }

        if let Some(reason) = plan.blocked_by_dependency(action, &outcomes) {
            progress.task_started(task_id, &action.display, step as u64 + 1, total);
            let outcome = Outcome::Skipped { reason };
            progress.task_finished(task_id, &outcome);
            outcomes.insert(action.id.clone(), outcome);
            continue;
        }

        if let Some(check) = revalidate {
            if let Err(reason) = check(action) {
                progress.task_started(task_id, &action.display, step as u64 + 1, total);
                let outcome = Outcome::Skipped { reason };
                progress.task_finished(task_id, &outcome);
                outcomes.insert(action.id.clone(), outcome);
                continue;
            }
        }

        if plan.policy.dry_run {
            progress.task_started(task_id, &action.display, step as u64 + 1, total);
            let outcome = Outcome::Skipped {
                reason: "dry-run".to_string(),
            };
            progress.task_finished(task_id, &outcome);
            outcomes.insert(action.id.clone(), outcome);
            continue;
        }

        progress.task_started(task_id, &action.display, step as u64 + 1, total);
        let outcome = match sink.delete(action, uid, action.timeout, cancel) {
            Ok(report) => Outcome::Removed {
                logical: report.estimate.logical,
                allocated: report.estimate.allocated,
                files: report.estimate.files,
                shared_links: report.estimate.shared_links,
            },
            Err(DeleteError::Failed { error, partial }) => Outcome::Failed { error, partial },
            Err(DeleteError::TimedOut { partial }) => Outcome::TimedOut { partial },
            Err(DeleteError::Cancelled { partial }) => Outcome::Cancelled { partial },
            Err(DeleteError::Skipped { reason }) => Outcome::Skipped { reason },
        };
        progress.task_finished(task_id, &outcome);
        outcomes.insert(action.id.clone(), outcome);
    }

    clean::accounting::reconcile_outcomes(&plan.actions, &mut outcomes);
    Ok(outcomes)
}

/// Convenience helper computing whether a purge execution finished completely vs partially.
pub fn has_partial_or_failed(outcomes: &BTreeMap<ActionId, Outcome>) -> bool {
    outcomes.values().any(|outcome| {
        matches!(
            outcome,
            Outcome::Failed { .. } | Outcome::TimedOut { .. } | Outcome::Cancelled { .. }
        )
    })
}

pub(super) fn is_skip_path_error(kind: clean::safety::path::PathErrorKind) -> bool {
    use clean::safety::path::PathErrorKind;
    matches!(
        kind,
        PathErrorKind::IdentityMismatch
            | PathErrorKind::NotFound
            | PathErrorKind::SymlinkEncountered
            | PathErrorKind::MountCrossing
            | PathErrorKind::OwnershipMismatch
            | PathErrorKind::Protected
    )
}
