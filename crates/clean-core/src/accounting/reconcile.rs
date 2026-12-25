use super::*;
use crate::plan::{Action, ActionId, Outcome};
use std::collections::{BTreeMap, HashSet};

// Scope-local walks cannot see one another's hardlinks. Reinspect just
// shared candidates, retaining their standalone estimates for revalidation.
pub fn reconcile_links(actions: &mut [Action]) {
    let mut order: Vec<_> = actions
        .iter_mut()
        .filter(|a| a.estimate.shared_links > 0 && a.owner.is_none())
        .collect();
    // A single action with hardlinks cannot overlap another action; skip the
    // redundant full-tree re-walk (e.g. a multi-GB pnpm cache).
    if order.len() < 2 {
        return;
    }
    let mut seen = HashSet::new();
    order.sort_by(|a, b| {
        crate::plan::action_sort_key(a)
            .cmp(&crate::plan::action_sort_key(b))
            .then_with(|| a.id.cmp(&b.id))
    });
    for action in order {
        let mut ledger = InodeLedger::new_tracking_shared();
        match crate::safety::path::inspect_with_ledger(
            &action.target.root,
            &action.target.relative,
            &mut ledger,
        ) {
            Ok((_, stat, original)) if action.target.identity.matches_exact(&stat.identity) => {
                action.estimate = original;
                subtract_repeated(
                    &mut seen,
                    &ledger.shared,
                    &mut action.estimate.logical,
                    &mut action.estimate.allocated,
                );
                action.guards.push(crate::plan::Guard::SharedInodes {
                    original,
                    entries: ledger.shared,
                });
            }
            _ => action.estimate.mark_unknown(),
        }
    }
}

fn subtract_repeated(
    seen: &mut HashSet<(u64, u64)>,
    entries: &[(u64, u64, u64, u64)],
    logical: &mut u64,
    allocated: &mut u64,
) {
    for &(dev, ino, len, blocks) in entries {
        if !seen.insert((dev, ino)) {
            *logical = logical.saturating_sub(len);
            *allocated = allocated.saturating_sub(blocks);
        }
    }
}

// Only successful actions consume credit. Trash and deletion describe
// different effects and are reported separately.
pub fn reconcile_outcomes(actions: &[Action], outcomes: &mut BTreeMap<ActionId, Outcome>) {
    let mut removed = HashSet::new();
    let mut trashed = HashSet::new();
    for action in actions {
        for guard in &action.guards {
            let crate::plan::Guard::SharedInodes { entries, .. } = guard else {
                continue;
            };
            match outcomes.get_mut(&action.id) {
                Some(Outcome::Removed {
                    logical, allocated, ..
                }) => subtract_repeated(&mut removed, entries, logical, allocated),
                Some(Outcome::Trashed {
                    logical, allocated, ..
                }) => subtract_repeated(&mut trashed, entries, logical, allocated),
                _ => {}
            }
        }
    }
}

/// Build an [`AccountingSummary`] from planned actions, outcomes, and volume samples.
pub fn summarize_run(
    actions: &[Action],
    outcomes: &BTreeMap<ActionId, Outcome>,
    before: &[VolumeSample],
    after: &[VolumeSample],
) -> AccountingSummary {
    let mut summary = AccountingSummary::default();
    for action in actions {
        summary.planned = summary.planned.saturating_add(action.estimate);
        if let Some(outcome) = outcomes.get(&action.id) {
            match outcome {
                Outcome::Removed {
                    logical,
                    allocated,
                    files,
                    shared_links,
                } => {
                    summary.removed_logical = summary.removed_logical.saturating_add(*logical);
                    summary.removed_allocated =
                        summary.removed_allocated.saturating_add(*allocated);
                    summary.removed_files = summary.removed_files.saturating_add(*files);
                    summary.removed_shared_links =
                        summary.removed_shared_links.saturating_add(*shared_links);
                }
                Outcome::Trashed {
                    logical,
                    allocated,
                    files,
                } => {
                    summary.trashed_logical = summary.trashed_logical.saturating_add(*logical);
                    summary.trashed_allocated =
                        summary.trashed_allocated.saturating_add(*allocated);
                    summary.trashed_files = summary.trashed_files.saturating_add(*files);
                }
                Outcome::Unlinked => {
                    summary.unlinked_count = summary.unlinked_count.saturating_add(1);
                }
                Outcome::OwnerCompleted {
                    reported_bytes,
                    detail,
                } => {
                    summary.owner_reported.push(OwnerReportedBytes {
                        action_id: action.id.clone(),
                        reported_bytes: *reported_bytes,
                        detail: detail.clone(),
                    });
                }
                Outcome::Skipped { .. }
                | Outcome::Failed { .. }
                | Outcome::TimedOut { .. }
                | Outcome::Cancelled { .. } => {}
            }
        }
    }
    summary.observed_deltas = compute_volume_deltas(before, after);
    summary
}
