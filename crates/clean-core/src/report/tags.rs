use super::*;

pub const fn action_kind_tag(kind: crate::plan::ActionKind) -> &'static str {
    match kind {
        crate::plan::ActionKind::Unlink => "unlink",
        crate::plan::ActionKind::Remove => "remove",
        crate::plan::ActionKind::MoveToTrash => "move-to-trash",
        crate::plan::ActionKind::OwnerCommand => "owner-command",
        crate::plan::ActionKind::ReportOnly => "report-only",
    }
}

pub const fn proof_tag(proof: &Proof) -> &'static str {
    match proof {
        Proof::TrashEntry { .. } => "trash-entry",
        Proof::GitIgnored { .. } => "git-ignored",
        Proof::ManifestRecord { .. } => "manifest-record",
        Proof::CachePath { .. } => "cache-path",
        Proof::OwnerAbsent { .. } => "owner-absent",
        Proof::DanglingLink { .. } => "dangling-link",
        Proof::NixGeneration { .. } => "nix-generation",
        Proof::OwnerCommand { .. } => "owner-command",
        Proof::ReportOnly { .. } => "report-only",
    }
}

pub const fn exclusion_reason_tag(reason: &crate::plan::ExclusionReason) -> &'static str {
    use crate::plan::ExclusionReason as R;
    match reason {
        R::Whitelisted => "whitelisted",
        R::ActiveProcess => "active-process",
        R::NotOwned => "not-owned",
        R::Tracked => "tracked",
        R::NestedRepo => "nested-repo",
        R::KeyMaterial => "key-material",
        R::Cloud => "cloud",
        R::Dataless => "dataless",
        R::MountPoint => "mount-point",
        R::TooYoung => "too-young",
        R::TooDeep => "too-deep",
        R::NoManifest => "no-manifest",
        R::NoLockfile => "no-lockfile",
        R::NoInstallRecord => "no-install-record",
        R::UnknownProbe => "unknown-probe",
        R::ProtectedPath => "protected-path",
        R::SystemPath => "system-path",
        R::TrashConflict => "trash-conflict",
        R::Other { .. } => "other",
    }
}

/// Build a concise summary string for the TTY confirmation prompt.
pub fn format_confirmation_summary(plan: &Plan) -> String {
    let total_logical: u64 = plan
        .actions
        .iter()
        .fold(0u64, |acc, a| acc.saturating_add(a.estimate.logical));
    let total_allocated: u64 = plan
        .actions
        .iter()
        .fold(0u64, |acc, a| acc.saturating_add(a.estimate.allocated));
    let scope_names: Vec<&str> = plan.scopes.iter().map(|s| s.as_str()).collect();
    format!(
        "Plan {} ({}): {} action(s), {} logical, {} allocated, {} exclusion(s).",
        plan.id,
        scope_names.join(", "),
        plan.actions.len(),
        ui::human_bytes(total_logical),
        ui::human_bytes(total_allocated),
        plan.exclusions.len()
    )
}

/// Emit a JSON error/refusal/cancellation document matching the versioned schema.
pub fn status_json(scopes: &[Scope], status: RunStatusKind, message: &str) -> CleanJsonDocument {
    status_json_for(CommandKind::Clean, scopes, status, message)
}

/// Emit a JSON status document for a specific top-level command.
pub fn status_json_for(
    command: CommandKind,
    scopes: &[Scope],
    status: RunStatusKind,
    message: &str,
) -> CleanJsonDocument {
    CleanJsonDocument {
        schema_version: CLEAN_JSON_SCHEMA_VERSION,
        command: command.as_str().into(),
        status: status.as_str().to_string(),
        plan: JsonPlan {
            id: String::new(),
            dry_run: false,
            scopes: scopes.iter().map(|s| s.as_str().to_string()).collect(),
            actions: Vec::new(),
            exclusions: Vec::new(),
        },
        results: Vec::new(),
        summary: JsonSummary {
            planned_logical: 0,
            planned_allocated: 0,
            planned_files: 0,
            removed_allocated: 0,
            removed_logical: 0,
            trashed_allocated: 0,
            owner_reported: None,
            observed_free_delta: None,
            observed_deltas: Vec::new(),
            hidden_count: 0,
        },
        warnings: vec![message.to_string()],
    }
}
