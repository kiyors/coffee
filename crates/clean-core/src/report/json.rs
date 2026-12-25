use super::format::format_warning;
use super::human::build_report_model;
use super::tags::{action_kind_tag, exclusion_reason_tag, proof_tag};
use super::*;

pub fn render_both(
    plan: &Plan,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    accounting: &AccountingSummary,
    status: RunStatusKind,
    dry_run: bool,
    verbose: bool,
) -> (String, CleanJsonDocument) {
    let model = build_report_model(plan, outcomes, accounting, status, dry_run, verbose);
    let opts = RenderOptions::default();
    let filtered = model.apply_filter(&opts);
    let human = model.render_human(&opts);
    let json = build_json_document(plan, outcomes, accounting, &filtered, dry_run);
    (human, json)
}

fn build_json_document(
    plan: &Plan,
    outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
    accounting: &AccountingSummary,
    filtered: &ReportModel,
    dry_run: bool,
) -> CleanJsonDocument {
    let actions = plan
        .actions
        .iter()
        .map(|a| JsonPlanAction {
            id: a.id.as_str().to_string(),
            scope: a.scope.as_str().to_string(),
            kind: action_kind_tag(a.kind).to_string(),
            path: a.target.full_path().to_string_lossy().into_owned(),
            proof: proof_tag(&a.proof).to_string(),
            estimate: a.estimate,
            owner: a.owner.clone(),
        })
        .collect();

    let exclusions = plan
        .exclusions
        .iter()
        .map(|e| JsonExclusion {
            scope: e.scope.as_str().to_string(),
            path: e.path.to_string_lossy().into_owned(),
            reason: exclusion_reason_tag(&e.reason).to_string(),
            detail: e.detail.clone(),
        })
        .collect();

    let results = plan
        .actions
        .iter()
        .filter_map(|a| {
            let outcome = outcomes.get(&a.id)?;
            Some(match outcome {
                Outcome::Removed {
                    logical,
                    allocated,
                    files,
                    shared_links,
                } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "removed".into(),
                    logical: Some(*logical),
                    allocated: Some(*allocated),
                    files: Some(*files),
                    shared_links: Some(*shared_links),
                    partial: None,
                    detail: None,
                },
                Outcome::Trashed {
                    logical,
                    allocated,
                    files,
                } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "trashed".into(),
                    logical: Some(*logical),
                    allocated: Some(*allocated),
                    files: Some(*files),
                    shared_links: None,
                    partial: None,
                    detail: None,
                },
                Outcome::Unlinked => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "unlinked".into(),
                    logical: None,
                    allocated: None,
                    files: Some(1),
                    shared_links: None,
                    partial: None,
                    detail: None,
                },
                Outcome::OwnerCompleted {
                    reported_bytes,
                    detail,
                } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "owner_completed".into(),
                    logical: None,
                    allocated: *reported_bytes,
                    files: None,
                    shared_links: None,
                    partial: None,
                    detail: Some(detail.clone()),
                },
                Outcome::Skipped { reason } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "skipped".into(),
                    logical: None,
                    allocated: None,
                    files: None,
                    shared_links: None,
                    partial: None,
                    detail: Some(reason.clone()),
                },
                Outcome::Failed { error, partial } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "failed".into(),
                    logical: None,
                    allocated: None,
                    files: None,
                    shared_links: None,
                    partial: Some(*partial),
                    detail: Some(error.clone()),
                },
                Outcome::TimedOut { partial } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "timed_out".into(),
                    logical: None,
                    allocated: None,
                    files: None,
                    shared_links: None,
                    partial: Some(*partial),
                    detail: Some(if *partial {
                        "action timed out after partial removal".into()
                    } else {
                        "action timed out before removal".into()
                    }),
                },
                Outcome::Cancelled { partial } => JsonActionResult {
                    id: a.id.as_str().to_string(),
                    outcome: "cancelled".into(),
                    logical: None,
                    allocated: None,
                    files: None,
                    shared_links: None,
                    partial: Some(*partial),
                    detail: Some("cancelled by signal".into()),
                },
            })
        })
        .collect();

    let warnings: Vec<String> = plan.warnings.iter().map(format_warning).collect();

    CleanJsonDocument {
        schema_version: CLEAN_JSON_SCHEMA_VERSION,
        command: plan.command.as_str().to_string(),
        status: filtered.summary.status.clone(),
        plan: JsonPlan {
            id: plan.id.as_str().to_string(),
            dry_run,
            scopes: plan.scopes.iter().map(|s| s.as_str().to_string()).collect(),
            actions,
            exclusions,
        },
        results,
        summary: JsonSummary {
            planned_logical: accounting.planned.logical,
            planned_allocated: accounting.planned.allocated,
            planned_files: accounting.planned.files,
            removed_allocated: filtered.summary.removed_allocated,
            removed_logical: accounting.removed_logical,
            trashed_allocated: filtered.summary.trashed_allocated,
            owner_reported: filtered.summary.owner_reported,
            observed_free_delta: filtered.summary.observed_free_delta,
            observed_deltas: accounting.observed_deltas.clone(),
            hidden_count: filtered.summary.hidden_count,
        },
        warnings,
    }
}
