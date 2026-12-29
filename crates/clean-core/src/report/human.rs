use super::format::{exclusion_row, map_action_outcome};
use super::tags::proof_tag;
use super::*;
use std::fmt::Write as _;
use ui::report::Group;

fn count_label(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

pub(super) fn build_report_model(
    plan: &Plan,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    accounting: &AccountingSummary,
    summary: Summary,
    verbose: bool,
) -> ReportModel {
    let dry_run = plan.policy.dry_run;
    let command = plan.command.as_str();
    let compact = use_compact_report(plan, verbose);
    let title = if compact {
        format!("coffee {command}")
    } else if dry_run {
        format!("coffee {command} (dry run) — {}", plan.id)
    } else {
        format!("coffee {command} — {}", plan.id)
    };

    let mut model = ReportModel::new(title, summary);

    // Build one group per planned scope in deterministic order.
    for &scope in &plan.scopes {
        let mut group = Group::new(
            scope.as_str(),
            if compact {
                scope.display_label()
            } else {
                scope.as_str()
            },
        );

        let mut actions: Vec<_> = plan.actions.iter().filter(|a| a.scope == scope).collect();
        if dry_run && !actions.is_empty() {
            let bytes = actions
                .iter()
                .fold(0u64, |sum, a| sum.saturating_add(a.estimate.allocated));
            let unknown = actions.iter().any(|a| a.estimate.unknown);
            let noun = if actions.len() == 1 {
                "action"
            } else {
                "actions"
            };
            let size = match (unknown, bytes) {
                (true, 0) => "unmeasured".into(),
                (true, _) => format!("{} + unmeasured", ui::human_bytes(bytes)),
                _ => ui::human_bytes(bytes),
            };
            group.label = format!("{} · {} {noun} · {size}", scope.as_str(), actions.len());
            if scope == Scope::Nix {
                let generations = actions
                    .iter()
                    .filter(|a| matches!(a.proof, Proof::NixGeneration { .. }))
                    .count();
                let roots = actions
                    .iter()
                    .filter(|a| matches!(a.target.kind, crate::plan::TargetKind::NixGcRoot { .. }))
                    .count();
                group.label = format!(
                    "nix · {} · {}",
                    count_label(generations, "generation"),
                    count_label(roots, "GC root")
                );
            }
            actions.sort_by_key(|a| {
                std::cmp::Reverse((
                    a.owner.is_some(),
                    matches!(a.proof, Proof::NixGeneration { .. }),
                    a.estimate.allocated,
                ))
            });
            if !verbose && actions.len() > 10 {
                group.hidden_count = actions.len() - 10;
                actions.truncate(10);
            }
        }
        if compact && plan.command == CommandKind::Clean {
            // Keep every failure and tool result visible. Hundreds of successful
            // temporary-file deletions need just one line in the normal report.
            for kind in [CleanupOutcome::Removed, CleanupOutcome::Unlinked] {
                let mut count = 0;
                let mut bytes = 0u64;
                let mut generations = 0;
                let mut cache_sizes = BTreeMap::<&str, u64>::new();
                actions.retain(|a| {
                    match (kind, outcomes.get(&a.id)) {
                        (CleanupOutcome::Removed, Some(Outcome::Removed { allocated, .. })) => {
                            bytes = bytes.saturating_add(*allocated);
                            if matches!(scope, Scope::Caches | Scope::System) {
                                let label = a
                                    .display
                                    .split_once(" (/")
                                    .map_or(a.display.as_str(), |(name, _)| name);
                                let size = cache_sizes.entry(label).or_default();
                                *size = size.saturating_add(*allocated);
                            }
                        }
                        (CleanupOutcome::Unlinked, Some(Outcome::Unlinked)) => {
                            generations +=
                                usize::from(matches!(a.proof, Proof::NixGeneration { .. }));
                        }
                        _ => return true,
                    }
                    count += 1;
                    false
                });
                if count == 0 {
                    continue;
                }
                let label = if scope == Scope::Nix {
                    [
                        (generations, "generation"),
                        (count - generations, "GC root"),
                    ]
                    .into_iter()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, name)| count_label(n, name))
                    .collect::<Vec<_>>()
                    .join(" and ")
                } else {
                    count_label(count, "item")
                };
                let mut largest: Vec<_> = cache_sizes.into_iter().collect();
                largest.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
                let details = largest
                    .into_iter()
                    .take(3)
                    .map(|(label, size)| {
                        format!("{}  {}", sanitize_terminal(label), ui::human_bytes(size))
                    })
                    .collect();
                group.rows.push(Row {
                    key: format!("{}-{kind:?}", scope.as_str()),
                    label,
                    status: RowStatus::Removed,
                    payload: RowPayload::Cleanup {
                        logical: None,
                        allocated: (kind == CleanupOutcome::Removed).then_some(bytes),
                        files: None,
                        shared_links: None,
                        unknown: false,
                        outcome: kind,
                        reason: None,
                        proof: None,
                    },
                    details,
                });
            }
        }
        for action in actions {
            let outcome = outcomes.get(&action.id);
            let mapped = map_action_outcome(action, outcome, dry_run);
            let label = if compact && mapped.outcome == CleanupOutcome::OwnerCompleted {
                action
                    .display
                    .split(" --store-dir ")
                    .next()
                    .unwrap_or(&action.display)
            } else {
                &action.display
            };
            let mut details = Vec::new();
            if verbose {
                details.push(format!("proof: {}", proof_tag(&action.proof)));
                details.push(format!("guards: {}", action.guards.len()));
            }
            if !compact {
                if let Some(owner) = &action.owner {
                    details.push(sanitize_terminal(&owner.expected_effect));
                }
            }

            group.rows.push(Row {
                key: action.id.as_str().to_string(),
                label: sanitize_terminal(label),
                status: mapped.status,
                payload: RowPayload::Cleanup {
                    logical: mapped.logical,
                    allocated: mapped.allocated,
                    files: mapped.files,
                    shared_links: mapped.shared_links,
                    unknown: action.estimate.unknown
                        && mapped.allocated.is_none_or(|size| size == 0),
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

    if !verbose && plan.command == CommandKind::Clean {
        let mut busy = std::collections::BTreeSet::new();
        let mut count = 0;
        for exclusion in &plan.exclusions {
            if exclusion.scope == Scope::Caches
                && exclusion.reason == crate::plan::ExclusionReason::ActiveProcess
            {
                count += 1;
                if let Some((label, _)) = exclusion
                    .detail
                    .as_deref()
                    .and_then(|d| d.split_once(" held by "))
                {
                    busy.insert(sanitize_terminal(label));
                }
            }
        }
        if count > 0 {
            let extra = busy.len().saturating_sub(4);
            let names = busy.into_iter().take(4).collect::<Vec<_>>().join(", ");
            let mut note = format!("Kept {} in use", count_label(count, "cache path"));
            if !names.is_empty() {
                note.push_str(&format!(" · {names}"));
            }
            if extra > 0 {
                note.push_str(&format!(" and {extra} more"));
            }
            model.notes.push(note);
        }
    }

    if compact {
        if plan.actions.is_empty() && model.summary.status == "complete" {
            model.notes.push(if plan.command == CommandKind::Purge {
                "No eligible project artifacts. Use --dry-run --verbose to see exclusions.".into()
            } else {
                "Nothing eligible to clean.".into()
            });
        }
        if plan.command == CommandKind::Clean
            && !plan.actions.is_empty()
            && model.summary.status == "complete"
        {
            let empty = model
                .groups
                .iter()
                .filter(|g| g.rows.is_empty())
                .map(|g| g.label.as_str())
                .collect::<Vec<_>>();
            if !empty.is_empty() {
                model
                    .notes
                    .push(format!("Nothing eligible · {}", empty.join(", ")));
            }
        }
        for warning in &plan.warnings {
            if warning.code != "process-probe-system-restricted" {
                model.notes.push(super::format::format_warning(warning));
            }
        }
        return model;
    }

    if dry_run && plan.actions.is_empty() {
        model
            .notes
            .push("No eligible actions in the selected scopes.".into());
    }
    if model.groups.iter().any(|g| g.hidden_count > 0) {
        model.notes.push(
            "Showing the largest actions per scope. Pass --verbose for the full plan.".into(),
        );
    }
    if dry_run {
        model
            .notes
            .push("preview only — nothing was deleted".to_string());
    }
    if accounting.planned.files > 0
        || accounting.planned.logical > 0
        || accounting.planned.allocated > 0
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

pub(super) fn use_compact_report(plan: &Plan, verbose: bool) -> bool {
    !plan.policy.dry_run
        && !verbose
        && matches!(plan.command, CommandKind::Clean | CommandKind::Purge)
}

/// Keep file allocation separate from owner-reported bytes and from Trash.
/// Free-space deltas can reflect other processes and belong in the detailed report.
pub(super) fn render_compact(model: &ReportModel, color: bool) -> String {
    let pal = ui::Palette::new(color);
    let mut out = String::new();
    let mut skipped = 0usize;
    for group in &model.groups {
        for row in &group.rows {
            let RowPayload::Cleanup {
                outcome,
                allocated,
                reason,
                ..
            } = &row.payload
            else {
                continue;
            };
            let (mark, verb) = match outcome {
                CleanupOutcome::Removed => (pal.green("✓"), ""),
                CleanupOutcome::Unlinked => (pal.green("✓"), "Unlinked "),
                CleanupOutcome::Trashed => (pal.green("✓"), "Moved to Trash · "),
                CleanupOutcome::OwnerCompleted => (pal.green("✓"), ""),
                CleanupOutcome::Skipped => {
                    skipped += 1;
                    (pal.yellow("–"), "Skipped ")
                }
                CleanupOutcome::Failed => (pal.red("✗"), "Failed · "),
                CleanupOutcome::TimedOut => (pal.red("✗"), "Timed out · "),
                CleanupOutcome::Cancelled => (pal.yellow("–"), "Cancelled · "),
                CleanupOutcome::Planned => unreachable!("compact reports are execution only"),
            };
            let _ = write!(
                out,
                "{mark} {}  {verb}{}",
                pal.bold(&group.label),
                row.label
            );
            match outcome {
                CleanupOutcome::Removed
                | CleanupOutcome::Trashed
                | CleanupOutcome::OwnerCompleted => {
                    if let Some(size) = allocated {
                        let _ = write!(out, "  {}", pal.cyan(&ui::human_bytes(*size)));
                    }
                }
                _ => {
                    if let Some(reason) = reason {
                        let _ = write!(out, "  {reason}");
                    }
                }
            }
            out.push('\n');
            for detail in &row.details {
                let _ = writeln!(out, "    {}", pal.dim(detail));
            }
        }
    }
    let summary = &model.summary;
    let status = match summary.status.as_str() {
        "complete" => pal.bold_green("Complete"),
        "partial" => pal.bold_yellow("Partial cleanup"),
        "cancelled" => pal.bold_yellow("Cancelled"),
        other => pal.bold_red(other),
    };
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&status);
    if summary.removed_allocated > 0 {
        let _ = write!(
            out,
            " · {} removed",
            ui::human_bytes(summary.removed_allocated)
        );
    }
    if let Some(bytes) = summary.owner_reported {
        let _ = write!(out, " · {} reported by tools", ui::human_bytes(bytes));
    }
    if summary.trashed_allocated > 0 {
        let _ = write!(
            out,
            " · {} moved to Trash",
            ui::human_bytes(summary.trashed_allocated)
        );
    }
    if skipped > 0 {
        let _ = write!(out, " · {skipped} skipped");
    }
    out.push('\n');
    for note in &model.notes {
        let _ = writeln!(out, "{}", pal.dim(&sanitize_terminal(note)));
    }
    out
}
