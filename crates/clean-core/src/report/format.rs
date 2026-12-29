use super::tags::exclusion_reason_tag;
use super::*;

pub(super) fn format_warning(w: &Warning) -> String {
    match w.scope {
        Some(scope) => format!("[{}] {}", scope.as_str(), w.message),
        None => w.message.clone(),
    }
}

pub(super) struct MappedOutcome {
    pub(super) status: RowStatus,
    pub(super) outcome: CleanupOutcome,
    pub(super) logical: Option<u64>,
    pub(super) allocated: Option<u64>,
    pub(super) files: Option<u64>,
    pub(super) shared_links: Option<u64>,
    pub(super) reason: Option<String>,
}

pub(super) fn map_action_outcome(
    action: &Action,
    outcome: Option<&Outcome>,
    dry_run: bool,
) -> MappedOutcome {
    match outcome {
        Some(Outcome::Removed {
            logical,
            allocated,
            files,
            shared_links,
        }) => MappedOutcome {
            status: RowStatus::Removed,
            outcome: CleanupOutcome::Removed,
            logical: Some(*logical),
            allocated: Some(*allocated),
            files: Some(*files),
            shared_links: Some(*shared_links),
            reason: None,
        },
        Some(Outcome::Trashed {
            logical,
            allocated,
            files,
        }) => MappedOutcome {
            status: RowStatus::Changed,
            outcome: CleanupOutcome::Trashed,
            logical: Some(*logical),
            allocated: Some(*allocated),
            files: Some(*files),
            shared_links: None,
            reason: Some("moved to Trash (not freed)".into()),
        },
        Some(Outcome::Unlinked) => MappedOutcome {
            status: RowStatus::Removed,
            outcome: CleanupOutcome::Unlinked,
            logical: None,
            allocated: None,
            files: Some(1),
            shared_links: None,
            reason: Some("unlinked symlink".into()),
        },
        Some(Outcome::OwnerCompleted {
            reported_bytes,
            detail,
        }) => MappedOutcome {
            status: RowStatus::Changed,
            outcome: CleanupOutcome::OwnerCompleted,
            logical: None,
            allocated: *reported_bytes,
            files: None,
            shared_links: None,
            reason: Some(sanitize_terminal(detail)),
        },
        Some(Outcome::Skipped { reason }) => MappedOutcome {
            status: RowStatus::Skipped,
            outcome: CleanupOutcome::Skipped,
            logical: Some(action.estimate.logical),
            allocated: Some(action.estimate.allocated),
            files: Some(action.estimate.files),
            shared_links: Some(action.estimate.shared_links),
            reason: Some(sanitize_terminal(reason)),
        },
        Some(Outcome::Failed { error, partial }) => MappedOutcome {
            status: RowStatus::Failed,
            outcome: CleanupOutcome::Failed,
            logical: Some(action.estimate.logical),
            allocated: Some(action.estimate.allocated),
            files: Some(action.estimate.files),
            shared_links: Some(action.estimate.shared_links),
            reason: Some(sanitize_terminal(&if *partial {
                format!("{error} (folder may be partly removed)")
            } else {
                error.clone()
            })),
        },
        Some(Outcome::TimedOut { partial }) => MappedOutcome {
            status: RowStatus::Failed,
            outcome: CleanupOutcome::TimedOut,
            logical: Some(action.estimate.logical),
            allocated: Some(action.estimate.allocated),
            files: Some(action.estimate.files),
            shared_links: Some(action.estimate.shared_links),
            reason: Some(
                if *partial {
                    "timed out (folder may be partly removed)"
                } else {
                    "timed out before removal"
                }
                .into(),
            ),
        },
        Some(Outcome::Cancelled { partial }) => MappedOutcome {
            status: RowStatus::Skipped,
            outcome: CleanupOutcome::Cancelled,
            logical: Some(action.estimate.logical),
            allocated: Some(action.estimate.allocated),
            files: Some(action.estimate.files),
            shared_links: Some(action.estimate.shared_links),
            reason: Some(
                if *partial {
                    "cancelled (folder may be partly removed)"
                } else {
                    "cancelled"
                }
                .into(),
            ),
        },
        None => MappedOutcome {
            status: if dry_run {
                RowStatus::Unchanged
            } else {
                RowStatus::Skipped
            },
            outcome: if dry_run {
                CleanupOutcome::Planned
            } else {
                CleanupOutcome::Skipped
            },
            logical: Some(action.estimate.logical),
            allocated: Some(action.estimate.allocated),
            files: Some(action.estimate.files),
            shared_links: Some(action.estimate.shared_links),
            reason: Some(
                if dry_run {
                    match &action.sink {
                        crate::plan::Sink::OwnerCommand { .. } => "would run owner command",
                        crate::plan::Sink::Trash => "would move to Trash",
                        crate::plan::Sink::ReportOnly => "report only",
                        crate::plan::Sink::NixUnlink => "would unlink",
                        _ => "would remove",
                    }
                } else {
                    "not executed"
                }
                .into(),
            ),
        },
    }
}

pub(super) fn exclusion_row(excl: &Exclusion) -> Row {
    let reason_str = exclusion_reason_tag(&excl.reason);
    let reason_text = match &excl.detail {
        Some(detail) => format!("{reason_str}: {}", sanitize_terminal(detail)),
        None => reason_str.to_string(),
    };
    Row {
        key: format!("excl-{}", excl.path.display()),
        label: sanitize_terminal(&excl.path.to_string_lossy()),
        status: RowStatus::Skipped,
        payload: RowPayload::Cleanup {
            logical: None,
            allocated: None,
            files: None,
            shared_links: None,
            unknown: false,
            outcome: CleanupOutcome::Skipped,
            reason: Some(reason_text),
            proof: None,
        },
        details: Vec::new(),
    }
}
