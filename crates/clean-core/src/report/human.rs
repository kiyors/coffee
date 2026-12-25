use super::format::{exclusion_row, map_action_outcome};
use super::tags::proof_tag;
use super::*;
use ui::report::{Group, Summary};

pub fn build_report_model(
    plan: &Plan,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    accounting: &AccountingSummary,
    status: RunStatusKind,
    dry_run: bool,
    verbose: bool,
) -> ReportModel {
    let command = plan.command.as_str();
    let title = if dry_run {
        format!("coffee {command} (dry run) — {}", plan.id)
    } else {
        format!("coffee {command} — {}", plan.id)
    };

    let owner_reported_sum = if accounting.owner_reported.is_empty() {
        None
    } else {
        let mut any = false;
        let mut total = 0u64;
        for entry in &accounting.owner_reported {
            if let Some(b) = entry.reported_bytes {
                any = true;
                total = total.saturating_add(b);
            }
        }
        any.then_some(total)
    };

    // Never sum across distinct volumes/APFS containers; expose the scalar field
    // only when exactly one pool was sampled.
    let single_delta = if accounting.observed_deltas.len() == 1 {
        let d = accounting.observed_deltas[0].delta_bytes;
        Some(d.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
    } else {
        None
    };

    let summary = Summary {
        status: status.as_str().to_string(),
        removed_allocated: accounting.removed_allocated,
        trashed_allocated: accounting.trashed_allocated,
        owner_reported: owner_reported_sum,
        observed_free_delta: single_delta,
        total_before: None,
        total_after: None,
        total_delta: None,
        hidden_count: 0,
    };

    let mut model = ReportModel::new(title, summary);

    // Build one group per planned scope in deterministic order.
    for &scope in &plan.scopes {
        let mut group = Group::new(scope.as_str(), scope.as_str());

        for action in plan.actions.iter().filter(|a| a.scope == scope) {
            let outcome = outcomes.get(&action.id);
            let mapped = map_action_outcome(action, outcome, dry_run);

            let mut details = Vec::new();
            if verbose {
                details.push(format!("proof: {}", proof_tag(&action.proof)));
                details.push(format!("guards: {}", action.guards.len()));
            }
            if let Some(owner) = &action.owner {
                details.push(sanitize_terminal(&owner.expected_effect));
            }

            group.rows.push(Row {
                key: action.id.as_str().to_string(),
                label: sanitize_terminal(&action.display),
                status: mapped.status,
                payload: RowPayload::Cleanup {
                    logical: mapped.logical,
                    allocated: mapped.allocated,
                    files: mapped.files,
                    shared_links: mapped.shared_links,
                    unknown: action.estimate.unknown,
                    outcome: mapped.outcome,
                    reason: mapped.reason,
                    proof: Some(proof_tag(&action.proof).to_string()),
                },
                details,
            });
        }

        if verbose {
            for excl in plan.exclusions.iter().filter(|e| e.scope == scope) {
                group.rows.push(exclusion_row(excl));
            }
        }

        model.groups.push(group);
    }

    if dry_run {
        model
            .notes
            .push("preview only — nothing was deleted".to_string());
    }
    if accounting.planned.files > 0
        || accounting.planned.logical > 0
        || accounting.planned.allocated > 0
        || accounting.planned.unknown
    {
        model.notes.push(format!(
            "planned: {} logical, {} allocated, {} item(s){}",
            ui::human_bytes(accounting.planned.logical),
            ui::human_bytes(accounting.planned.allocated),
            accounting.planned.files,
            if accounting.planned.shared_links > 0 {
                format!(", {} shared link(s)", accounting.planned.shared_links)
            } else {
                String::new()
            }
        ));
    }
    if accounting.removed_files > 0
        || accounting.removed_logical > 0
        || accounting.removed_allocated > 0
    {
        model.notes.push(format!(
            "removed logical: {}, allocated: {}, files: {}",
            ui::human_bytes(accounting.removed_logical),
            ui::human_bytes(accounting.removed_allocated),
            accounting.removed_files
        ));
    }
    if accounting.trashed_files > 0
        || accounting.trashed_logical > 0
        || accounting.trashed_allocated > 0
    {
        model.notes.push(format!(
            "moved to Trash (not freed): {} logical, {} allocated, {} item(s)",
            ui::human_bytes(accounting.trashed_logical),
            ui::human_bytes(accounting.trashed_allocated),
            accounting.trashed_files
        ));
    }
    if accounting.unlinked_count > 0 {
        model
            .notes
            .push(format!("unlinked {} symlink(s)", accounting.unlinked_count));
    }
    if !accounting.observed_deltas.is_empty() {
        for delta in &accounting.observed_deltas {
            let sign = if delta.delta_bytes > 0 {
                "+"
            } else if delta.delta_bytes < 0 {
                "-"
            } else {
                ""
            };
            let mag = delta.delta_bytes.unsigned_abs().min(u64::MAX as u128) as u64;
            model.notes.push(format!(
                "observed free delta on {}: {sign}{} ({})",
                crate::report::sanitize_terminal(&delta.mount_point.display().to_string()),
                ui::human_bytes(mag),
                delta.caveat
            ));
        }
    }
    if !plan.exclusions.is_empty() && !verbose {
        model.notes.push(format!(
            "{} candidate(s) excluded by safety guards (pass --verbose to list them)",
            plan.exclusions.len()
        ));
    }
    for warning in &plan.warnings {
        model.notes.push(crate::report::sanitize_terminal(
            &super::format::format_warning(warning),
        ));
    }

    model
}
